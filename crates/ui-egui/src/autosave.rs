//! Autosave and crash recovery (#873). While the project has unsaved changes, a recovery copy of
//! it is kept through [`Services::recovery`](crate::Services). Desktop writes it at intervals;
//! phones group foreground edits into checkpoints and keep a final copy on exit. Saving or
//! starting another project clears this run's copy. A copy left at start is offered back
//! ([`offer`]).
//!
//! Native apps keep the copy in a folder ([`FolderStore`]); a shell without a store (the
//! browser, for now) has no autosave.

use egui::vec2;
use rustgis_engine::Project;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use web_time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::RustGisApp;
use crate::theme::{Tokens, semibold};
#[cfg(not(target_arch = "wasm32"))]
use rustgis_engine::data::provenance::StampedReadError;

#[cfg(not(target_arch = "wasm32"))]
mod journal;

/// The preference the interval is kept under, in minutes (`0` is off).
pub(crate) const MINUTES_PREF: &str = "autosave_minutes";
/// The interval until the user picks one.
pub(crate) const DEFAULT_MINUTES: u32 = 5;
/// The longest interval `ui.autosave` takes.
const MAX_MINUTES: u64 = 60;
/// Minimum time between foreground phone checkpoint submissions.
const PHONE_INTERVAL: Duration = Duration::from_secs(2);
/// Wait longer before retrying a failed phone copy of the same state.
const PHONE_RETRY_INTERVAL: Duration = Duration::from_secs(30);
/// Bound the cost of bursts of commands that need new recovery bases.
#[cfg(not(target_arch = "wasm32"))]
const JOURNAL_CHECKPOINT_INTERVAL: Duration = Duration::from_secs(30);
/// Desktop can wait for the recovery writer during its clean exit.
const DESKTOP_FLUSH_WAIT: Duration = Duration::from_secs(30);
/// Leave time for the rest of teardown within Android's five-second input timeout.
const PHONE_FLUSH_WAIT: Duration = Duration::from_secs(2);
/// The intervals Settings › Autosave offers (`0` is off).
pub(crate) const CHOICES: [u32; 7] = [0, 1, 2, 5, 10, 15, 30];

/// What a recovery copy holds beside the project: what the recovery dialog says about it and
/// where saving the recovered work writes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recovery {
    /// The project's name.
    #[serde(default)]
    pub name: String,
    /// The file the project was opened from or saved to, if any.
    #[serde(default)]
    pub path: Option<String>,
    /// The package this project was opened from, independently of the path Save uses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// When the copy was made, in seconds since 1970 (UTC).
    #[serde(default)]
    pub time: u64,
    /// Kept as the app was quit without its question about unsaved changes answered (macOS's
    /// Quit, which closes without asking the window). Older RustGIS builds read this in their
    /// recovery dialog. Copies written before it was known read as `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quit: bool,
    /// Counted output notices shown when this copy is recovered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    journal: Option<journal::Anchor>,
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    copy_version: Option<u32>,
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    copy_rustgis: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(skip)]
    state: u64,
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(skip)]
    unsaved_marks: u64,
    /// A small versioned entry can refer to a saved project instead of embedding its JSON.
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file_stamp: Option<rustgis_engine::data::provenance::FileStamp>,
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(skip)]
    scheduled: bool,
}

/// Where a shell keeps the recovery copy. Writing and clearing may happen in the background, but
/// in the order they were asked for: a copy cleared after a save is never written again by an
/// earlier, slower write.
pub trait RecoveryStore {
    /// Replaces this run's copy with `project` (a copy of the open one) and `about` it.
    fn write(&self, project: Project, about: Recovery);
    /// Checkpoints a completed edit. An async store can replace a checkpoint still waiting
    /// for the worker with this newer one, which also contains the earlier edits.
    fn checkpoint(&self, project: Project, about: Recovery) {
        self.write(project, about);
    }
    /// Removes this run's copy (the work was saved, or replaced, or the app closes cleanly).
    fn clear(&self);
    /// Waits for queued work to finish with the desktop's clean-exit budget.
    fn flush(&self) {
        self.flush_for(DESKTOP_FLUSH_WAIT);
    }
    /// Waits for queued work to finish, up to the caller's timeout.
    fn flush_for(&self, timeout: Duration);
    /// The copy an earlier run left that is offered now: the newest of those waiting to be
    /// recovered or discarded (runs that crashed again after Later each leave one).
    fn pending(&self) -> Option<Recovery>;
    /// How many copies are waiting, the offered one included.
    fn waiting(&self) -> usize;
    /// The project text of the offered copy.
    fn read_pending(&self) -> Result<String, String>;
    /// Forgets the offered copy; the next one waiting is offered.
    fn discard_pending(&self);
    /// Makes the offered copy this run's copy, once it was recovered: it is kept, unchanged,
    /// until the recovered work is saved or changes again.
    fn adopt_pending(&self);
    #[cfg(not(target_arch = "wasm32"))]
    #[doc(hidden)]
    fn resume_pending(&self, _resumed: ResumedFile) {
        self.adopt_pending();
    }
    /// Why the last copy couldn't be written, once.
    fn take_error(&self) -> Option<String>;
    #[cfg(not(target_arch = "wasm32"))]
    fn take_unreadable(&self) -> (u32, u32) {
        (0, 0)
    }
    /// Gives the store a way to wake the interface when a copy fails in the background, so the
    /// failure is told on an idle window too. A store that fails only when asked needs none.
    fn set_wake(&self, _wake: Box<dyn Fn() + Send + Sync>) {}
    /// Installs a desktop-only command observer using this store's ordered writer.
    #[cfg(not(target_arch = "wasm32"))]
    fn observe_commands(&self, _session: &rustgis_engine::Session) -> Option<rustgis_engine::journal::Observe> {
        None
    }
    #[cfg(not(target_arch = "wasm32"))]
    #[doc(hidden)]
    fn replay_source(&self) -> Option<ReplaySource> {
        None
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn earlier_autosave_available(&self) -> bool {
        false
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn select_earlier_autosave(&self) -> Option<std::path::PathBuf> {
        None
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn retire_restored_source(&self, _source: &std::path::Path) {}
    /// Asks for an immediate checkpoint after the journal reaches a limit or a stop marker.
    #[cfg(not(target_arch = "wasm32"))]
    fn checkpoint_requested(&self) -> bool {
        false
    }
    /// A session with no durable base needs its first copy before journal entries can land.
    #[cfg(not(target_arch = "wasm32"))]
    fn first_copy_requested(&self) -> bool {
        false
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn uses_saved_project(&self) -> bool {
        false
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn tracks_saved_project(&self) -> bool {
        false
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn copy_pending(&self) -> bool {
        false
    }
}

/// The app's autosave state.
pub struct AutosaveState {
    /// Minutes between copies; `0` is off.
    pub(crate) minutes: u32,
    /// Use the phone's foreground checkpoint policy in place of the desktop interval.
    pub(crate) phone: bool,
    /// The session revision the last copy was made at, while one is kept.
    written: Option<u64>,
    /// The last copy failed in the background: due again at the next interval, unchanged or not.
    /// Kept apart from `written`, so a save still removes the earlier copy the failure left.
    failed: bool,
    /// When the last copy was submitted (or adopted on desktop).
    last: Option<Instant>,
    /// The copy an earlier run left, while the user hasn't recovered or discarded it.
    offer: Option<Recovery>,
    /// How many more copies wait behind the offered one.
    more: usize,
    /// Whether the offered copy's file changed on disk after the copy was made.
    changed_since: bool,
    /// The dialog was put off until the next start (Later, or other copies after a recovery).
    later: bool,
    /// Why recovering the offered copy failed, shown in the dialog.
    offer_error: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    offer_file_issue: Option<FileRestoreIssue>,
    #[cfg(not(target_arch = "wasm32"))]
    offer_fallback_from: Option<std::path::PathBuf>,
    /// The last write error told, so a failing folder isn't reported at every interval.
    told: Option<String>,
    /// The store was given the interface's wake.
    wake_set: bool,
    #[cfg(not(target_arch = "wasm32"))]
    replay: Option<ReplayJob>,
    #[cfg(not(target_arch = "wasm32"))]
    last_forced: Option<Instant>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) replay_summary: Option<String>,
}

impl Default for AutosaveState {
    /// Every few minutes ([`DEFAULT_MINUTES`]), nothing written yet and nothing offered.
    fn default() -> Self {
        AutosaveState {
            minutes: DEFAULT_MINUTES,
            phone: false,
            written: None,
            failed: false,
            last: None,
            offer: None,
            more: 0,
            changed_since: false,
            later: false,
            offer_error: None,
            #[cfg(not(target_arch = "wasm32"))]
            offer_file_issue: None,
            #[cfg(not(target_arch = "wasm32"))]
            offer_fallback_from: None,
            told: None,
            wake_set: false,
            #[cfg(not(target_arch = "wasm32"))]
            replay: None,
            #[cfg(not(target_arch = "wasm32"))]
            last_forced: None,
            #[cfg(not(target_arch = "wasm32"))]
            replay_summary: None,
        }
    }
}

/// Seconds since 1970, now.
fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The open project's description for its recovery copy.
/// A file name that isn't Unicode (legal on Unix) can't be kept exactly in the copy's description:
/// the project is described as untitled then, so Save asks where to write rather than writing to
/// a lossy spelling of the name. A package path that cannot be stored is reported when
/// recovering the copy.
fn about(app: &RustGisApp) -> Recovery {
    let path = app.session.path.as_ref().and_then(|p| std::path::absolute(p).unwrap_or_else(|_| p.clone()).to_str().map(str::to_string));
    let (package, notices) = recovery_package(&app.session);
    Recovery {
        name: app.session.project.name.clone(),
        path,
        package,
        time: now_secs(),
        notices,
        #[cfg(not(target_arch = "wasm32"))]
        state: app.session.state(),
        #[cfg(not(target_arch = "wasm32"))]
        unsaved_marks: app.session.recovery_unsaved_marks(),
        ..Recovery::default()
    }
}

fn recovery_package(session: &rustgis_engine::Session) -> (Option<String>, Vec<String>) {
    let opened_package = session.opened_package();
    let package = opened_package.and_then(std::path::Path::to_str).map(str::to_string);
    let notices = if opened_package.is_some() && package.is_none() {
        vec![tl!("The recovery copy could not keep the opened package's path because it is not UTF-8.").to_string()]
    } else {
        Vec::new()
    };
    (package, notices)
}

/// Reads the interval preference and the copy an earlier run left (from [`RustGisApp::with_services`]).
pub(crate) fn load(app: &mut RustGisApp) {
    let minutes = app.services.load_pref.as_ref().and_then(|load| load(MINUTES_PREF)).and_then(|v| v.trim().parse::<u32>().ok());
    // A stored value out of range (edited by hand) means the default.
    app.autosave.minutes = minutes.filter(|m| u64::from(*m) <= MAX_MINUTES).unwrap_or(DEFAULT_MINUTES);
    #[cfg(not(target_arch = "wasm32"))]
    set_file_capture(app);
    next_offer(app);
}

#[cfg(not(target_arch = "wasm32"))]
fn set_file_capture(app: &mut RustGisApp) {
    let enabled = app.autosave.minutes > 0 && app.services.recovery.as_ref().is_some_and(|store| store.tracks_saved_project());
    app.session.set_recovery_file_capture(enabled);
}

/// How many copies wait to be offered, the one offered now included.
fn waiting(app: &RustGisApp) -> usize {
    app.autosave.offer.as_ref().map_or(0, |_| app.autosave.more + 1)
}

/// Offers the next copy waiting in the store, if any.
pub(crate) fn next_offer(app: &mut RustGisApp) {
    let store = app.services.recovery.as_ref();
    let pending = store.and_then(|s| s.pending());
    app.autosave.more = store.map_or(0, |s| s.waiting()).saturating_sub(1);
    app.autosave.changed_since = pending.as_ref().is_some_and(changed_since);
    app.autosave.offer = pending;
    app.autosave.offer_error = None;
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.autosave.offer_file_issue = store
            .filter(|store| store.tracks_saved_project())
            .zip(app.autosave.offer.as_ref())
            .and_then(|(store, about)| offered_file_issue(store.as_ref(), about));
        app.autosave.offer_fallback_from = None;
        let (newer, damaged) = store.map_or((0, 0), |s| s.take_unreadable());
        use crate::i18n::fmt;
        let notice = match (newer, damaged) {
            (0, 0) => return,
            (1, 0) => tl!("One set of unsaved changes needs a newer version of RustGIS.").to_string(),
            (n, 0) => fmt("{count} sets of unsaved changes need a newer version of RustGIS.", &[("count", &n.to_string())]),
            (0, 1) => tl!("One set of unsaved changes is damaged.").to_string(),
            (0, d) => fmt("{count} sets of unsaved changes are damaged.", &[("count", &d.to_string())]),
            (1, 1) => {
                tl!("One set of unsaved changes needs a newer version of RustGIS. One set of unsaved changes is damaged.").to_string()
            }
            (1, d) => fmt(
                "One set of unsaved changes needs a newer version of RustGIS. {damaged} sets of unsaved changes are damaged.",
                &[("damaged", &d.to_string())],
            ),
            (n, 1) => fmt(
                "{newer} sets of unsaved changes need a newer version of RustGIS. One set of unsaved changes is damaged.",
                &[("newer", &n.to_string())],
            ),
            (n, d) => fmt(
                "{newer} sets of unsaved changes need a newer version of RustGIS. {damaged} sets of unsaved changes are damaged.",
                &[("newer", &n.to_string()), ("damaged", &d.to_string())],
            ),
        };
        app.session.notify_recovery_stopped(notice);
    }
}

/// Whether the copy's file was changed on disk after the copy was made.
fn changed_since(r: &Recovery) -> bool {
    let Some(path) = &r.path else { return false };
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(stamp) = &r.file_stamp {
            return !std::fs::metadata(path).is_ok_and(|meta| stamp.matches_metadata(&meta));
        }
        let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        modified.and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).is_some_and(|d| d.as_secs() > r.time)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        false
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn offered_file_issue(store: &dyn RecoveryStore, about: &Recovery) -> Option<FileRestoreIssue> {
    let path = std::path::Path::new(about.path.as_deref()?);
    let (error, can_restore) = if let Some(stamp) = &about.file_stamp {
        let error = stamp.check_file(path, rustgis_engine::project::max_bytes()).err()?;
        (error, store.earlier_autosave_available())
    } else {
        let error = match path.metadata() {
            Ok(meta) if meta.is_file() => {
                let newer = meta.modified().ok().and_then(|m| m.duration_since(UNIX_EPOCH).ok()).is_some_and(|d| d.as_secs() > about.time);
                newer.then_some(StampedReadError::Changed)?
            }
            _ => StampedReadError::Unavailable,
        };
        (error, true)
    };
    Some(FileRestoreIssue { error, can_restore })
}

/// Keeps the recovery copy in step with the project. Desktop uses the configured interval.
/// Phones submit the first edit immediately and group later edits within the submission interval.
pub(crate) fn tick(app: &mut RustGisApp, ctx: &egui::Context) {
    #[cfg(not(target_arch = "wasm32"))]
    finish_replay(app);
    tick_at(app, Some(ctx), Instant::now());
}

/// Updates the copy at `now`. Without a frame context the phone is exiting, so skip the delay.
fn tick_at(app: &mut RustGisApp, ctx: Option<&egui::Context>, now: Instant) {
    let Some(store) = &app.services.recovery else { return };
    if !app.autosave.wake_set
        && let Some(ctx) = ctx
    {
        let ctx = ctx.clone();
        store.set_wake(Box::new(move || ctx.request_repaint()));
        app.autosave.wake_set = true;
    }
    if let Some(e) = store.take_error() {
        // The work is due again, at the next interval.
        app.autosave.failed = true;
        if app.autosave.told.as_ref() != Some(&e) {
            app.autosave.told = Some(e.clone());
            let text = crate::i18n::fmt("Autosave couldn't keep a recovery copy: {error}", &[("error", &e)]);
            app.session.notify(text, true);
        }
    }
    let phone = app.autosave.phone;
    if !app.session.dirty() {
        // The observer clears the desktop journal at the command that made the project clean.
        if app.autosave.written.take().is_some() && (phone || !journal_enabled(app)) {
            store.clear();
        }
        app.autosave.failed = false;
        return;
    }
    if !phone && app.autosave.minutes == 0 {
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    let forced = {
        if !phone && store.copy_pending() {
            return;
        }
        if !phone && store.first_copy_requested() {
            true
        } else if !phone && store.checkpoint_requested() {
            let remaining =
                app.autosave.last_forced.map_or(Duration::ZERO, |last| (last + JOURNAL_CHECKPOINT_INTERVAL).saturating_duration_since(now));
            if let Some(ctx) = ctx.filter(|_| !remaining.is_zero()) {
                ctx.request_repaint_after(remaining);
            }
            remaining.is_zero()
        } else {
            false
        }
    };
    #[cfg(target_arch = "wasm32")]
    let forced = false;
    // View commands advance revision too. On the phone only new undoable project states
    // (including Undo and Redo) need another copy.
    let state = if phone { app.session.state() } else { app.session.revision };
    let changed = app.autosave.written != Some(state);
    #[cfg(not(target_arch = "wasm32"))]
    let check_saved_file = !phone && store.uses_saved_project();
    #[cfg(target_arch = "wasm32")]
    let check_saved_file = false;
    if !forced && !changed && !app.autosave.failed && !check_saved_file {
        return;
    }
    if let Some(ctx) = ctx.filter(|_| !forced) {
        let interval = match (phone, changed) {
            (true, true) => PHONE_INTERVAL,
            (true, false) => PHONE_RETRY_INTERVAL,
            (false, _) => Duration::from_secs(u64::from(app.autosave.minutes) * 60),
        };
        let remaining = app.autosave.last.map_or(Duration::ZERO, |last| (last + interval).saturating_duration_since(now));
        if !remaining.is_zero() {
            ctx.request_repaint_after(remaining);
            return;
        }
    }
    // Cheap: layers' features (`Features`), raster pixels and embedded bytes are `Arc`s shared
    // with the copy, as they are with the undo snapshot every edit already takes; only the
    // project's own settings are copied here. Serializing and writing happen on the store's thread.
    if phone {
        store.checkpoint(crate::panes::committed_project_snapshot(app), about(app));
    } else {
        #[cfg(not(target_arch = "wasm32"))]
        if forced {
            app.autosave.last_forced = Some(now);
        }
        let description = about(app);
        #[cfg(not(target_arch = "wasm32"))]
        let description = Recovery { scheduled: true, ..description };
        store.write(crate::panes::committed_project_snapshot(app), description);
    }
    app.autosave.written = Some(state);
    app.autosave.failed = false;
    app.autosave.last = Some(now);
}

/// Submits any remaining phone edit immediately. If the wait expires, the latest copy may still
/// be queued or writing. The last complete copy, if any, stays available for the next launch.
pub(crate) fn finish(app: &mut RustGisApp) {
    if app.autosave.phone {
        tick_at(app, None, Instant::now());
    }
    if let Some(store) = &app.services.recovery {
        store.flush_for(PHONE_FLUSH_WAIT);
    }
}

/// A clean exit: this run's copy goes, and what was asked of the store is done before the
/// process ends. The copy an earlier run left stays until it is recovered or discarded.
///
/// Unless the work in it would be lost unasked: the app was quit with unsaved changes and the
/// save prompt never answered (macOS's Quit, which ends the app without asking the window to
/// close). Then a last copy is written and kept, and the next start offers it back. With
/// autosave off there is no copy to keep.
pub(crate) fn end(app: &mut RustGisApp) {
    if let Some(store) = &app.services.recovery {
        if app.autosave.minutes > 0 && crate::saveprompt::unanswered(app) {
            store.write(crate::panes::committed_project_snapshot(app), Recovery { quit: true, ..about(app) });
        } else {
            store.clear();
        }
        store.flush();
    }
    app.autosave.written = None;
}

/// `ui.autosave`: sets the interval (`minutes`, 0 to 60; `0` is off) and says what autosave
/// does: the interval, and the copy waiting to be recovered.
pub(crate) fn command(app: &mut RustGisApp, p: &Value) -> Result<Value, String> {
    if let Some(m) = p.get("minutes") {
        if app.autosave.phone {
            return Err("the phone keeps a recovery copy after edits".into());
        }
        if app.services.recovery.is_none() {
            return Err("autosave needs the desktop app".into());
        }
        let m = m.as_u64().filter(|m| *m <= MAX_MINUTES).ok_or("minutes is a whole number from 0 (off) to 60")?;
        let enabled = app.autosave.minutes > 0;
        app.autosave.minutes = u32::try_from(m).unwrap_or(DEFAULT_MINUTES);
        #[cfg(not(target_arch = "wasm32"))]
        if enabled != (m > 0) {
            // An earlier open or save made with autosave off has no verified file base.
            set_file_capture(app);
            if m == 0 {
                app.session.on_journal = None;
                if let Some(store) = &app.services.recovery {
                    store.clear();
                }
            } else {
                start_journal(app);
                if app.session.dirty() {
                    app.autosave.written = None;
                    app.autosave.last = None;
                    tick_at(app, None, Instant::now());
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = enabled;
        if let Some(save) = &app.services.save_pref {
            save(MINUTES_PREF, &m.to_string());
        }
    }
    Ok(json!({
        "available": app.services.recovery.is_some(),
        "minutes": app.autosave.minutes,
        "pending": app.autosave.offer.as_ref().map(|r| json!({"name": r.name, "path": r.path, "time": r.time})),
    }))
}

fn journal_enabled(app: &RustGisApp) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.session.on_journal.is_some()
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = app;
        false
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn start_journal(app: &mut RustGisApp) {
    if app.autosave.minutes > 0 {
        app.session.on_journal = app.services.recovery.as_ref().and_then(|store| store.observe_commands(&app.session));
    }
}

/// An immutable private recovery file selected before spawning the worker.
#[cfg(not(target_arch = "wasm32"))]
#[doc(hidden)]
pub struct ReplaySource {
    dir: std::path::PathBuf,
    path: std::path::PathBuf,
}

/// Passes the verified journal and the new live state to the recovery writer.
#[cfg(not(target_arch = "wasm32"))]
#[doc(hidden)]
pub struct ResumedFile {
    writer: journal::Writer,
    about: Recovery,
    offset: u64,
    covered: (u64, u64),
}

#[cfg(not(target_arch = "wasm32"))]
struct ReplayJob {
    out: crate::Slot<Result<(rustgis_engine::Session, journal::Replayed), ReplayFailure>>,
    control: std::sync::Arc<rustgis_engine::analysis::control::Control>,
    opened: u64,
    state: u64,
    offered: Recovery,
    original: Option<rustgis_engine::observe::Observation>,
    save_as: bool,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy)]
struct FileRestoreIssue {
    error: StampedReadError,
    can_restore: bool,
}

#[cfg(not(target_arch = "wasm32"))]
enum ReplayFailure {
    Open(String),
    ProjectFile(StampedReadError),
}

#[cfg(not(target_arch = "wasm32"))]
impl From<String> for ReplayFailure {
    fn from(error: String) -> Self {
        Self::Open(error)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn start_replay(
    app: &mut RustGisApp,
    source: ReplaySource,
    offered: Recovery,
    ctl: std::sync::Arc<rustgis_engine::analysis::control::Control>,
) {
    use rustgis_engine::analysis::control;
    let slot = crate::Slot::default();
    let original = offered.path.as_deref().and_then(|path| rustgis_engine::observe::Observation::source(path).ok());
    app.autosave.offer_error = None;
    let save_as = app.autosave.offer_fallback_from.is_some() || app.autosave.offer_file_issue.is_some_and(|issue| issue.can_restore);
    let (out, control, about) = (slot.clone(), ctl.clone(), offered.clone());
    crate::work_off_frame("rustgis-recovery-replay", &slot, move || {
        let finish = || {
            let _probe = control::install_progress(Some(control.clone()));
            let mut s = if let Some(stamp) = &about.file_stamp {
                folder::verify_description(&source.path, &about)?;
                let path = about.path.as_deref().map(std::path::Path::new).ok_or_else(folder::damaged_copy)?;
                let bytes = stamp.read_verified(path, rustgis_engine::project::max_bytes()).map_err(ReplayFailure::ProjectFile)?;
                let text = String::from_utf8(bytes).map_err(|_| folder::damaged_copy())?;
                let mut session = rustgis_engine::data::progress::without_counting(|| {
                    rustgis_engine::cmd::project::recovery_base_stamped(&text, false, path.parent())
                })
                .map_err(|error| match error {
                    rustgis_engine::cmd::project::RecoveryBaseError::TooLarge(_) => ReplayFailure::ProjectFile(StampedReadError::TooLarge),
                    rustgis_engine::cmd::project::RecoveryBaseError::Other(msg) => ReplayFailure::Open(msg),
                })?;
                session.project.name.clone_from(&about.name);
                session
            } else {
                let text = folder::read_copy(&source.path)?;
                rustgis_engine::cmd::project::recovery_base(&text, about.package.is_some())?
            };
            if control.is_cancelled() {
                return Err(tl!("Restoring was cancelled.").to_string().into());
            }
            let replay = match journal::replay(&source.dir, &about, &mut s, &control) {
                Ok(replay) => replay,
                Err(journal::ReplayError::Unavailable) if about.file_stamp.is_some() => {
                    return Err(ReplayFailure::Open(tl!("The unsaved changes couldn't be read.").to_string()));
                }
                Err(journal::ReplayError::Unavailable) => {
                    let mut replay = journal::Replayed::default();
                    replay.stop("only the last autosave was restored");
                    replay
                }
                Err(journal::ReplayError::Newer) => {
                    return Err(ReplayFailure::Open(tl!("These changes need a newer version of RustGIS.").to_string()));
                }
            };
            s.restore_recovery_paths(about.path.map(Into::into), about.package.map(Into::into));
            Ok((s, replay))
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(finish))
            .unwrap_or_else(|_| Err(ReplayFailure::Open(tl!("Restoring stopped unexpectedly.").to_string())));
        *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
    });
    app.autosave.replay =
        Some(ReplayJob { out: slot, control: ctl, opened: app.session.opened, state: app.session.state(), offered, original, save_as });
}

#[cfg(not(target_arch = "wasm32"))]
fn finish_replay(app: &mut RustGisApp) {
    let Some(job) = &app.autosave.replay else { return };
    let result = job.out.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some(result) = result else { return };
    let Some(job) = app.autosave.replay.take() else { return };
    if app.session.opened != job.opened || app.session.state() != job.state || app.session.dirty() {
        app.session.notify(tl!("The project changed while restoring. Save it and try again.").to_string(), true);
        return;
    }
    if result.is_err() && job.control.is_cancelled() {
        app.session.notify(tl!("Restoring was cancelled.").to_string(), false);
        return;
    }
    let landed = result.and_then(|(mut session, replay)| {
        let save_as = job.save_as
            || job.offered.path.as_deref().is_some_and(|path| {
                job.original.is_none()
                    || rustgis_engine::observe::Observation::source(path).ok() != job.original
                    || changed_since(&job.offered)
            });
        if save_as {
            session.path = None;
            session.project.name = crate::i18n::fmt_raw("{name} (recovered)", &[("name", &session.project.name)]);
        }
        let offset = app.session.adopt_recovery(session)?;
        app.reset_replaced_project();
        app.sync_after_session_change();
        crate::layoutview::follow_project(app);
        app.map.invalidate();
        Ok((replay, offset, save_as))
    });
    match landed {
        Ok((mut replay, offset, save_as)) => {
            use crate::i18n::fmt;
            let used_saved_file = job.offered.file_stamp.is_some();
            // Restored from an earlier autosave: the newer changes recorded on the saved file are left out.
            let fell_back = app.autosave.offer_fallback_from.is_some();
            if let Some(store) = &app.services.recovery {
                if let Some(source) = &app.autosave.offer_fallback_from {
                    store.retire_restored_source(source);
                }
                if !save_as
                    && journal_enabled(app)
                    && let Some(writer) = replay.resume.take()
                {
                    store.resume_pending(ResumedFile {
                        writer,
                        about: job.offered.clone(),
                        offset,
                        covered: (app.session.state(), app.session.recovery_unsaved_marks()),
                    });
                } else {
                    store.adopt_pending();
                }
            }
            complete_recovery(app, job.offered);
            // Restored in full: the notice from `complete_recovery` says so, with nothing to ask.
            if let Some(stopped) = replay.stopped {
                let step = app.session.registry.get(&stopped.command).map(|spec| tl_raw!(spec.label).trim_end_matches('…').to_string());
                let reason = tl_raw!(&stopped.reason);
                // Messages keeps why; the dialog says only what to do again. One notice says both
                // losses when an earlier autosave also stopped partway.
                let (notice, shown) = match (&step, fell_back) {
                    (Some(step), false) => (
                        fmt("Changes from “{step}” onward weren't restored: {reason}.", &[("step", step), ("reason", reason)]),
                        fmt("Changes before “{step}” are back. Do that step and any after it again.", &[("step", step)]),
                    ),
                    (Some(step), true) => (
                        fmt(
                            "Changes from “{step}” onward weren't restored: {reason}. Changes made after the last autosave weren't restored either.",
                            &[("step", step), ("reason", reason)],
                        ),
                        fmt("Changes before “{step}” are back. Do that step and any after it again.", &[("step", step)]),
                    ),
                    (None, false) => (
                        fmt("The last changes weren't restored: {reason}. Do your last changes again.", &[("reason", reason)]),
                        tl!("Your last changes are missing. Do them again.").to_string(),
                    ),
                    (None, true) => (
                        fmt(
                            "The last changes weren't restored: {reason}. Changes made after the last autosave weren't restored either. Do your last changes again.",
                            &[("reason", reason)],
                        ),
                        tl!("Your last changes are missing. Do them again.").to_string(),
                    ),
                };
                app.session.notify_recovery_stopped(notice);
                app.autosave.replay_summary = Some(shown);
            } else if fell_back {
                app.session
                    .notify_recovery_stopped(tl!("Changes made after the last autosave weren't restored. Do them again.").to_string());
                app.autosave.replay_summary = Some(tl!("Changes made after the last autosave are missing. Do them again.").to_string());
            }
            // A saved file that changed during replay needs a full copy of the restored work.
            if (!used_saved_file || save_as)
                && app.autosave.minutes > 0
                && let Some(store) = &app.services.recovery
            {
                store.write(crate::panes::committed_project_snapshot(app), about(app));
            }
        }
        Err(ReplayFailure::Open(error)) => app.autosave.offer_error = Some(error),
        Err(ReplayFailure::ProjectFile(error)) => {
            if app.services.recovery.as_ref().is_some_and(|store| store.earlier_autosave_available()) {
                if let Err(error) = restore_separate_copy(app) {
                    app.autosave.offer_error = Some(error);
                }
            } else {
                app.autosave.offer_file_issue = Some(FileRestoreIssue { error, can_restore: false });
            }
        }
    }
}

fn recovery_filename(path: &str) -> String {
    std::path::Path::new(path).file_name().map_or_else(|| path.to_string(), |name| name.to_string_lossy().into_owned())
}

#[cfg(not(target_arch = "wasm32"))]
fn project_file_message(about: &Recovery, issue: FileRestoreIssue) -> String {
    use crate::i18n::fmt;
    let file = about.path.as_deref().map(recovery_filename).unwrap_or_default();
    let args = &[("file", file.as_str())];
    match (issue.error, issue.can_restore) {
        (StampedReadError::Unavailable, true) => {
            fmt("RustGIS couldn't open {file}, so your changes up to the last autosave will open as a separate copy.", args)
        }
        (StampedReadError::Unavailable, false) => fmt("These changes can't be restored because {file} can't be opened.", args),
        (StampedReadError::Changed, true) => {
            fmt("{file} was changed since, so your changes up to the last autosave will open as a separate copy.", args)
        }
        (StampedReadError::Changed, false) => fmt("These changes can't be restored because {file} was changed since.", args),
        (StampedReadError::Unverifiable, true) => {
            fmt("This version of RustGIS can't check {file}, so your changes up to the last autosave will open as a separate copy.", args)
        }
        (StampedReadError::Unverifiable, false) => fmt("This version of RustGIS can't check {file} to restore these changes.", args),
        (StampedReadError::TooLarge, true) => {
            fmt("{file} is too large to open here, so your changes up to the last autosave will open as a separate copy.", args)
        }
        (StampedReadError::TooLarge, false) => fmt("{file} is too large to open on this computer.", args),
        (StampedReadError::Cancelled, _) => tl!("Restoring was cancelled.").to_string(),
    }
}

/// `ui.recover`: opens the work an earlier run left as an unsaved project.
/// `{"discard": true}` deletes the offered work instead.
pub(crate) fn recover(app: &mut RustGisApp, p: &Value) -> Result<Value, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if app.autosave.replay.is_some() {
        return Err(tl!("Restoring is already in progress.").to_string());
    }
    let discard = match p.get("discard") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("discard is true or false".into()),
    };
    let none = tl!("there are no unsaved changes to restore");
    let (Some(store), Some(offered)) = (&app.services.recovery, app.autosave.offer.clone()) else { return Err(none.into()) };
    if discard {
        store.discard_pending();
        next_offer(app);
        return Ok(json!({"discarded": true, "waiting": waiting(app)}));
    }
    // Opening it replaces the open project: never one with work of its own not saved (after
    // Later), which it would lose with its recovery copy.
    if app.session.dirty() {
        return Err(tl!("save the open project first").to_string());
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(issue) = app.autosave.offer_file_issue {
        if !issue.can_restore {
            return Err(project_file_message(&offered, issue));
        }
        if offered.file_stamp.is_some() {
            restore_separate_copy(app)?;
            return Ok(json!({"pending": true}));
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(source) = store.replay_source() {
        start_replay(app, source, offered, rustgis_engine::analysis::control::Control::stoppable());
        return Ok(json!({"pending": true}));
    }
    let text = store.read_pending()?;
    app.run("project.openText", json!({"text": text, "package": offered.package.is_some()}))?;
    app.session.restore_recovery_paths(
        offered.path.as_ref().map(std::path::PathBuf::from),
        offered.package.as_ref().map(std::path::PathBuf::from),
    );
    if let Some(store) = &app.services.recovery {
        store.adopt_pending();
    }
    let path = offered.path.clone();
    complete_recovery(app, offered);
    Ok(json!({"name": app.session.project.name, "path": path, "waiting": waiting(app)}))
}

fn complete_recovery(app: &mut RustGisApp, offered: Recovery) {
    app.autosave.written = Some(if app.autosave.phone { app.session.state() } else { app.session.revision });
    // The adopted copy is already on disk. On the phone, only submissions throttle new edits.
    if !app.autosave.phone {
        app.autosave.last = Some(Instant::now());
    }
    next_offer(app);
    let text = crate::i18n::fmt("Restored unsaved changes to {name}. Save to keep them.", &[("name", &app.session.project.name)]);
    app.session.notify(text, false);
    for notice in offered.notices {
        app.session.notify(notice, false);
    }
    // Other copies wait for the next start: recovering one now would replace this work.
    let waiting = waiting(app);
    if waiting > 0 {
        app.autosave.later = true;
        app.session.notify(tl!("More unsaved changes will be offered next time RustGIS starts.").to_string(), false);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn restore_separate_copy(app: &mut RustGisApp) -> Result<(), String> {
    let unavailable = || tl!("The autosave couldn't be opened.").to_string();
    let from = app.services.recovery.as_ref().and_then(|store| store.select_earlier_autosave()).ok_or_else(unavailable)?;
    next_offer(app);
    let source = app.services.recovery.as_ref().and_then(|store| store.replay_source()).ok_or_else(unavailable)?;
    let offered = app.autosave.offer.clone().ok_or_else(unavailable)?;
    // The original file could have changed even when its size and time match.
    app.autosave.offer_fallback_from = Some(from);
    start_replay(app, source, offered, rustgis_engine::analysis::control::Control::stoppable());
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn show_replay_progress_for_layout_test(app: &mut RustGisApp) {
    app.autosave.replay = Some(ReplayJob {
        out: Default::default(),
        control: rustgis_engine::analysis::control::Control::new(),
        opened: app.session.opened,
        state: app.session.state(),
        offered: Recovery::default(),
        original: None,
        save_as: false,
    });
}
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn replay_in_progress(app: &RustGisApp) -> bool {
    app.autosave.replay.is_some()
}
/// The recovery dialog, at start while a copy an earlier run left is waiting: Recover, Discard,
/// or Later (it is offered again at the next start).
pub(crate) fn offer(app: &mut RustGisApp, ctx: &egui::Context) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if let Some(job) = &app.autosave.replay {
            egui::Modal::new(egui::Id::unique("replay_progress")).show(ctx, |ui| {
                ui.heading(tl!("Restoring changes…"));
                if let Some((done, total)) = job.control.progress() {
                    let fraction = if total == 0 { 0.0 } else { done as f32 / total as f32 };
                    ui.add(egui::ProgressBar::new(fraction));
                } else {
                    ui.spinner();
                }
                if ui.button(tl!("Cancel")).clicked() {
                    job.control.cancel();
                }
            });
            ctx.request_repaint_after(Duration::from_millis(50));
            return;
        }
        if let Some(summary) = &app.autosave.replay_summary {
            let closed = egui::Modal::new(egui::Id::unique("replay_complete")).show(ctx, |ui| {
                ui.heading(tl!("Some changes couldn't be restored"));
                ui.label(summary);
                ui.button(tl!("OK")).clicked()
            });
            if closed.inner || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                app.autosave.replay_summary = None;
            }
            return;
        }
    }
    if app.autosave.later {
        return;
    }
    let Some(r) = app.autosave.offer.clone() else { return };
    let t = Tokens::get(ctx);
    let name = if r.name.trim().is_empty() { tl_raw!("Untitled").to_string() } else { r.name.clone() };
    let file = r.path.as_deref().map(recovery_filename);
    #[cfg(not(target_arch = "wasm32"))]
    let file_issue = app.autosave.offer_file_issue.map(|issue| (project_file_message(&r, issue), issue.can_restore));
    #[cfg(target_arch = "wasm32")]
    let file_issue: Option<(String, bool)> = None;
    let mut decision = None;
    let frame = egui::Frame::popup(&ctx.global_style());
    let width = crate::widgets::dialog_width(ctx, 420.0, frame);
    let height = (ctx.content_rect().height() - frame.total_margin().sum().y - 16.0).max(0.0);
    let contents = |ui: &mut egui::Ui| {
        ui.label(egui::RichText::new(tl!("Restore unsaved changes?")).font(semibold(15.0)));
        ui.add_space(4.0);
        ui.label(crate::i18n::fmt("{name} has changes that weren't saved.", &[("name", &name)]));
        // The one case where restoring and then saving loses something.
        if let Some(f) = &file
            && app.autosave.changed_since
            && !app.autosave.phone
            && file_issue.is_none()
        {
            ui.label(
                egui::RichText::new(crate::i18n::fmt("{file} has been changed since. Saving will replace it.", &[("file", f)]))
                    .color(t.red),
            );
        }
        if let Some((message, _)) = &file_issue {
            ui.label(message);
        }
        if app.autosave.more > 0 && app.autosave.offer_error.is_none() && file_issue.is_none() {
            ui.label(tl!("Older unsaved changes will be offered after this."));
        }
        // Recovering replaces the open project: not one with unsaved work of its own (an edit
        // made before answering). Recover comes back once that work is saved.
        let blocked = app.session.dirty();
        if blocked {
            ui.add_space(4.0);
            ui.label(egui::RichText::new(tl!("Save the open project first.")).color(t.text_dim));
        }
        if let Some(e) = &app.autosave.offer_error {
            ui.add_space(4.0);
            crate::diagnosticlog::error_sentence(
                ui,
                e,
                |error| crate::i18n::fmt("Couldn't restore: {error}", &[("error", error)]),
                |text| text.color(t.red),
            );
        }
        let can_restore = !blocked && app.autosave.offer_error.is_none() && file_issue.as_ref().is_none_or(|(_, available)| *available);
        ui.add_space(10.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min).with_main_wrap(true), |ui| {
            if can_restore && crate::widgets::dialog_button(ui, tl!("Restore"), Some(t.accent), vec2(84.0, 28.0)).clicked() {
                decision = Some("recover");
            }
            if crate::widgets::dialog_button(ui, tl!("Discard"), None, vec2(84.0, 28.0)).clicked() {
                decision = Some("discard");
            }
            if crate::widgets::dialog_button(ui, tl!("Later"), None, vec2(84.0, 28.0)).clicked()
                || ui.input(|i| i.key_pressed(egui::Key::Escape))
            {
                decision = Some("later");
            }
        });
    };
    egui::Modal::new(egui::Id::unique("autosave_recover")).frame(frame).show(ctx, |ui| {
        ui.set_width(width);
        ui.set_max_height(height);
        egui::ScrollArea::vertical().min_scrolled_height(0.0).auto_shrink([false, true]).show(ui, contents);
    });
    match decision {
        Some("recover") => {
            if let Err(e) = app.run("ui.recover", Value::Null) {
                app.autosave.offer_error = Some(e);
            }
        }
        Some("discard") => {
            let _ = app.run("ui.recover", json!({"discard": true}));
        }
        Some(_) => app.autosave.later = true,
        None => {}
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use folder::FolderStore;

/// The desktop's store: one file for this run's copy and one for each copy earlier runs left,
/// in a folder of their own, written by a background thread.
#[cfg(not(target_arch = "wasm32"))]
mod folder {
    use std::io::{BufRead, Read};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use rustgis_engine::Project;

    use super::{Recovery, RecoveryStore, ReplaySource, ResumedFile, journal};
    use crate::i18n::Lang;

    /// This run's copy.
    const LIVE: &str = "autosave.recovery";
    const JOURNAL_LIVE: &str = "autosave.journal-recovery";
    const JOURNAL_EXTENSION: &str = ".journal-recovery";
    const COPY_VERSION: u32 = 1;
    const SHA_FILE_COPY_VERSION: u32 = 2;
    const FILE_COPY_VERSION: u32 = 3;
    /// Copies earlier runs left are `recovered-<n>.recovery`.
    const PENDING_PREFIX: &str = "recovered-";
    const EXTENSION: &str = ".recovery";
    /// The most copies kept waiting: the oldest beyond these go.
    const MAX_WAITING: usize = 5;
    /// The first line of a copy, describing it, is at most this long.
    const MAX_HEADER: u64 = 64 * 1024;

    type Snapshot = (Box<Project>, Recovery);
    enum Seed {
        Copy(Snapshot),
        File(Recovery),
    }

    /// The waiting checkpoint and the interface language current when it was last replaced.
    type Pending = Arc<Mutex<Option<(Snapshot, Lang)>>>;

    /// What the background thread is asked to do, in order.
    enum Job {
        Write(Box<Project>, Recovery),
        Checkpoint(Pending),
        Clear,
        EnableJournal,
        JournalEntry { record: journal::Queued, checkpoint: bool, before: u64, after: u64, unsaved_marks: u64, seed: Option<Seed> },
        JournalGap,
        Remove(PathBuf),
        RetireSource { source: PathBuf, copy: PathBuf },
        Adopt { path: PathBuf, journal: bool },
        Resume { path: PathBuf, file: Box<ResumedFile> },
        Flush(Sender<()>),
    }

    /// A job and the interface language current when it was queued: the worker says its errors
    /// in that language, so a change in Settings reaches the next job.
    type Work = (Job, Lang);

    /// A job with the language the interface speaks now.
    fn job_for(job: Job) -> Work {
        (job, crate::i18n::current())
    }

    /// A phone can update the latest queued checkpoint, until the worker takes it or another
    /// operation is queued. Save, discard, adoption and flush keep their FIFO order.
    struct Queue {
        jobs: Sender<Work>,
        latest: Option<Pending>,
        gap: bool,
    }

    impl Queue {
        /// Ends coalescing across another operation. A save invalidates a checkpoint the
        /// worker hasn't started yet.
        fn send(&mut self, job: Job) {
            if matches!(job, Job::Write(..) | Job::EnableJournal | Job::Clear) {
                self.gap = false;
            }
            if let Some(slot) = self.latest.take()
                && matches!(job, Job::Clear)
            {
                slot.lock().unwrap_or_else(|e| e.into_inner()).take();
            }
            self.enqueue(job);
        }

        /// Holds just the latest waiting checkpoint. The worker can drain it even when the
        /// window stops drawing because the app went to the background.
        fn checkpoint(&mut self, snapshot: Snapshot) {
            if let Some(slot) = &self.latest {
                let mut next = slot.lock().unwrap_or_else(|e| e.into_inner());
                if next.is_some() {
                    *next = Some((snapshot, crate::i18n::current()));
                    return;
                }
            }
            let slot = Arc::new(Mutex::new(Some((snapshot, crate::i18n::current()))));
            self.latest = Some(slot.clone());
            self.enqueue(Job::Checkpoint(slot));
        }

        /// A stopped worker cannot keep the copy.
        fn enqueue(&self, job: Job) {
            if self.jobs.send(job_for(job)).is_err() {
                log::warn!("autosave stopped: its thread is gone");
            }
        }
    }

    #[derive(Default)]
    struct WriterStatus {
        force: AtomicBool,
        first_copy: AtomicBool,
        file_base: AtomicBool,
        copies: AtomicUsize,
        journal_budget: Arc<AtomicUsize>,
        unreadable: Mutex<(u32, u32)>,
        #[cfg(test)]
        sync_copy: Option<fn(&Path) -> std::io::Result<()>>,
    }

    /// A recovery folder. A copy is one file: a line of JSON describing it ([`Recovery`]), then the
    /// project's saved text. One file written atomically means the description always belongs to
    /// the project after it, whenever the app stops.
    pub struct FolderStore {
        jobs: Arc<Mutex<Queue>>,
        journal: bool,
        dir: PathBuf,
        status: Arc<WriterStatus>,
        /// The copies earlier runs left, newest first.
        waiting: Mutex<Vec<(PathBuf, Recovery)>>,
        error: Arc<Mutex<Option<String>>>,
        /// Called by the background thread after a failure: the interface's repaint.
        wake: Wake,
    }

    /// The interface's wake, shared with the background thread; none until the app sets it.
    type Wake = Arc<Mutex<Option<Box<dyn Fn() + Send + Sync>>>>;

    impl FolderStore {
        /// Takes `dir` as the recovery folder for this run, which must be the only one using it
        /// (the desktop app holds the run marker). A copy the last run left there joins those
        /// waiting to be offered; none is ever replaced by another, and only the oldest beyond
        /// [`MAX_WAITING`] are removed.
        pub fn open(dir: &Path) -> Result<FolderStore, String> {
            Self::open_with_journal(dir, false)
        }

        /// Opens the desktop store with command recovery enabled.
        pub fn open_desktop(dir: &Path) -> Result<FolderStore, String> {
            Self::open_with_journal(dir, true)
        }

        fn open_with_journal(dir: &Path, journal: bool) -> Result<FolderStore, String> {
            Self::open_with_writer(dir, journal, write)
        }

        fn open_with_writer(dir: &Path, journal: bool, write_copy: WriteCopy) -> Result<FolderStore, String> {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            // The copies hold the project's data: this user's only.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Err(e) = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)) {
                    log::warn!("autosave: could not make {} private: {e}", dir.display());
                }
            }
            for (name, extension) in [(LIVE, EXTENSION), (JOURNAL_LIVE, JOURNAL_EXTENSION)] {
                let live = dir.join(name);
                if (journal || name == LIVE) && live.is_file() {
                    let set_aside = unused_pending_name(dir, extension);
                    std::fs::rename(&live, &set_aside).map_err(|e| format!("{}: {e}", live.display()))?;
                }
            }
            let mut waiting: Vec<(PathBuf, Recovery)> = std::fs::read_dir(dir)
                .map_err(|e| format!("{}: {e}", dir.display()))?
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|p| p.is_file() && (is_pending(p, EXTENSION) || journal && is_pending(p, JOURNAL_EXTENSION)))
                .map(|p| {
                    let about = describe(&p);
                    (p, about)
                })
                .collect();
            // Newest first; copies of the same second by name, the later set aside first.
            waiting.sort_by(|a, b| b.1.time.cmp(&a.1.time).then_with(|| b.0.cmp(&a.0)));
            let mut known = 0;
            let mut unreadable = (0u32, 0u32);
            waiting.retain(|(path, about)| {
                if let Err(reason) = check_copy_version(path, about) {
                    match reason {
                        CopyVersion::Newer => unreadable.0 = unreadable.0.saturating_add(1),
                        CopyVersion::Damaged => unreadable.1 = unreadable.1.saturating_add(1),
                    }
                    return false;
                }
                known += 1;
                if known > MAX_WAITING {
                    log::warn!("autosave: removing {}, the oldest of more than {MAX_WAITING} copies", path.display());
                    remove_copy(dir, path);
                    return false;
                }
                true
            });
            let (jobs, rx) = channel();
            let error: Arc<Mutex<Option<String>>> = Arc::default();
            let wake: Wake = Arc::default();
            let status = Arc::new(WriterStatus { unreadable: Mutex::new(unreadable), ..WriterStatus::default() });
            let (worker_dir, worker_error, worker_wake, worker_status) = (dir.to_path_buf(), error.clone(), wake.clone(), status.clone());
            std::thread::Builder::new()
                .name("autosave".into())
                .spawn(move || work_with(&worker_dir, &rx, &worker_error, &worker_wake, &worker_status, write_copy))
                .map_err(|e| crate::i18n::fmt_raw("Could not start autosave: {error}", &[("error", &e.to_string())]))?;
            Ok(FolderStore {
                jobs: Arc::new(Mutex::new(Queue { jobs, latest: None, gap: false })),
                journal,
                dir: dir.to_path_buf(),
                status,
                waiting: Mutex::new(waiting),
                error,
                wake,
            })
        }

        /// Queues the request on the store's worker.
        fn send(&self, job: Job) {
            self.jobs.lock().unwrap_or_else(|e| e.into_inner()).send(job);
        }

        /// The copies waiting, locked.
        fn list(&self) -> std::sync::MutexGuard<'_, Vec<(PathBuf, Recovery)>> {
            self.waiting.lock().unwrap_or_else(|e| e.into_inner())
        }

        /// Takes the offered copy off the list, for `job` to do with its file.
        fn take_offered(&self, job: impl FnOnce(PathBuf) -> Job) {
            let mut waiting = self.list();
            if waiting.is_empty() {
                return;
            }
            let (path, _) = waiting.remove(0);
            drop(waiting);
            self.send(job(path));
        }
    }

    /// Whether `path` is a copy an earlier run left.
    fn is_pending(path: &Path, extension: &str) -> bool {
        path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(PENDING_PREFIX) && n.ends_with(extension))
    }

    /// A name for a copy set aside that no other copy has: `recovered-<n>.recovery`, one past the
    /// highest number there.
    fn unused_pending_name(dir: &Path, extension: &str) -> PathBuf {
        let highest = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_string();
                name.strip_prefix(PENDING_PREFIX)?.strip_suffix(extension)?.parse::<u64>().ok()
            })
            .max();
        let n = highest.map_or(1, |h| h.saturating_add(1));
        dir.join(format!("{PENDING_PREFIX}{n}{extension}"))
    }

    /// A copy's description, from its first line; a copy whose line doesn't read (cut short,
    /// garbled) is still offered, as an untitled project of its file's time.
    fn describe(path: &Path) -> Recovery {
        let mut line = String::new();
        let read = std::fs::File::open(path).and_then(|f| std::io::BufReader::new(f.take(MAX_HEADER)).read_line(&mut line));
        if read.is_ok()
            && let Ok(r) = serde_json::from_str::<Recovery>(line.trim_end())
        {
            return r;
        }
        let time = std::fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        Recovery { time, ..Recovery::default() }
    }

    enum CopyVersion {
        Newer,
        Damaged,
    }

    fn check_copy_version(path: &Path, about: &Recovery) -> Result<(), CopyVersion> {
        let journal_copy = is_pending(path, JOURNAL_EXTENSION) || path.file_name().is_some_and(|n| n == JOURNAL_LIVE);
        let supported_version = if journal_copy && about.file_stamp.is_some() { FILE_COPY_VERSION } else { COPY_VERSION };
        if about.copy_version.is_some_and(|version| version > supported_version)
            || about
                .copy_rustgis
                .as_ref()
                .is_some_and(|version| rustgis_engine::plugins::manifest::version_cmp(version, env!("CARGO_PKG_VERSION")).is_gt())
        {
            return Err(CopyVersion::Newer);
        }
        if about.file_stamp.is_some()
            && (!journal_copy
                || !about.path.as_deref().is_some_and(|p| Path::new(p).is_absolute() && rustgis_engine::project::is_project_file(p))
                || about.package.as_deref().is_some_and(|p| !Path::new(p).is_absolute()))
        {
            return Err(CopyVersion::Damaged);
        }
        if journal_copy {
            let version_matches_stamp = match &about.file_stamp {
                Some(stamp) if !stamp.can_verify() => about.copy_version == Some(SHA_FILE_COPY_VERSION),
                _ => about.copy_version == Some(supported_version),
            };
            if !version_matches_stamp
                || about.copy_rustgis.as_deref().and_then(rustgis_engine::plugins::manifest::version_parts).is_none()
                || about.journal.is_none()
            {
                return Err(CopyVersion::Damaged);
            }
        }
        Ok(())
    }

    fn has_saved_file(about: &Recovery) -> bool {
        about
            .file_stamp
            .as_ref()
            .zip(about.path.as_ref())
            .is_some_and(|(stamp, path)| stamp.check_file(Path::new(path), rustgis_engine::project::max_bytes()).is_ok())
    }

    fn earlier_autosave(waiting: &[(PathBuf, Recovery)]) -> Option<usize> {
        let (_, offered) = waiting.first()?;
        offered.file_stamp.as_ref()?;
        let path = offered.path.as_ref()?;
        waiting.iter().position(|(_, copy)| copy.file_stamp.is_none() && copy.path.as_ref() == Some(path))
    }

    /// How the background thread writes a copy (a test can make one fail).
    type WriteCopy = fn(&Path, Project, &Recovery) -> Result<(), String>;

    /// The ordered writer. Each job runs guarded: a panic is told as a failure and the
    /// thread goes on. A write followed by another is skipped, as only the latest copy matters,
    /// but kept until the next one is done: if that one fails or panics (a project grown past the
    /// size a copy may have), the skipped one is written instead, before any later job, so the
    /// folder holds the newest copy that could be written. Each job is done in the language the
    /// interface had when it was queued (the language is per thread).
    fn work_with(dir: &Path, rx: &Receiver<Work>, error: &Mutex<Option<String>>, wake: &Wake, status: &WriterStatus, write: WriteCopy) {
        use crate::i18n::fmt;
        let fail = |e: String| {
            log::warn!("autosave: {e}");
            *error.lock().unwrap_or_else(|p| p.into_inner()) = Some(e);
            if let Some(wake) = wake.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
                wake();
            }
        };
        // A copy whose writing panics fails like any other, so the skipped one still stands in.
        let write = |project: Project, about: &Recovery| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| write(dir, project, about)))
                .unwrap_or_else(|_| Err(tl!("Saving the recovery copy failed unexpectedly.").to_string()))
        };
        let request_copy = || {
            status.force.store(true, Ordering::Release);
            if let Some(wake) = wake.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
                wake();
            }
        };
        let copy_finished = || {
            let _ = status.copies.try_update(Ordering::AcqRel, Ordering::Relaxed, |n| n.checked_sub(1));
            if let Some(wake) = wake.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
                wake();
            }
        };
        let request_first_copy = |requested: &mut bool| {
            if !std::mem::replace(requested, true) {
                status.first_copy.store(true, Ordering::Release);
                request_copy();
            }
        };
        let stop_journal = |journal: &mut journal::Writer, reason: &str| {
            if journal.gap_recorded() {
                return;
            }
            if let Err(e) = journal.stop() {
                fail(fmt("RustGIS couldn't record which changes are missing. {error}", &[("error", &e.to_string())]));
            } else {
                fail(reason.to_string());
            }
            request_copy();
        };
        let live = dir.join(LIVE);
        let journal_live = dir.join(JOURNAL_LIVE);
        let clear_live = |with_journal| {
            remove_copy(dir, &live);
            if with_journal {
                remove_copy(dir, &journal_live);
            }
        };
        let sync_copy = journal::sync_folder;
        #[cfg(test)]
        let sync_copy = status.sync_copy.unwrap_or(sync_copy);
        let write_base = |project, mut about: Recovery| {
            let mut next = journal::Writer::default();
            let covered = (about.state, about.unsaved_marks);
            about.journal = Some(next.anchor(dir, about.state));
            let result = next.start(dir).map_err(|e| e.to_string()).and_then(|()| match project {
                Some(project) => write(project, &about),
                None => write_description(dir, about, ""),
            });
            if let Err(e) = result {
                next.reset(dir);
                Err(e)
            } else {
                // The atomic writer syncs the file, but its directory sync is best effort.
                // A failed sync can leave either copy after a crash, so keep both journals.
                let durable = match sync_copy(dir) {
                    Ok(()) => true,
                    Err(e) => {
                        if let Err(gap) = next.stop() {
                            log::warn!("autosave: could not record the gap: {gap}");
                        }
                        fail(fmt("The recovery copy couldn't be saved completely. {error}", &[("error", &e.to_string())]));
                        request_copy();
                        false
                    }
                };
                Ok((next, durable.then_some(covered)))
            }
        };
        let mut journal = journal::Writer::default();
        // A directory sync failed after installing a copy. Its predecessor can still be
        // the one that survives a crash until a later checkpoint is durable.
        let mut retired = Vec::new();
        let clean_retired = |anchors: &mut Vec<journal::Anchor>| {
            anchors.retain(|anchor| match journal::remove(dir, *anchor) {
                Ok(()) => false,
                Err(e) => {
                    fail(fmt("An older record of your changes couldn't be removed. {error}", &[("error", &e.to_string())]));
                    true
                }
            });
        };
        let mut journal_enabled = false;
        // Undo state and changes outside Undo covered by the base and its synced entries.
        let mut covered = None;
        let mut requested_base = false;
        let mut saved_base: Option<Recovery> = None;
        // Entries ahead of the next snapshot stay charged to the journal's queue budget.
        // That snapshot includes them. Entries queued behind it still need to be appended.
        let mut before_base = Vec::new();
        let mut next = rx.recv().ok();
        let mut skipped: Option<(Box<Project>, Recovery, Lang)> = None;
        // Recovered copies that couldn't become this run's copy: removed once a newer copy is
        // written or the copy is cleared (until then, a crash leaves them to be offered again).
        let mut leftover: Vec<PathBuf> = Vec::new();
        while let Some((job, language)) = next.take() {
            crate::i18n::set_current(language);
            let writing = matches!(job, Job::Write(..));
            if writing && let Ok((later, later_language)) = rx.try_recv() {
                match later {
                    // Removed as soon as written (a save, a clean exit): neither copy is made, so
                    // an exit doesn't wait for one.
                    Job::Clear => {
                        copy_finished();
                        skipped = None;
                        next = Some((later, later_language));
                        continue;
                    }
                    // One copy is held back at a time: with one held, this write is done (falling
                    // back to the held one) before the next, so a viable older copy is never dropped.
                    Job::Write(..) if skipped.is_none() => {
                        copy_finished();
                        if let Job::Write(project, about) = job {
                            skipped = Some((project, about, language));
                        }
                        next = Some((later, later_language));
                        continue;
                    }
                    other => next = Some((other, later_language)),
                }
            }
            // A panic in a job (serializing a hostile project, say) is told like a failure and the
            // thread goes on: autosave must not stop without a word (see `Session::run`).
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match job {
                // A frame can queue a copy before the first edit's file base lands. Recheck in
                // FIFO order so a healthy file base doesn't get replaced by that queued copy.
                Job::Write(_, about)
                    if about.scheduled
                        && skipped.is_none()
                        && covered == Some((about.state, about.unsaved_marks))
                        && !status.force.load(Ordering::Acquire)
                        && saved_base.as_ref().is_some_and(has_saved_file) => {}
                Job::Write(project, about) => {
                    status.first_copy.store(false, Ordering::Release);
                    let earlier = skipped.take();
                    let write = |project, about: Recovery| {
                        if journal_enabled { write_base(Some(project), about).map(Some) } else { write(project, &about).map(|()| None) }
                    };
                    let (landed, newest) = match write(*project, about) {
                        Ok(written) => (Some(written), true),
                        Err(e) => {
                            // The held copy is written in the language it was queued in.
                            let fallback = earlier.map(|(project, about, earlier_language)| {
                                crate::i18n::set_current(earlier_language);
                                let written = write(*project, about);
                                crate::i18n::set_current(language);
                                written
                            });
                            if let Some(Err(again)) = &fallback {
                                log::warn!("autosave: the copy before it failed too: {again}");
                            }
                            fail(e);
                            (fallback.and_then(Result::ok), false)
                        }
                    };
                    if let Some(written) = landed {
                        let mut durable = true;
                        if let Some((next, next_covered)) = written {
                            covered = next_covered;
                            durable = covered.is_some();
                            if !durable && let Err(e) = journal.stop() {
                                log::warn!("autosave: could not record the gap: {e}");
                            }
                            retired.extend(journal.existing_anchor());
                            journal = next;
                            if durable {
                                saved_base = None;
                                status.file_base.store(false, Ordering::Release);
                                before_base.clear();
                                requested_base = false;
                                clean_retired(&mut retired);
                                remove_copy(dir, &live);
                            }
                        }
                        if durable {
                            if newest && retired.is_empty() {
                                // All preceding journal jobs are covered. Later jobs can ask again.
                                status.force.store(false, Ordering::Release);
                            } else if !retired.is_empty() {
                                request_copy();
                            }
                            leftover.drain(..).for_each(|p| remove_copy(dir, &p));
                        }
                    }
                }
                Job::Checkpoint(slot) => {
                    let snapshot = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
                    if let Some(((project, about), checkpoint_language)) = snapshot {
                        crate::i18n::set_current(checkpoint_language);
                        match write(*project, &about) {
                            Ok(()) => leftover.drain(..).for_each(|p| remove_copy(dir, &p)),
                            Err(e) => fail(e),
                        }
                    }
                }
                Job::Clear => {
                    clear_live(journal_enabled);
                    journal.reset(dir);
                    if !retired.is_empty() && journal::sync_folder(dir).is_ok() {
                        clean_retired(&mut retired);
                    }
                    status.force.store(false, Ordering::Release);
                    status.first_copy.store(false, Ordering::Release);
                    status.file_base.store(false, Ordering::Release);
                    saved_base = None;
                    covered = None;
                    requested_base = false;
                    before_base.clear();
                    leftover.drain(..).for_each(|p| remove_copy(dir, &p));
                }
                Job::EnableJournal => journal_enabled = true,
                Job::JournalEntry { record, checkpoint, before, after, unsaved_marks, seed } => {
                    if checkpoint {
                        request_copy();
                    }
                    let seed = seed.filter(|_| covered.is_none()).and_then(|seed| match seed {
                        Seed::Copy((project, about)) => Some((Some(*project), about)),
                        Seed::File(about) => has_saved_file(&about).then_some((None, about)),
                    });
                    if let Some((project, about)) = seed {
                        let stamp = project.is_none().then(|| about.clone());
                        match write_base(project, about) {
                            Ok((next, next_covered)) => {
                                journal = next;
                                covered = next_covered;
                                saved_base = stamp.filter(|_| covered.is_some());
                                status.file_base.store(saved_base.is_some(), Ordering::Release);
                            }
                            Err(e) => fail(fmt("The first recovery copy couldn't be saved. {error}", &[("error", &e)])),
                        }
                    }
                    if covered.is_none() {
                        before_base.push(record);
                        request_first_copy(&mut requested_base);
                    } else if covered != Some((before, unsaved_marks)) {
                        stop_journal(&mut journal, tl!("RustGIS couldn't record some changes, so it's keeping a new recovery copy."));
                    } else {
                        match journal.append(dir, &record.bytes) {
                            Ok(true) => covered = Some((after, unsaved_marks)),
                            Ok(false) => {}
                            Err(e) => {
                                fail(fmt("The latest changes couldn't be recorded. {error}", &[("error", &e)]));
                                request_copy();
                            }
                        }
                    }
                }
                Job::JournalGap => {
                    if covered.is_none() {
                        request_first_copy(&mut requested_base);
                    }
                    stop_journal(&mut journal, tl!("RustGIS fell behind recording changes, so it's keeping a new recovery copy."));
                }
                Job::Remove(path) => remove_copy(dir, &path),
                Job::RetireSource { source, copy } => {
                    let moved = (|| {
                        let prefix = restored_source_prefix(&copy).ok_or_else(|| std::io::Error::other("missing copy name"))?;
                        let anchor = describe(&source).journal.ok_or_else(|| std::io::Error::other("missing journal identity"))?;
                        let retained = dir.join(format!("{prefix}{}", anchor.id));
                        std::fs::rename(&source, &retained).map(|()| retained)
                    })();
                    // Whichever name the record has now is the one the next durable copy removes.
                    let failed = match moved {
                        Ok(retained) => sync_copy(dir).err().map(|error| (retained, error)),
                        Err(error) => Some((source, error)),
                    };
                    if let Some((path, error)) = failed {
                        leftover.push(path);
                        log::warn!("autosave: could not set aside the restored source: {error}");
                        fail(tl!("RustGIS couldn't set aside the original record of your changes.").to_string());
                    }
                }
                Job::Resume { path, file } => {
                    clear_live(journal_enabled);
                    journal.reset(dir);
                    covered = None;
                    status.file_base.store(false, Ordering::Release);
                    status.first_copy.store(false, Ordering::Release);
                    status.force.store(false, Ordering::Release);
                    requested_base = false;
                    saved_base = None;
                    before_base.clear();
                    let ResumedFile { mut writer, about, offset, covered: restored } = *file;
                    let resume = (|| -> Result<(), String> {
                        verify_description(&path, &about)?;
                        if !has_saved_file(&about) {
                            return Err(tl!("The original project file couldn't be checked.").to_string());
                        }
                        writer.resume(dir, offset)?;
                        std::fs::rename(&path, &journal_live).map_err(|e| e.to_string())?;
                        Ok(())
                    })();
                    match resume {
                        Ok(()) => {
                            journal = writer;
                            covered = Some(restored);
                            saved_base = Some(about);
                            status.file_base.store(true, Ordering::Release);
                            if let Err(e) = sync_copy(dir) {
                                fail(fmt("The restored autosave couldn't be saved completely. {error}", &[("error", &e.to_string())]));
                                request_copy();
                            }
                        }
                        Err(e) => {
                            leftover.push(path);
                            fail(fmt("The restored autosave couldn't continue recording changes. {error}", &[("error", &e)]));
                            request_first_copy(&mut requested_base);
                        }
                    }
                }
                Job::Adopt { path, journal: true } => {
                    // Keep the original copy and its journal at their own paths until a new copy
                    // is durable, even if autosave is off when the project is restored.
                    clear_live(journal_enabled);
                    journal.reset(dir);
                    covered = None;
                    requested_base = false;
                    status.first_copy.store(false, Ordering::Release);
                    status.file_base.store(false, Ordering::Release);
                    saved_base = None;
                    before_base.clear();
                    leftover.push(path);
                }
                Job::Adopt { path, journal: false } => {
                    if let Err(e) = std::fs::rename(&path, &live) {
                        leftover.push(path);
                        fail(fmt("The recovered copy couldn't be moved. {error}", &[("error", &e.to_string())]));
                    }
                }
                Job::Flush(done) => {
                    let _ = done.send(());
                }
            }));
            if writing {
                copy_finished();
            }
            if done.is_err() {
                if let Err(e) = journal.stop() {
                    log::warn!("autosave: could not record the gap: {e}");
                }
                if journal_enabled {
                    request_copy();
                }
                fail(tl!("Autosave failed unexpectedly. It will try again.").to_string());
            }
            if next.is_none() {
                next = rx.recv().ok();
            }
        }
    }

    /// Writes this run's copy: the description line, then the project's text, in one atomic
    /// write, so a stop part way leaves the previous copy whole.
    fn write(dir: &Path, project: Project, about: &Recovery) -> Result<(), String> {
        let (text, report) = project.recovery_text_with_report()?;
        let mut about = about.clone();
        about.notices.extend(report.notices());
        write_description(dir, about, &text)
    }

    fn write_description(dir: &Path, mut about: Recovery, text: &str) -> Result<(), String> {
        let name = if about.journal.is_some() {
            about.copy_version = Some(if about.file_stamp.is_some() { FILE_COPY_VERSION } else { COPY_VERSION });
            about.copy_rustgis = Some(env!("CARGO_PKG_VERSION").into());
            JOURNAL_LIVE
        } else {
            LIVE
        };
        let header = serde_json::to_string(&about).map_err(|e| e.to_string())?;
        use std::io::Write as _;
        rustgis_engine::data::io::replace_atomic_with(&dir.join(name), |out| -> std::io::Result<()> {
            writeln!(out, "{header}")?;
            out.write_all(text.as_bytes())
        })
        .map_err(|e| e.to_string())
    }

    /// Removes a copy; one already gone is no error.
    fn remove(path: &Path) {
        if let Err(e) = std::fs::remove_file(path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            log::warn!("autosave: could not remove {}: {e}", path.display());
        }
    }

    /// A restored copy keeps the source of the fallback beside it until Save or a durable
    /// replacement. The suffix excludes those records from the next startup's offers.
    fn restored_source_prefix(copy: &Path) -> Option<String> {
        if !is_pending(copy, EXTENSION) && !is_pending(copy, JOURNAL_EXTENSION) {
            return None;
        }
        let name = copy.file_name()?.to_str()?;
        Some(format!("{name}.restored-source-"))
    }

    fn remove_copy(dir: &Path, path: &Path) {
        if let Some(prefix) = restored_source_prefix(path)
            && let Ok(entries) = std::fs::read_dir(dir)
        {
            for entry in entries.flatten() {
                if entry.file_name().to_str().and_then(|name| name.strip_prefix(&prefix)?.parse::<u64>().ok()).is_some() {
                    remove_journal_copy(dir, &entry.path());
                }
            }
        }
        remove_journal_copy(dir, path);
    }

    fn remove_journal_copy(dir: &Path, path: &Path) {
        let anchor = path.is_file().then(|| describe(path).journal).flatten();
        remove(path);
        if !path.exists()
            && let Some(anchor) = anchor
            && let Err(e) = journal::remove(dir, anchor)
        {
            log::warn!("autosave: could not remove the journal for {}: {e}", path.display());
        }
    }

    impl RecoveryStore for FolderStore {
        /// Serialized and written by the background thread; a newer copy queued behind it wins.
        fn write(&self, project: Project, about: Recovery) {
            self.status.copies.fetch_add(1, Ordering::Release);
            self.send(Job::Write(Box::new(project), about));
        }

        /// Replaces the checkpoint waiting behind any current one, avoiding full rewrites
        /// of superseded edits and bounding the number of snapshots held.
        fn checkpoint(&self, project: Project, about: Recovery) {
            self.jobs.lock().unwrap_or_else(|e| e.into_inner()).checkpoint((Box::new(project), about));
        }

        /// Done after any copy queued before it, so a slow write can't bring the copy back.
        fn clear(&self) {
            self.send(Job::Clear);
        }

        /// Waits for queued work up to the caller's deadline. If the process ends first, the last
        /// complete copy still on disk is offered at the next start.
        fn flush_for(&self, timeout: Duration) {
            let (done, wait) = channel();
            self.send(Job::Flush(done));
            if wait.recv_timeout(timeout).is_err() {
                log::warn!("autosave: the recovery writer did not finish flushing at exit");
            }
        }

        /// The newest waiting, as [`FolderStore::open`] found them.
        fn pending(&self) -> Option<Recovery> {
            self.list().first().map(|(_, about)| about.clone())
        }

        /// As many as [`FolderStore::open`] found, less those recovered or discarded since.
        fn waiting(&self) -> usize {
            self.list().len()
        }

        /// Read here, on the caller's thread (the user is waiting for it), at most a project's
        /// largest size; a copy cut short or not text is refused with why.
        fn read_pending(&self) -> Result<String, String> {
            let path = {
                let waiting = self.list();
                let (path, about) = waiting.first().ok_or_else(|| tl!("there are no unsaved changes to restore").to_string())?;
                if about.file_stamp.is_some() {
                    return Err(tl!("Use Restore to recover these changes from the project file.").to_string());
                }
                path.clone()
            };
            read_copy(&path)
        }

        /// The offered copy's file goes after what is queued before it; the next one is offered.
        fn discard_pending(&self) {
            self.take_offered(Job::Remove);
        }

        /// Keeps the copy until it is saved or replaced. On the phone it is moved into the
        /// live slot, and a failed move is reported.
        fn adopt_pending(&self) {
            self.take_offered(|path| Job::Adopt { path, journal: self.journal });
        }

        fn resume_pending(&self, file: ResumedFile) {
            self.take_offered(|path| Job::Resume { path, file: Box::new(file) });
        }

        /// The background thread's last failure, taken so it is told once.
        fn take_error(&self) -> Option<String> {
            self.error.lock().unwrap_or_else(|e| e.into_inner()).take()
        }
        fn take_unreadable(&self) -> (u32, u32) {
            std::mem::take(&mut *self.status.unreadable.lock().unwrap_or_else(|e| e.into_inner()))
        }

        fn observe_commands(&self, session: &rustgis_engine::Session) -> Option<rustgis_engine::journal::Observe> {
            if !self.journal {
                return None;
            }
            use rustgis_engine::journal::Recorded;
            let budget = self.status.journal_budget.clone();
            let jobs = self.jobs.clone();
            let can_seed = |s: &rustgis_engine::Session| !s.dirty() && s.path.is_none() && s.opened_package().is_none();
            let mut seed_untitled = can_seed(session);
            self.send(Job::EnableJournal);
            let observe = move |session: &rustgis_engine::Session, event: Recorded| {
                let mut queue = jobs.lock().unwrap_or_else(|e| e.into_inner());
                match event {
                    Recorded::Base => {
                        seed_untitled = can_seed(session);
                        queue.send(Job::Clear);
                    }
                    Recorded::Entry { bytes, checkpoint, before } => {
                        let untitled = std::mem::take(&mut seed_untitled);
                        let unsaved_marks = session.recovery_unsaved_marks();
                        if let Some(record) = journal::Queued::new(bytes, &budget) {
                            let seed = if let Some((path, name, stamp)) = session.recovery_file(before) {
                                let (package, notices) = super::recovery_package(session);
                                Some(Seed::File(Recovery {
                                    name: name.into(),
                                    path: Some(path.into()),
                                    package,
                                    time: super::now_secs(),
                                    notices,
                                    state: before,
                                    unsaved_marks,
                                    file_stamp: Some(stamp.clone()),
                                    ..Recovery::default()
                                }))
                            } else if let Some(project) = untitled.then(|| session.recovery_before(before)).flatten() {
                                let about = Recovery {
                                    name: project.name.clone(),
                                    time: super::now_secs(),
                                    state: before,
                                    unsaved_marks,
                                    ..Recovery::default()
                                };
                                Some(Seed::Copy((Box::new(project.clone()), about)))
                            } else {
                                None
                            };
                            queue.send(Job::JournalEntry { record, checkpoint, before, after: session.state(), unsaved_marks, seed });
                        } else if !queue.gap {
                            queue.send(Job::JournalGap);
                            queue.gap = true;
                        }
                    }
                    Recorded::Gap if !queue.gap => {
                        seed_untitled = false;
                        queue.send(Job::JournalGap);
                        queue.gap = true;
                    }
                    Recorded::Gap => {}
                }
            };
            Some(Box::new(observe))
        }

        fn replay_source(&self) -> Option<ReplaySource> {
            if !self.journal {
                return None;
            }
            let path = self.list().first()?.0.clone();
            Some(ReplaySource { dir: self.dir.clone(), path })
        }

        fn earlier_autosave_available(&self) -> bool {
            earlier_autosave(&self.list()).is_some()
        }

        fn select_earlier_autosave(&self) -> Option<PathBuf> {
            let mut waiting = self.list();
            let index = earlier_autosave(&waiting)?;
            let source = waiting.first()?.0.clone();
            let copy = waiting.remove(index);
            waiting.insert(0, copy);
            Some(source)
        }

        fn retire_restored_source(&self, source: &Path) {
            let mut waiting = self.list();
            if let Some(index) = waiting.iter().position(|(path, _)| path == source).filter(|index| *index != 0)
                && let Some((copy, _)) = waiting.first()
            {
                let copy = copy.clone();
                let (source, _) = waiting.remove(index);
                drop(waiting);
                self.send(Job::RetireSource { source, copy });
            }
        }

        fn checkpoint_requested(&self) -> bool {
            self.status.force.load(Ordering::Acquire)
        }

        fn first_copy_requested(&self) -> bool {
            self.status.first_copy.load(Ordering::Acquire)
        }

        fn uses_saved_project(&self) -> bool {
            self.status.file_base.load(Ordering::Acquire)
        }

        fn tracks_saved_project(&self) -> bool {
            self.journal
        }

        fn copy_pending(&self) -> bool {
            self.journal && self.status.copies.load(Ordering::Acquire) != 0
        }

        /// Kept for the background thread, which calls it after each failure.
        fn set_wake(&self, wake: Box<dyn Fn() + Send + Sync>) {
            *self.wake.lock().unwrap_or_else(|e| e.into_inner()) = Some(wake);
        }
    }

    pub(super) fn damaged_copy() -> String {
        tl!("The saved copy of your changes is damaged.").to_string()
    }

    pub(super) fn verify_description(path: &Path, expected: &Recovery) -> Result<(), String> {
        let current = describe(path);
        check_copy_version(path, &current).map_err(|reason| match reason {
            CopyVersion::Newer => tl!("These changes need a newer version of RustGIS.").to_string(),
            CopyVersion::Damaged => damaged_copy(),
        })?;
        if &current != expected {
            return Err(damaged_copy());
        }
        Ok(())
    }

    pub(super) fn read_copy(path: &Path) -> Result<String, String> {
        let mut bytes = Vec::new();
        let max = rustgis_engine::project::max_bytes() + MAX_HEADER;
        let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?.take(max + 1);
        let mut block = [0; 64 * 1024];
        loop {
            rustgis_engine::data::progress::check().map_err(|e| e.to_string())?;
            let n = file.read(&mut block).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(block.get(..n).unwrap_or_default());
        }
        if bytes.len() as u64 > max {
            let mib = ((max - MAX_HEADER) >> 20).to_string();
            return Err(crate::i18n::fmt("the recovery copy is too large (maximum {mib} MiB on this computer)", &[("mib", &mib)]));
        }
        // The description line goes in place: a copy near the size limit isn't held twice.
        let mut text = String::from_utf8(bytes).map_err(|_| "the recovery copy isn't text".to_string())?;
        let header = text.find('\n').filter(|n| *n < MAX_HEADER as usize).ok_or("the recovery copy is incomplete")?;
        let line = text.get(..header).ok_or("the recovery copy is incomplete")?;
        let about = serde_json::from_str::<Recovery>(line).unwrap_or_default();
        check_copy_version(path, &about).map_err(|reason| match reason {
            CopyVersion::Newer => tl!("These changes need a newer version of RustGIS.").to_string(),
            CopyVersion::Damaged => tl!("The saved copy of your changes is damaged.").to_string(),
        })?;
        text.drain(..=header);
        Ok(text)
    }

    #[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
    #[cfg(test)]
    mod tests {
        use std::sync::mpsc::channel;
        use std::sync::{Arc, Mutex};

        use rustgis_engine::{Project, Session};

        use super::{FolderStore, JOURNAL_LIVE, Job, LIVE, Queue, Recovery, RecoveryStore, work_with};
        use crate::i18n::Lang;

        /// Writes copies as the store does, except projects named "newer…", which are refused
        /// as too large.
        fn newer_fails(dir: &std::path::Path, project: Project, about: &Recovery) -> Result<(), String> {
            if project.name.starts_with("newer") {
                return Err("the project is too large to keep a recovery copy".into());
            }
            super::write(dir, project, about)
        }

        /// The jobs given, in order, done by the background thread's loop with [`newer_fails`]:
        /// what the folder holds then, and the error told.
        fn run(dir: &std::path::Path, jobs: Vec<Job>) -> (Option<String>, Option<String>) {
            let (tx, rx) = channel();
            for job in jobs {
                tx.send((job, Lang::EN)).unwrap();
            }
            drop(tx);
            let error = Mutex::new(None);
            work_with(dir, &rx, &error, &Arc::default(), &Default::default(), newer_fails);
            (std::fs::read_to_string(dir.join(LIVE)).ok(), error.into_inner().unwrap())
        }

        /// The languages the writer was called in, in order.
        static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());

        /// A writer that records the language its thread speaks.
        fn says_its_language(_: &std::path::Path, _: Project, _: &Recovery) -> Result<(), String> {
            SAID.lock().unwrap_or_else(|e| e.into_inner()).push(crate::i18n::current().code().to_string());
            Ok(())
        }

        /// The worker speaks the language the interface had when each job was queued, so a change
        /// in Settings › Language after the store opened reaches its next job.
        #[test]
        fn the_worker_follows_a_language_change() {
            let (jobs, rx) = channel();
            let queue = Queue { jobs, latest: None, gap: false };
            let german = Lang::from_code("de").unwrap();
            crate::i18n::set_current(german);
            queue.enqueue(Job::Write(Box::new(Project::new("a")), Recovery::default()));
            crate::i18n::set_current(Lang::EN);
            // A removal between the two copies keeps the first from being skipped for the second.
            queue.enqueue(Job::Remove(std::path::PathBuf::from("unused")));
            queue.enqueue(Job::Write(Box::new(Project::new("b")), Recovery::default()));
            drop(queue);
            let error = Mutex::new(None);
            let dir = tempfile::tempdir().unwrap();
            SAID.lock().unwrap_or_else(|e| e.into_inner()).clear();
            work_with(dir.path(), &rx, &error, &Arc::default(), &Default::default(), says_its_language);
            assert_eq!(*SAID.lock().unwrap_or_else(|e| e.into_inner()), ["de", "en"]);
        }

        /// The languages the failing writer was called in, with the copy's name, in order.
        static TRIED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

        /// A writer that records the language its thread speaks and fails the copy named "new".
        fn new_fails_in_its_language(_: &std::path::Path, project: Project, _: &Recovery) -> Result<(), String> {
            TRIED.lock().unwrap_or_else(|e| e.into_inner()).push((project.name.clone(), crate::i18n::current().code().to_string()));
            if project.name == "new" { Err("no room".into()) } else { Ok(()) }
        }

        /// A copy held back for a newer one is written in its own language when the newer fails.
        #[test]
        fn a_held_copy_is_written_in_the_language_it_was_queued_in() {
            let (tx, rx) = channel();
            let german = Lang::from_code("de").unwrap();
            tx.send((Job::Write(Box::new(Project::new("old")), Recovery::default()), german)).unwrap();
            tx.send((Job::Write(Box::new(Project::new("new")), Recovery::default()), Lang::EN)).unwrap();
            drop(tx);
            let error = Mutex::new(None);
            let dir = tempfile::tempdir().unwrap();
            TRIED.lock().unwrap_or_else(|e| e.into_inner()).clear();
            work_with(dir.path(), &rx, &error, &Arc::default(), &Default::default(), new_fails_in_its_language);
            let tried = TRIED.lock().unwrap_or_else(|e| e.into_inner()).clone();
            assert_eq!(tried, [("new".to_string(), "en".to_string()), ("old".to_string(), "de".to_string())]);
        }

        /// A waiting phone checkpoint that is replaced takes the language of the one replacing it.
        #[test]
        fn a_replaced_checkpoint_takes_the_current_language() {
            let (jobs, rx) = channel();
            let mut queue = Queue { jobs, latest: None, gap: false };
            crate::i18n::set_current(Lang::from_code("de").unwrap());
            queue.checkpoint((Box::new(Project::new("first")), Recovery::default()));
            crate::i18n::set_current(Lang::EN);
            queue.checkpoint((Box::new(Project::new("second")), Recovery::default()));
            let (Job::Checkpoint(slot), _) = rx.try_recv().unwrap() else { panic!("expected a checkpoint") };
            let ((project, _), language) = slot.lock().unwrap().take().unwrap();
            assert_eq!((project.name.as_str(), language.code()), ("second", "en"));
            assert!(rx.try_recv().is_err(), "the second checkpoint replaced the first");
        }

        /// Writes copies as the store does, except a project named "boom", whose copy panics.
        fn boom_panics(dir: &std::path::Path, project: Project, about: &Recovery) -> Result<(), String> {
            if project.name == "boom" {
                panic!("a hostile project");
            }
            super::write(dir, project, about)
        }

        /// A job that panics is told as a failure and the thread goes on with the next one:
        /// autosave doesn't stop without a word.
        #[test]
        fn a_panicking_copy_is_told_and_the_next_one_still_written() {
            let dir = std::env::temp_dir().join(format!("rustgis-autosave-panic-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let copy = |name: &str| Job::Write(Box::new(Project::new(name)), Recovery { name: name.into(), ..Recovery::default() });
            let (tx, rx) = channel();
            // A removal of another file between keeps the two copies from being merged into one.
            for job in [copy("boom"), Job::Remove(dir.join("unrelated")), copy("after")] {
                tx.send((job, Lang::EN)).unwrap();
            }
            drop(tx);
            let error = Mutex::new(None);
            work_with(&dir, &rx, &error, &Arc::default(), &Default::default(), boom_panics);
            assert!(std::fs::read_to_string(dir.join(LIVE)).unwrap().contains("\"after\""));
            assert!(error.into_inner().unwrap().unwrap().contains("unexpectedly"));
            // A copy skipped for one that panics is written instead.
            std::fs::remove_file(dir.join(LIVE)).unwrap();
            let (tx, rx) = channel();
            for job in [copy("older"), copy("boom")] {
                tx.send((job, Lang::EN)).unwrap();
            }
            drop(tx);
            let error = Mutex::new(None);
            work_with(&dir, &rx, &error, &Arc::default(), &Default::default(), boom_panics);
            assert!(std::fs::read_to_string(dir.join(LIVE)).unwrap().contains("\"older\""));
            assert!(error.into_inner().unwrap().unwrap().contains("unexpectedly"));
            let _ = std::fs::remove_dir_all(&dir);
        }

        /// A recovered copy that can't become this run's copy is still removed by the next clear,
        /// so a save or a clean exit doesn't leave it to be offered again; a write followed at once
        /// by a clear isn't made at all.
        #[test]
        fn a_copy_that_could_not_be_adopted_is_cleared_and_a_doomed_write_skipped() {
            let dir = std::env::temp_dir().join(format!("rustgis-autosave-adopt-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let pending = dir.join("recovered-1.recovery");
            std::fs::write(&pending, "{}\n{}").unwrap();
            // A folder where this run's copy goes: the rename can't replace it.
            std::fs::create_dir_all(dir.join(LIVE).join("blocked")).unwrap();
            let (held, error) = run(&dir, vec![Job::Adopt { path: pending.clone(), journal: false }, Job::Clear]);
            assert!(held.is_none() && error.unwrap().contains("recovered copy"));
            assert!(!pending.exists(), "removed by the clear");
            std::fs::remove_dir_all(dir.join(LIVE)).unwrap();
            // Written, then cleared at once: skipped, so nothing is written (and nothing waits).
            // A copy the writer would refuse: had it been attempted, its failure would be told.
            let copy = Job::Write(Box::new(Project::new("newer, doomed")), Recovery::default());
            let (held, error) = run(&dir, vec![copy, Job::Clear]);
            assert!(held.is_none() && error.is_none());
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn phone_checkpoints_coalesce_while_waiting_and_stop_at_a_clear() {
            let (jobs, rx) = channel();
            let mut queue = Queue { jobs, latest: None, gap: false };
            let checkpoint = |name| (Box::new(Project::new(name)), Recovery::default());
            let take = || {
                let (Job::Checkpoint(slot), _) = rx.try_recv().unwrap() else { panic!("expected a checkpoint") };
                slot.lock().unwrap().take().map(|((project, _), _)| project.name)
            };

            queue.checkpoint(checkpoint("first"));
            assert_eq!(take().as_deref(), Some("first"));
            queue.checkpoint(checkpoint("second"));
            queue.checkpoint(checkpoint("third"));
            assert_eq!(take().as_deref(), Some("third"));
            assert!(rx.try_recv().is_err(), "only one write waits");

            queue.checkpoint(checkpoint("before save"));
            queue.send(Job::Clear);
            queue.checkpoint(checkpoint("after save"));
            assert!(take().is_none(), "save invalidated the waiting copy");
            assert!(matches!(rx.try_recv(), Ok((Job::Clear, _))));
            assert_eq!(take().as_deref(), Some("after save"));
        }

        /// A stalled worker cannot keep Back waiting past the phone's exit budget.
        #[test]
        fn phone_exit_leaves_the_last_complete_copy_when_the_writer_stalls() {
            use std::time::Duration;

            let dir = tempfile::tempdir().unwrap();
            let previous = Recovery { name: "previous edit".into(), ..Recovery::default() };
            super::write(dir.path(), Project::new("previous edit"), &previous).unwrap();
            let (jobs, rx) = channel();
            // Hold the worker's receiver without processing any jobs.
            let store = FolderStore {
                jobs: Arc::new(Mutex::new(Queue { jobs, latest: None, gap: false })),
                journal: false,
                dir: dir.path().to_path_buf(),
                status: Arc::default(),
                waiting: Mutex::default(),
                error: Arc::default(),
                wake: Arc::default(),
            };
            let mut app = crate::RustGisApp::new(Session::new(Project::default())).with_edit_recovery(Box::new(store));
            app.session.mark_unsaved();
            let (exited, exit) = channel();
            let stalled = std::thread::spawn(move || {
                // test-wait: watchdog releases a stalled flush if the phone exceeds its exit budget.
                let timely = exit.recv_timeout(Duration::from_secs(4)).is_ok();
                drop(rx);
                timely
            });
            app.finish_recovery_copy();
            let _ = exited.send(());
            assert!(stalled.join().unwrap(), "exit kept waiting for the stalled writer");
            assert_eq!(super::describe(&dir.path().join(LIVE)).name, previous.name);
        }

        #[test]
        fn an_edit_without_a_base_requests_its_first_copy() {
            let dir = tempfile::tempdir().unwrap();
            let store = FolderStore::open_desktop(dir.path()).unwrap();
            let mut s = Session::new(Project::default());
            s.path = Some(dir.path().join("opened.rgis"));
            s.on_journal = store.observe_commands(&s);
            s.run("layer.template", &serde_json::json!({"template":"points","name":"Sites"})).unwrap();
            store.flush();
            assert!(store.checkpoint_requested());
            assert!(store.first_copy_requested());
            assert!(store.status.journal_budget.load(super::Ordering::Relaxed) > 0);
            assert!(!dir.path().join(JOURNAL_LIVE).exists(), "there is no journal until the copy lands");
            store.write(s.project.clone(), Recovery { state: s.state(), ..Recovery::default() });
            store.flush();
            assert!(!store.first_copy_requested());
            assert_eq!(store.status.journal_budget.load(super::Ordering::Relaxed), 0);
            let about = super::describe(&dir.path().join(JOURNAL_LIVE));
            assert_eq!(about.journal.unwrap().state, s.state());
            s.run("project.rename", &serde_json::json!({"name":"Next"})).unwrap();
            store.flush();
            assert!(!store.checkpoint_requested());
        }

        #[test]
        fn desktop_copies_are_versioned_and_acknowledge_only_covered_requests() {
            let dir = tempfile::tempdir().unwrap();
            let store = FolderStore::open_desktop(dir.path()).unwrap();
            let mut s = Session::new(Project::new("Sample"));
            s.on_journal = store.observe_commands(&s);
            store.flush();
            assert!(!dir.path().join(JOURNAL_LIVE).exists());
            s.run("layer.template", &serde_json::json!({"template":"points","name":"Sites","password":"test-only"})).unwrap();
            store.flush();
            assert!(store.checkpoint_requested());
            let first = super::describe(&dir.path().join(JOURNAL_LIVE)).journal.unwrap();
            store.write(s.project.clone(), Recovery { state: s.state(), ..Recovery::default() });
            store.flush();
            assert!(!store.checkpoint_requested());
            let latest = super::describe(&dir.path().join(JOURNAL_LIVE));
            assert_ne!(latest.journal.unwrap().id, first.id);
            assert_eq!(latest.copy_version, Some(super::COPY_VERSION));
            assert!(!dir.path().join(LIVE).exists());
            assert!(FolderStore::open(dir.path()).unwrap().pending().is_none());

            let future = dir.path().join("recovered-9.journal-recovery");
            let about = Recovery { copy_version: Some(super::FILE_COPY_VERSION + 1), ..latest };
            let text = format!("{}\n{{}}", serde_json::to_string(&about).unwrap());
            std::fs::write(&future, &text).unwrap();
            assert!(super::read_copy(&future).unwrap_err().contains("newer version"));
            assert_eq!(std::fs::read_to_string(&future).unwrap(), text);

            let damaged = dir.path().join("recovered-10.journal-recovery");
            std::fs::write(&damaged, "{garbled").unwrap();
            let malformed_version = dir.path().join("recovered-11.journal-recovery");
            let mut invalid = about;
            invalid.copy_version = Some(super::COPY_VERSION);
            invalid.copy_rustgis = Some("not-a-version".into());
            std::fs::write(&malformed_version, format!("{}\n{{}}", serde_json::to_string(&invalid).unwrap())).unwrap();
            drop(store);
            let restarted = FolderStore::open_desktop(dir.path()).unwrap();
            assert_eq!(restarted.waiting(), 1);
            assert_eq!(restarted.take_unreadable(), (1, 2));
            assert_eq!(restarted.take_unreadable(), (0, 0));
            assert!(restarted.read_pending().is_ok());
            restarted.discard_pending();
            restarted.flush();
            assert_eq!(std::fs::read_to_string(&future).unwrap(), text);
            assert_eq!(std::fs::read_to_string(&damaged).unwrap(), "{garbled");
            assert!(malformed_version.exists());

            drop(restarted);
            let store = FolderStore::open_desktop(dir.path()).unwrap();
            let app = crate::RustGisApp::new(Session::new(Project::default()))
                .with_services(crate::Services { recovery: Some(Box::new(store)), ..Default::default() });
            let notices: Vec<_> = app
                .session
                .notices
                .iter()
                .filter(|n| n.loss() == Some(rustgis_engine::data::loss::LossCode::DroppedRecoveryCommands))
                .collect();
            assert_eq!(notices.len(), 1);
            assert_eq!(
                notices[0].text,
                "One set of unsaved changes needs a newer version of RustGIS. 2 sets of unsaved changes are damaged."
            );
        }

        #[test]
        fn a_retired_journal_removal_failure_requests_another_checkpoint() {
            fn block_removal(dir: &std::path::Path, project: Project, about: &Recovery) -> Result<(), String> {
                if project.name == "Next" {
                    let old = super::describe(&dir.join(JOURNAL_LIVE)).journal.unwrap();
                    let path = dir.join(format!("commands-{}.journal", old.id));
                    std::fs::rename(&path, dir.join("held-journal")).unwrap();
                    std::fs::create_dir(&path).unwrap();
                }
                super::write(dir, project, about)
            }
            let dir = tempfile::tempdir().unwrap();
            let (tx, rx) = channel();
            let copy = |name: &str| Job::Write(Box::new(Project::new(name)), Recovery { name: name.into(), ..Recovery::default() });
            for job in [Job::EnableJournal, copy("Initial"), Job::Remove(dir.path().join("unused")), copy("Next")] {
                tx.send((job, Lang::EN)).unwrap();
            }
            drop(tx);
            let error = Mutex::new(None);
            let status = super::WriterStatus::default();
            work_with(dir.path(), &rx, &error, &Arc::default(), &status, block_removal);
            assert_eq!(super::describe(&dir.path().join(JOURNAL_LIVE)).name, "Next");
            assert!(status.force.load(super::Ordering::Acquire));
            assert!(error.into_inner().unwrap().unwrap().contains("An older record of your changes couldn't be removed"));
        }

        #[test]
        fn a_copy_directory_sync_failure_preserves_both_journals_until_a_durable_checkpoint() {
            let dir = tempfile::tempdir().unwrap();
            let dir = dir.path();
            let error = Mutex::new(None);
            let wake = Arc::default();
            let status = super::WriterStatus {
                sync_copy: Some(|dir| {
                    if super::describe(&dir.join(JOURNAL_LIVE)).name == "Unsynced" {
                        return Err(std::io::Error::other("test directory sync failure"));
                    }
                    super::journal::sync_folder(dir)
                }),
                ..Default::default()
            };
            let journal_files = |anchor: super::journal::Anchor| {
                [dir.join(format!("commands-{}.journal", anchor.id)), dir.join(format!("commands-{}.gap", anchor.id))]
            };

            std::thread::scope(|scope| {
                let (tx, rx) = channel();
                let (error, wake, status) = (&error, &wake, &status);
                scope.spawn(move || work_with(dir, &rx, error, wake, status, super::write));
                tx.send((Job::EnableJournal, Lang::EN)).unwrap();
                let checkpoint = |name: &str| {
                    tx.send((Job::Write(Box::new(Project::new(name)), Recovery { name: name.into(), ..Recovery::default() }), Lang::EN))
                        .unwrap();
                    let (done, wait) = channel();
                    tx.send((Job::Flush(done), Lang::EN)).unwrap();
                    // test-wait: each checkpoint must finish before inspecting its files.
                    wait.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
                    let copy = super::describe(&dir.join(JOURNAL_LIVE));
                    assert_eq!(copy.name, name);
                    journal_files(copy.journal.unwrap())
                };

                let initial = checkpoint("Initial");
                assert!(initial.iter().all(|p| p.is_file()));
                let unsynced = checkpoint("Unsynced");
                assert!(initial.iter().chain(&unsynced).all(|p| p.is_file()));
                assert!(status.force.load(super::Ordering::Acquire));
                assert!(error.lock().unwrap().take().unwrap().contains("test directory sync failure"));

                let durable = checkpoint("Durable");
                assert!(durable.iter().all(|p| p.is_file()));
                assert!(initial.iter().chain(&unsynced).all(|p| !p.exists()));
                assert!(!status.force.load(super::Ordering::Acquire));
                assert!(error.lock().unwrap().is_none());
            });
        }

        fn wait_for_replay_result(app: &crate::RustGisApp) {
            use web_time::{Duration, Instant};
            let replay = app.autosave.replay.as_ref().unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while replay.out.lock().unwrap().is_none() {
                assert!(Instant::now() < deadline, "recovery worker didn't finish");
                std::thread::sleep(Duration::from_millis(1)); // test-wait: wait for the worker's result slot without spinning.
            }
        }

        fn wait_for_restore(app: &mut crate::RustGisApp) {
            while app.autosave.replay.is_some() {
                wait_for_replay_result(app);
                super::super::finish_replay(app);
            }
        }

        #[test]
        fn file_copy_versions_keep_legacy_stamps_unverifiable() {
            use super::{COPY_VERSION, CopyVersion, FILE_COPY_VERSION, SHA_FILE_COPY_VERSION, check_copy_version};
            use rustgis_engine::data::provenance::{FileStamp, StampedReadError};
            use serde_json::json;
            use std::path::Path;

            for version in [SHA_FILE_COPY_VERSION, FILE_COPY_VERSION] {
                let about = Recovery { copy_version: Some(version), ..Recovery::default() };
                for path in ["recovered-1.recovery", JOURNAL_LIVE] {
                    assert!(matches!(check_copy_version(Path::new(path), &about), Err(CopyVersion::Newer)), "{path}");
                }
            }
            let about = Recovery {
                copy_version: Some(COPY_VERSION),
                copy_rustgis: Some(env!("CARGO_PKG_VERSION").into()),
                journal: Some(super::journal::Anchor { id: 1, position: 0, state: 0 }),
                ..Recovery::default()
            };
            assert!(check_copy_version(Path::new(JOURNAL_LIVE), &about).is_ok());

            let project = std::env::temp_dir().join("Survey.rgis");
            let legacy_stamp: FileStamp = serde_json::from_value(json!({"size":10,"modified_ns":"0","sha256":vec![0;32]})).unwrap();
            assert_eq!(legacy_stamp.read_verified(&project, u64::MAX), Err(StampedReadError::Unverifiable));
            let legacy = Recovery {
                copy_version: Some(SHA_FILE_COPY_VERSION),
                path: project.to_str().map(str::to_owned),
                file_stamp: Some(legacy_stamp),
                ..about
            };
            assert!(check_copy_version(Path::new(JOURNAL_LIVE), &legacy).is_ok());
            let invalid = Recovery { copy_version: Some(FILE_COPY_VERSION), ..legacy };
            assert!(matches!(check_copy_version(Path::new(JOURNAL_LIVE), &invalid), Err(CopyVersion::Damaged)));
        }

        #[test]
        fn saved_file_capture_only_observes_opens_and_saves_while_autosave_is_on() {
            use crate::{RustGisApp, Services};
            use serde_json::json;

            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("Survey.rgis");
            let store = FolderStore::open_desktop(&temp.path().join("recovery")).unwrap();
            let mut app = RustGisApp::new(Session::new(Project::new("Survey"))).with_services(Services {
                recovery: Some(Box::new(store)),
                load_pref: Some(Box::new(|key| (key == super::super::MINUTES_PREF).then(|| "0".into()))),
                ..Default::default()
            });
            Project::new("Survey").save(&path).unwrap();
            app.run("project.open", json!({"path":path})).unwrap();
            assert!(app.session.recovery_file(app.session.state()).is_none());
            app.run("project.saveAs", json!({"path":path})).unwrap();
            assert!(app.session.recovery_file(app.session.state()).is_none());

            app.run("ui.autosave", json!({"minutes":5})).unwrap();
            assert!(app.session.recovery_file(app.session.state()).is_none());
            app.run("project.saveAs", json!({"path":path})).unwrap();
            assert!(app.session.recovery_file(app.session.state()).is_some());
            app.run("ui.autosave", json!({"minutes":0})).unwrap();
            assert!(app.session.recovery_file(app.session.state()).is_none());
            app.services.recovery.as_ref().unwrap().flush();
        }

        #[test]
        fn saved_file_journal_recovers_when_the_full_copy_cannot_be_written() {
            use crate::{RustGisApp, Services};
            use serde_json::{Value, json};

            for saved_in_app in [false, true] {
                let temp = tempfile::tempdir().unwrap();
                let path = temp.path().join("Survey.rgis");
                let dir = temp.path().join("recovery");
                let app_with_store = || {
                    let store = FolderStore::open_with_writer(&dir, true, newer_fails).unwrap();
                    RustGisApp::new(Session::new(Project::new("Survey")))
                        .with_services(Services { recovery: Some(Box::new(store)), ..Default::default() })
                };
                let mut app = app_with_store();
                if saved_in_app {
                    app.run("project.saveAs", json!({"path":path})).unwrap();
                } else {
                    Project::new("Survey").save(&path).unwrap();
                    app.run("project.open", json!({"path":path})).unwrap();
                }
                app.start_recovery_journal();
                app.run("project.rename", json!({"name":"newer edits"})).unwrap();
                let store = app.services.recovery.as_ref().unwrap();
                // A frame can queue its normal copy before the writer sees the file seed.
                store.write(app.session.project.clone(), Recovery { scheduled: true, ..super::super::about(&app) });
                store.flush();
                let live = dir.join(JOURNAL_LIVE);
                assert!(store.uses_saved_project());
                let header = super::describe(&live);
                assert!(header.file_stamp.is_some());
                assert!(super::check_copy_version(&dir.join("recovered-2.recovery"), &header).is_err());
                assert!(std::fs::metadata(&live).unwrap().len() < 1024);
                let text = std::fs::read_to_string(&live).unwrap();
                store.write(app.session.project.clone(), super::super::about(&app));
                store.flush();
                assert!(store.take_error().unwrap().contains("too large"));
                assert_eq!(std::fs::read_to_string(&live).unwrap(), text);
                drop(app);

                let mut app = app_with_store();
                assert!(app.services.recovery.as_ref().unwrap().read_pending().is_err());
                app.run("ui.recover", Value::Null).unwrap();
                wait_for_restore(&mut app);
                assert_eq!(app.session.project.name, "newer edits");
                assert!(app.session.dirty());
                assert_eq!(app.session.path.as_deref(), Some(path.as_path()));
                assert!(app.autosave.replay_summary.is_none());
                app.services.recovery.as_ref().unwrap().flush();
                assert!(!live.exists(), "restoring the file journal needs no replacement copy yet");
            }
        }

        #[test]
        fn an_unrestorable_saved_project_keeps_its_recovery_files() {
            use crate::{RustGisApp, Services};
            use serde_json::{Value, json};

            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("Survey.rgis");
            let moved = temp.path().join("moved");
            let dir = temp.path().join("recovery");
            let app_with_store = || {
                let store = FolderStore::open_desktop(&dir).unwrap();
                RustGisApp::new(Session::new(Project::new("Survey")))
                    .with_services(Services { recovery: Some(Box::new(store)), ..Default::default() })
            };
            let mut app = app_with_store();
            app.run("project.saveAs", json!({"path":path})).unwrap();
            app.start_recovery_journal();
            app.run("project.rename", json!({"name":"Unsaved survey"})).unwrap();
            app.services.recovery.as_ref().unwrap().flush();
            drop(app);

            let mut app = app_with_store();
            {
                use rustgis_engine::{
                    analysis::control,
                    data::{progress, provenance::StampedReadError},
                };
                let stamp = app.autosave.offer.as_ref().unwrap().file_stamp.as_ref().unwrap();
                let control = control::Control::stoppable();
                let _probe = control::install_progress(Some(control.clone()));
                progress::begin(10);
                progress::step(3).unwrap();
                assert!(stamp.read_verified(&path, u64::MAX).is_ok());
                assert_eq!(control.progress(), Some((3, 10)));
                control.cancel();
                assert_eq!(stamp.read_verified(&path, u64::MAX), Err(StampedReadError::Cancelled));
            }
            let original_journal = app.autosave.offer.as_ref().unwrap().journal.unwrap();
            let journal = dir.join(format!("commands-{}.journal", original_journal.id));
            let held_journal = dir.join("held-journal");
            std::fs::rename(&path, &moved).unwrap();
            app.run("ui.recover", Value::Null).unwrap();
            wait_for_restore(&mut app);
            assert_eq!(
                app.run("ui.recover", Value::Null).unwrap_err(),
                "These changes can't be restored because Survey.rgis can't be opened."
            );
            assert!(!app.session.dirty() && journal.exists());
            drop(app);
            std::fs::rename(&moved, &path).unwrap();

            // Preserve size and time so only the digest can detect the changed bytes.
            let original = std::fs::read(&path).unwrap();
            let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
            let mut changed = original.clone();
            changed.push(b' ');
            changed.remove(0);
            let write = |bytes: &[u8]| {
                std::fs::write(&path, bytes).unwrap();
                std::fs::File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
            };
            write(&changed);
            let mut app = app_with_store();
            let stamp = app.autosave.offer.as_ref().unwrap().file_stamp.as_ref().unwrap();
            assert!(stamp.matches_metadata(&std::fs::metadata(&path).unwrap()));
            assert!(app.autosave.offer_file_issue.is_none());
            app.run("ui.recover", Value::Null).unwrap();
            wait_for_restore(&mut app);
            use egui_kittest::kittest::Queryable;
            let harness =
                egui_kittest::Harness::builder().allow_missing_glyphs().build_ui_state(|ui, app| super::super::offer(app, ui.ctx()), app);
            harness.get_by_label("These changes can't be restored because Survey.rgis was changed since.");
            assert!(harness.query_by_role_and_label(egui::Role::Button, "Restore").is_none());
            harness.get_by_role_and_label(egui::Role::Button, "Discard");
            harness.get_by_role_and_label(egui::Role::Button, "Later");
            drop(harness);

            write(&original);
            std::fs::rename(&journal, &held_journal).unwrap();
            let mut app = app_with_store();
            app.run("ui.recover", Value::Null).unwrap();
            wait_for_restore(&mut app);
            assert!(app.autosave.offer_error.as_ref().unwrap().contains("The unsaved changes couldn't be read"));
            assert!(app.autosave.offer.is_some() && !app.session.dirty());
            drop(app);
            std::fs::rename(&held_journal, &journal).unwrap();
            let mut harness = egui_kittest::Harness::builder()
                .allow_missing_glyphs()
                .build_ui_state(|ui, app| super::super::offer(app, ui.ctx()), app_with_store());
            harness.get_by_role_and_label(egui::Role::Button, "Restore").click();
            harness.step();
            let app = harness.state_mut();
            wait_for_restore(app);
            assert_eq!(app.session.project.name, "Unsaved survey");
            assert!(app.session.dirty());
            app.services.recovery.as_ref().unwrap().flush();
        }

        #[test]
        fn restore_opens_an_autosave_as_a_separate_copy() {
            use crate::{RustGisApp, Services};
            use egui_kittest::kittest::Queryable;
            use serde_json::json;

            // The last case's earlier autosave also stops partway: one notice says both losses.
            for (problem, earlier_stops) in [("changed", false), ("unreadable", false), ("same metadata", false), ("changed", true)] {
                let temp = tempfile::tempdir().unwrap();
                let dir = temp.path().join("recovery");
                let path = temp.path().join("Survey.rgis");
                let app_with_store = |autosave: bool| {
                    let store = FolderStore::open_desktop(&dir).unwrap();
                    RustGisApp::new(Session::new(Project::new("Survey"))).with_services(Services {
                        recovery: Some(Box::new(store)),
                        load_pref: Some(Box::new(move |key| (!autosave && key == super::super::MINUTES_PREF).then(|| "0".into()))),
                        ..Default::default()
                    })
                };
                let mut app = app_with_store(true);
                app.run("project.saveAs", json!({"path":path})).unwrap();
                app.start_recovery_journal();
                app.run("project.rename", json!({"name":"Latest unsaved edits"})).unwrap();
                app.services.recovery.as_ref().unwrap().flush();
                let source = super::describe(&dir.join(JOURNAL_LIVE)).journal.unwrap();
                drop(app);

                let unrelated_copy = problem == "changed";
                if unrelated_copy {
                    let other = Recovery {
                        name: "Other project".into(),
                        path: dir.join("Other.rgis").to_str().map(str::to_owned),
                        time: 2,
                        ..Recovery::default()
                    };
                    super::write(&dir, Project::new("Other project"), &other).unwrap();
                    std::fs::rename(dir.join(LIVE), dir.join("recovered-2.recovery")).unwrap();
                }
                let earlier = temp.path().join("earlier");
                let store = FolderStore::open_desktop(&earlier).unwrap();
                let mut session = Session::new(Project::new("Earlier survey"));
                session.on_journal = store.observe_commands(&session);
                let copy = Recovery {
                    name: session.project.name.clone(),
                    path: path.to_str().map(str::to_owned),
                    time: 1,
                    state: session.state(),
                    ..Recovery::default()
                };
                store.write(session.project.clone(), copy);
                session.run("layer.template", &json!({"template":"points","name":"Earlier journal edit"})).unwrap();
                if earlier_stops {
                    session
                        .run("layer.template", &json!({"template":"points","name":"Earlier stop","password":"synthetic-credential"}))
                        .unwrap();
                }
                store.flush();
                drop(session);
                drop(store);
                for file in std::fs::read_dir(&earlier).unwrap() {
                    let file = file.unwrap();
                    let name = file.file_name();
                    let target = if name == JOURNAL_LIVE { dir.join("recovered-1.journal-recovery") } else { dir.join(name) };
                    std::fs::rename(file.path(), target).unwrap();
                }

                let expected_message = match problem {
                    "changed" => {
                        std::fs::write(&path, "changed").unwrap();
                        Some("Survey.rgis was changed since, so your changes up to the last autosave will open as a separate copy.")
                    }
                    "unreadable" => {
                        std::fs::remove_file(&path).unwrap();
                        Some("RustGIS couldn't open Survey.rgis, so your changes up to the last autosave will open as a separate copy.")
                    }
                    _ => {
                        let modified = path.metadata().unwrap().modified().unwrap();
                        let mut bytes = std::fs::read(&path).unwrap();
                        bytes[0] = b' ';
                        std::fs::write(&path, bytes).unwrap();
                        std::fs::File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
                        None
                    }
                };
                let original = std::fs::read(&path).ok();

                let mut harness = egui_kittest::Harness::builder()
                    .allow_missing_glyphs()
                    .build_ui_state(|ui, app| super::super::offer(app, ui.ctx()), app_with_store(false));
                if let Some(message) = expected_message {
                    harness.get_by_label(message);
                }
                let notices_before = harness.state().session.notice_mark();
                harness.get_by_role_and_label(egui::Role::Button, "Restore").click();
                harness.step();
                let app = harness.state_mut();
                wait_for_restore(app);
                assert_eq!(app.session.project.name, "Earlier survey (recovered)");
                assert!(app.session.map().layer_by_name("Earlier journal edit").is_some());
                assert!(app.session.path.is_none(), "Save must choose a new destination");
                let mut expected_notices = vec!["Restored unsaved changes to Earlier survey (recovered). Save to keep them."];
                if unrelated_copy {
                    expected_notices.push("More unsaved changes will be offered next time RustGIS starts.");
                }
                expected_notices.push(if earlier_stops {
                    "Changes from “Layer Template” onward weren't restored: it used a password or other private detail. Changes made after the last autosave weren't restored either."
                } else {
                    "Changes made after the last autosave weren't restored. Do them again."
                });
                let notices = app.session.notices_since(notices_before).iter().map(|notice| notice.text.as_str()).collect::<Vec<_>>();
                assert_eq!(notices, expected_notices);
                let lost = app.session.notices_since(notices_before).iter().filter(|n| n.loss().is_some()).count();
                assert_eq!(lost, 1, "the newer changes left out are a counted loss");
                let summary = if earlier_stops {
                    "Changes before “Layer Template” are back. Do that step and any after it again."
                } else {
                    "Changes made after the last autosave are missing. Do them again."
                };
                assert_eq!(app.autosave.replay_summary.as_deref(), Some(summary));
                let store = app.services.recovery.as_ref().unwrap();
                store.flush();
                assert_eq!(store.waiting(), usize::from(unrelated_copy));
                if unrelated_copy {
                    assert_eq!(store.pending().unwrap().name, "Other project");
                }
                let retained = dir.join(format!("recovered-1.journal-recovery.restored-source-{}", source.id));
                let records = dir.join(format!("commands-{}.journal", source.id));
                assert!(retained.is_file() && records.is_file());
                drop(harness);

                // A second crash can recover the adopted copy again, but its source is
                // not offered, even though both files still exist with autosave off.
                let mut app = app_with_store(false);
                let store = app.services.recovery.as_ref().unwrap();
                assert_eq!(store.waiting(), 1 + usize::from(unrelated_copy));
                if unrelated_copy {
                    assert_eq!(store.pending().unwrap().name, "Other project");
                    app.run("ui.recover", json!({"discard":true})).unwrap();
                }
                assert_eq!(app.autosave.offer.as_ref().unwrap().name, "Earlier survey");
                app.run("ui.recover", serde_json::Value::Null).unwrap();
                wait_for_restore(&mut app);
                assert!(app.autosave.offer.is_none());
                assert!(retained.is_file() && records.is_file());
                let destination = temp.path().join("Recovered survey.rgis");
                app.run("project.saveAs", json!({"path":destination})).unwrap();
                super::super::tick_at(&mut app, None, web_time::Instant::now());
                app.services.recovery.as_ref().unwrap().flush();
                assert!(!retained.exists() && !records.exists());
                assert!(Project::load(&destination).unwrap().map().layer_by_name("Earlier journal edit").is_some());
                assert_eq!(std::fs::read(path).ok(), original);
            }
        }

        #[test]
        fn an_external_read_requests_a_copy_that_keeps_the_imported_rows() {
            use crate::{RustGisApp, Services};
            use serde_json::{Value, json};
            use web_time::Instant;

            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path().join("recovery");
            let path = temp.path().join("Survey.rgis");
            let sites = temp.path().join("sites.geojson");
            std::fs::write(&sites, r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#).unwrap();
            let app_with_store = || {
                let store = FolderStore::open_desktop(&dir).unwrap();
                RustGisApp::new(Session::new(Project::new("Survey")))
                    .with_services(Services { recovery: Some(Box::new(store)), ..Default::default() })
            };
            let mut app = app_with_store();
            app.run("project.saveAs", json!({"path":path})).unwrap();
            app.start_recovery_journal();
            app.run("layer.addData", json!({"path":sites,"qgisStyle":false})).unwrap();
            let store = app.services.recovery.as_ref().unwrap();
            store.flush();
            assert!(store.uses_saved_project());
            let anchor = super::describe(&dir.join(JOURNAL_LIVE)).journal.unwrap();
            let entries = std::fs::read_to_string(dir.join(format!("commands-{}.journal", anchor.id))).unwrap();
            let entry: Value = serde_json::from_str(entries.lines().last().unwrap()).unwrap();
            assert_eq!(entry["command"], "layer.addData");
            assert!(entry["stop"].is_null());
            assert!(store.checkpoint_requested());

            super::super::tick_at(&mut app, None, Instant::now());
            app.services.recovery.as_ref().unwrap().flush();
            assert!(!app.services.recovery.as_ref().unwrap().uses_saved_project());
            std::fs::remove_file(sites).unwrap();
            app.run("project.rename", json!({"name":"After import"})).unwrap();
            app.services.recovery.as_ref().unwrap().flush();
            drop(app);

            let mut app = app_with_store();
            app.run("ui.recover", Value::Null).unwrap();
            wait_for_restore(&mut app);
            assert_eq!(app.session.project.name, "After import");
            assert_eq!(app.session.map().layer_by_name("sites").unwrap().dataset.features.len(), 1);
            assert!(app.autosave.replay_summary.is_none());
        }

        #[test]
        fn file_base_replay_repairs_terrain_before_taking_undo_steps() {
            use crate::{RustGisApp, Services};
            use serde_json::{Value, json};

            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path().join("recovery");
            let path = temp.path().join("Terrain.rgis");
            std::fs::write(&path, include_str!("../../../schema/fixtures/terrain_water_fields_lost.rgis")).unwrap();
            let app_with_store = || {
                let store = FolderStore::open_desktop(&dir).unwrap();
                RustGisApp::new(Session::new(Project::default()))
                    .with_services(Services { recovery: Some(Box::new(store)), ..Default::default() })
            };
            let mut app = app_with_store();
            app.run("project.open", json!({"path":path})).unwrap();
            let repaired = app.session.map().view.terrain.clone().unwrap();
            assert!(repaired.water.as_ref().unwrap().level.is_none());
            app.start_recovery_journal();
            app.run("edit.addField", json!({"layer":"lagos","name":"nivel","type":"double"})).unwrap();
            let store = app.services.recovery.as_ref().unwrap();
            store.flush();
            assert!(store.uses_saved_project());
            drop(app);

            let mut app = app_with_store();
            app.run("ui.recover", Value::Null).unwrap();
            wait_for_restore(&mut app);
            assert_eq!(app.session.map().view.terrain.as_ref(), Some(&repaired));
            assert!(app.session.map().layer_by_name("lagos").unwrap().dataset.field_index("nivel").is_some());
            assert!(app.session.notices_since(0).iter().any(|n| n.text.contains("water level field 'nivel' isn't a numeric field")));
            app.run("edit.undo", Value::Null).unwrap();
            assert!(app.session.map().layer_by_name("lagos").unwrap().dataset.field_index("nivel").is_none());
            assert_eq!(app.session.map().view.terrain.as_ref(), Some(&repaired));
        }

        #[test]
        fn a_verified_file_journal_continues_after_restore() {
            use crate::{RustGisApp, Services};
            use serde_json::{Value, json};
            use web_time::Instant;

            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path().join("recovery");
            let path = temp.path().join("Terrain.rgis");
            let mut fixture: Value = serde_json::from_str(include_str!("../../../schema/fixtures/terrain_block_polygon.rgis")).unwrap();
            fixture["maps"][0]["view"]["terrain"]["block"]["shape"]["polygon"]["layer"] = json!("Missing polygons");
            std::fs::write(&path, fixture.to_string()).unwrap();
            let app_with_store = || {
                let store = FolderStore::open_desktop(&dir).unwrap();
                let mut app = RustGisApp::new(Session::new(Project::default()))
                    .with_services(Services { recovery: Some(Box::new(store)), ..Default::default() });
                app.start_recovery_journal();
                app
            };
            let polygon_notices = |app: &RustGisApp| {
                app.session.notices_since(0).iter().filter(|n| n.text.contains("cut to a layer that is missing")).count()
            };
            let mut app = app_with_store();
            app.run("project.open", json!({"path":path})).unwrap();
            assert_eq!(polygon_notices(&app), 1);
            app.run("project.rename", json!({"name":"First edit"})).unwrap();
            app.services.recovery.as_ref().unwrap().flush();
            let first = super::describe(&dir.join(JOURNAL_LIVE));
            assert!(first.file_stamp.is_some());
            drop(app);

            let mut app = app_with_store();
            // The live session already used some state IDs before accepting the recovered work.
            app.run("project.new", json!({"name":"Clean project"})).unwrap();
            app.run("ui.recover", Value::Null).unwrap();
            wait_for_restore(&mut app);
            assert_eq!(app.session.project.name, "First edit");
            assert_eq!(polygon_notices(&app), 1);

            app.run("layer.template", json!({"template":"points","name":"Second edit"})).unwrap();
            app.services.recovery.as_ref().unwrap().flush();
            super::super::tick_at(&mut app, None, Instant::now());
            let store = app.services.recovery.as_ref().unwrap();
            store.flush();
            assert!(store.uses_saved_project());
            let continued = super::describe(&dir.join(JOURNAL_LIVE));
            assert_eq!(continued.journal, first.journal);
            assert_eq!(continued.file_stamp, first.file_stamp);
            drop(app);

            let mut app = app_with_store();
            app.run("ui.recover", Value::Null).unwrap();
            wait_for_restore(&mut app);
            assert_eq!(app.session.project.name, "First edit");
            assert!(app.session.map().layer_by_name("Second edit").is_some());
            assert_eq!(polygon_notices(&app), 1);
            assert!(app.autosave.replay_summary.is_none());
            app.run("edit.undo", Value::Null).unwrap();
            assert!(app.session.map().layer_by_name("Second edit").is_none());
            app.run("edit.undo", Value::Null).unwrap();
            assert_eq!(app.session.project.name, "Terrain");
            app.services.recovery.as_ref().unwrap().flush();
        }

        #[test]
        fn a_saved_file_base_keeps_the_opened_package() {
            use crate::{RustGisApp, Services};
            use serde_json::{Value, json};

            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path().join("recovery");
            let package = temp.path().join("Original.rgispkg");
            let path = temp.path().join("Survey.rgis");
            let app_with_store = || {
                let store = FolderStore::open_desktop(&dir).unwrap();
                let mut app = RustGisApp::new(Session::new(Project::new("Survey")))
                    .with_services(Services { recovery: Some(Box::new(store)), ..Default::default() });
                app.start_recovery_journal();
                app
            };
            let mut maker = Session::new(Project::new("Package project"));
            maker.run("project.package", &json!({"path":package})).unwrap();
            let original = std::fs::read(&package).unwrap();
            let package = package.canonicalize().unwrap();

            let mut app = app_with_store();
            app.run("project.open", json!({"path":package})).unwrap();
            app.run("project.saveAs", json!({"path":path})).unwrap();
            let path = std::path::absolute(path).unwrap();
            assert_eq!(app.session.opened_package(), Some(package.as_path()));
            let return_params = json!({"path":package});
            let blocked = app.session.run("offline.package", &return_params).unwrap_err();
            assert!(blocked.contains("open project's own file"));
            app.run("project.rename", json!({"name":"Edited survey"})).unwrap();
            let store = app.services.recovery.as_ref().unwrap();
            store.flush();
            assert!(store.uses_saved_project());
            assert_eq!(super::describe(&dir.join(JOURNAL_LIVE)).package.as_deref(), package.to_str());
            drop(app);

            let mut app = app_with_store();
            app.run("ui.recover", Value::Null).unwrap();
            wait_for_restore(&mut app);
            assert_eq!(app.session.project.name, "Edited survey");
            assert_eq!(app.session.opened_package(), Some(package.as_path()));
            assert_eq!(app.session.path.as_deref(), Some(path.as_path()));
            assert!(app.autosave.replay_summary.is_none());
            assert_eq!(app.session.run("offline.package", &return_params).unwrap_err(), blocked);
            app.run("project.save", Value::Null).unwrap();
            assert_eq!(Project::load(&path).unwrap().name, "Edited survey");
            assert_eq!(std::fs::read(package).unwrap(), original);
            app.services.recovery.as_ref().unwrap().flush();
        }

        #[test]
        fn a_saved_file_that_changes_before_restore_finishes_gets_a_full_copy() {
            use crate::{RustGisApp, Services};
            use serde_json::{Value, json};

            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("Survey.rgis");
            let dir = temp.path().join("recovery");
            let app_with_store = || {
                let store = FolderStore::open_desktop(&dir).unwrap();
                let mut app = RustGisApp::new(Session::new(Project::new("Survey")))
                    .with_services(Services { recovery: Some(Box::new(store)), ..Default::default() });
                app.start_recovery_journal();
                app
            };
            let mut app = app_with_store();
            app.run("project.saveAs", json!({"path":path})).unwrap();
            app.run("project.rename", json!({"name":"Unsaved survey"})).unwrap();
            app.services.recovery.as_ref().unwrap().flush();
            drop(app);

            let mut app = app_with_store();
            app.run("ui.recover", Value::Null).unwrap();
            wait_for_replay_result(&app);
            std::fs::write(&path, "the project file changed after verification").unwrap();
            super::super::finish_replay(&mut app);
            let store = app.services.recovery.as_ref().unwrap();
            store.flush();
            assert!(app.session.path.is_none());
            assert_eq!(app.session.project.name, "Unsaved survey (recovered)");
            let live = dir.join(JOURNAL_LIVE);
            assert!(live.is_file() && super::describe(&live).file_stamp.is_none());
            drop(app);

            let mut app = app_with_store();
            app.run("ui.recover", Value::Null).unwrap();
            wait_for_restore(&mut app);
            assert_eq!(app.session.project.name, "Unsaved survey (recovered)");
            assert!(app.session.path.is_none());
            assert_eq!(std::fs::read_to_string(path).unwrap(), "the project file changed after verification");
            app.services.recovery.as_ref().unwrap().flush();
        }

        #[test]
        fn a_saved_file_that_becomes_unusable_while_editing_gets_a_full_copy() {
            use crate::{RustGisApp, Services};
            use serde_json::json;

            for problem in ["missing before edit", "removed", "unreadable", "unrecorded"] {
                #[cfg(not(unix))]
                if problem == "unreadable" {
                    continue;
                }
                let temp = tempfile::tempdir().unwrap();
                let path = temp.path().join("Survey.rgis");
                let dir = temp.path().join("recovery");
                let store = FolderStore::open_desktop(&dir).unwrap();
                let mut app = RustGisApp::new(Session::new(Project::new("Survey")))
                    .with_services(Services { recovery: Some(Box::new(store)), ..Default::default() });
                app.run("project.saveAs", json!({"path":path})).unwrap();
                app.start_recovery_journal();
                if problem == "missing before edit" {
                    std::fs::remove_file(&path).unwrap();
                }
                app.run("project.rename", json!({"name":"Unsaved survey"})).unwrap();
                let store = app.services.recovery.as_ref().unwrap();
                store.flush();
                match problem {
                    "missing before edit" => assert!(store.first_copy_requested()),
                    "removed" => {
                        assert!(store.uses_saved_project());
                        std::fs::remove_file(&path).unwrap();
                    }
                    #[cfg(unix)]
                    "unreadable" => {
                        use std::os::unix::fs::PermissionsExt as _;
                        assert!(store.uses_saved_project());
                        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
                        // A privileged test process may still be able to read the file.
                        if std::fs::File::open(&path).is_ok() {
                            continue;
                        }
                        let about = super::describe(&dir.join(JOURNAL_LIVE));
                        assert!(about.file_stamp.unwrap().matches_metadata(&path.metadata().unwrap()));
                    }
                    _ => {
                        // Fall back also if project state advanced outside the recorded commands.
                        assert!(store.uses_saved_project());
                        app.session.on_journal = None;
                        app.session.run("project.rename", &json!({"name":"Unrecorded survey"})).unwrap();
                    }
                }
                store.write(app.session.project.clone(), Recovery { scheduled: true, ..super::super::about(&app) });
                store.flush();
                let copy = dir.join(JOURNAL_LIVE);
                assert!(super::describe(&copy).file_stamp.is_none());
                assert!(super::read_copy(&copy).unwrap().contains(app.session.project.name.as_str()));
            }
        }

        #[test]
        fn an_unrecorded_state_stops_the_journal_before_the_next_edit() {
            use crate::{RustGisApp, Services};
            use serde_json::json;

            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path().join("recovery");
            let path = temp.path().join("Survey.rgis");
            let store = FolderStore::open_desktop(&dir).unwrap();
            let mut app = RustGisApp::new(Session::new(Project::new("Survey")))
                .with_services(Services { recovery: Some(Box::new(store)), ..Default::default() });
            app.run("project.saveAs", json!({"path":path})).unwrap();
            app.start_recovery_journal();
            app.run("project.rename", json!({"name":"Recorded"})).unwrap();
            let store = app.services.recovery.as_ref().unwrap();
            store.flush();
            assert!(store.uses_saved_project());
            let header = super::describe(&dir.join(JOURNAL_LIVE));

            let observer = app.session.on_journal.take();
            app.run("layer.template", json!({"template":"points","name":"Unrecorded"})).unwrap();
            app.session.on_journal = observer;
            app.run("project.rename", json!({"name":"After the gap"})).unwrap();
            let store = app.services.recovery.as_ref().unwrap();
            store.flush();
            assert!(store.checkpoint_requested());
            assert!(store.take_error().unwrap().contains("couldn't record some changes"));
            let mut base = Session::new(Project::load(&path).unwrap());
            let control = rustgis_engine::analysis::control::Control::stoppable();
            let resumed = super::journal::replay(&dir, &header, &mut base, &control).unwrap();
            assert_eq!(resumed.count, 1);
            assert!(resumed.stopped.is_some());
            assert_eq!(base.project.name, "Recorded");

            store.write(app.session.project.clone(), Recovery { scheduled: true, ..super::super::about(&app) });
            store.flush();
            assert!(!store.uses_saved_project());
            let text = super::read_copy(&dir.join(JOURNAL_LIVE)).unwrap();
            let restored = Project::from_json(&text).unwrap();
            assert_eq!(restored.name, "After the gap");
            assert!(restored.map().layer_by_name("Unrecorded").is_some());
        }

        #[test]
        fn scheduled_recovery_keeps_sync_changes_outside_undo() {
            use crate::{RustGisApp, Services};
            use rustgis_engine::data::sync::{FileSync, Synced};
            use serde_json::json;

            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path().join("recovery");
            let store = FolderStore::open_desktop(&dir).unwrap();
            let mut app = RustGisApp::new(Session::new(Project::new("Survey")))
                .with_services(Services { recovery: Some(Box::new(store)), ..Default::default() });
            app.run("project.saveAs", json!({"path":temp.path().join("Survey.rgis")})).unwrap();
            app.start_recovery_journal();
            app.run("layer.template", json!({"template":"points","name":"Sites"})).unwrap();
            let store = app.services.recovery.as_ref().unwrap();
            store.flush();
            assert!(store.uses_saved_project());

            let state = app.session.state();
            let layer = app.session.project.map_mut().layers.first_mut().unwrap();
            let sync = Synced::record(FileSync::default(), &layer.dataset).unwrap();
            layer.synced = Some(sync.clone());
            app.session.mark_unsaved();
            assert_eq!(app.session.state(), state);
            store.write(app.session.project.clone(), Recovery { scheduled: true, ..super::super::about(&app) });
            store.flush();
            assert!(!store.uses_saved_project());
            let text = super::read_copy(&dir.join(JOURNAL_LIVE)).unwrap();
            let restored = Project::from_json(&text).unwrap();
            assert_eq!(restored.map().layer_by_name("Sites").unwrap().synced.as_ref(), Some(&sync));
        }

        #[test]
        fn an_edit_right_after_save_gets_a_base_even_during_the_copy_cooldown() {
            use crate::{RustGisApp, Services};
            use serde_json::{Value, json};
            use web_time::{Duration, Instant};

            let dir = tempfile::tempdir().unwrap();
            let dir = dir.path();
            let app_with_store = || {
                let store = FolderStore::open_desktop(dir).unwrap();
                RustGisApp::new(Session::new(Project::default()))
                    .with_services(Services { recovery: Some(Box::new(store)), ..Default::default() })
            };
            let mut app = app_with_store();
            // Exercise the full-copy fallback's cooldown path.
            app.session.set_recovery_file_capture(false);
            app.start_recovery_journal();
            let start = Instant::now();
            let ctx = egui::Context::default();
            app.run("layout.new", Value::Null).unwrap();
            app.services.recovery.as_ref().unwrap().flush();
            super::super::tick_at(&mut app, Some(&ctx), start);
            app.services.recovery.as_ref().unwrap().flush();
            assert_eq!(app.autosave.last_forced, Some(start));

            let path = dir.join("Survey.rgis");
            app.run("project.saveAs", json!({"path": path})).unwrap();
            app.run("project.rename", json!({"name":"After save"})).unwrap();
            app.services.recovery.as_ref().unwrap().flush();
            let soon = start + Duration::from_secs(1);
            super::super::tick_at(&mut app, Some(&ctx), soon);
            assert_eq!(app.autosave.last_forced, Some(soon));
            // This edit follows the snapshot in the writer's queue and must land in its journal.
            app.run("layer.template", json!({"template":"points","name":"Sites"})).unwrap();
            app.services.recovery.as_ref().unwrap().flush();
            assert_eq!(super::describe(&dir.join(JOURNAL_LIVE)).name, "After save");
            drop(app);

            let mut restarted = app_with_store();
            restarted.run("ui.recover", Value::Null).unwrap();
            wait_for_restore(&mut restarted);
            assert_eq!(restarted.session.project.name, "After save");
            assert!(restarted.session.map().layer_by_name("Sites").is_some());
            assert!(restarted.autosave.replay_summary.is_none());
            restarted.services.recovery.as_ref().unwrap().flush();
        }

        #[test]
        fn enabling_autosave_after_restore_keeps_the_old_copy_until_a_new_base_lands() {
            use crate::{RustGisApp, Services};
            use serde_json::{Value, json};
            use web_time::Instant;

            let dir = tempfile::tempdir().unwrap();
            let dir = dir.path();
            let live = dir.join(JOURNAL_LIVE);
            let store = FolderStore::open_desktop(dir).unwrap();
            let mut session = Session::new(Project::new("Survey"));
            session.on_journal = store.observe_commands(&session);
            store.write(session.project.clone(), Recovery { state: session.state(), ..Default::default() });
            session.run("project.rename", &json!({"name":"Restored survey"})).unwrap();
            store.flush();
            drop(store);

            let store = FolderStore::open_desktop(dir).unwrap();
            let old = store.replay_source().unwrap().path;
            let anchor = store.pending().unwrap().journal.unwrap();
            let journal = dir.join(format!("commands-{}.journal", anchor.id));
            let mut app = RustGisApp::new(Session::new(Project::default()))
                .with_services(Services { recovery: Some(Box::new(store)), ..Default::default() });
            app.run("ui.autosave", json!({"minutes":0})).unwrap();
            app.run("ui.recover", Value::Null).unwrap();
            wait_for_restore(&mut app);
            assert_eq!(app.session.project.name, "Restored survey");
            assert!(app.session.dirty());
            super::super::tick_at(&mut app, None, Instant::now());
            app.services.recovery.as_ref().unwrap().flush();
            assert!(old.is_file() && journal.is_file());

            // A directory blocks the replacement even though the old copy is still readable.
            std::fs::create_dir(&live).unwrap();
            app.run("ui.autosave", json!({"minutes":5})).unwrap();
            app.services.recovery.as_ref().unwrap().flush();
            assert_eq!(app.autosave.written, Some(app.session.revision), "enabling autosave submits a copy immediately");
            assert!(old.is_file() && journal.is_file(), "the failed first write leaves the original recovery intact");

            std::fs::remove_dir(&live).unwrap();
            super::super::tick_at(&mut app, None, Instant::now());
            app.services.recovery.as_ref().unwrap().flush();
            assert_eq!(super::describe(&live).name, "Restored survey");
            assert!(!old.exists() && !journal.exists());
        }

        /// A skipped copy is written when the newer one that replaced it fails, and
        /// still in order: a removal queued after both removes it.
        #[test]
        fn a_skipped_copy_stands_in_for_a_newer_one_that_failed() {
            let dir = std::env::temp_dir().join(format!("rustgis-autosave-skip-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let copy = |name: &str| Job::Write(Box::new(Project::new(name)), Recovery { name: name.into(), ..Recovery::default() });
            let (held, error) = run(&dir, vec![copy("older"), copy("newer")]);
            assert!(held.unwrap().contains("\"older\""), "the skipped copy is kept");
            assert!(error.unwrap().contains("too large"), "the newer one's failure is told");
            let (held, _) = run(&dir, vec![copy("older"), copy("newer"), Job::Clear]);
            assert!(held.is_none(), "removed after, as asked");
            // Three queued: the two newer ones fail, the oldest is still written.
            let (held, error) = run(&dir, vec![copy("older"), copy("newer"), copy("newer still")]);
            assert!(held.unwrap().contains("\"older\""), "the viable copy is kept");
            assert!(error.is_some());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use rustgis_engine::{Project, Session};
    use serde_json::{Value, json};

    use super::{Duration, Instant, PHONE_INTERVAL, Recovery, RecoveryStore, now_secs, tick, tick_at};
    use crate::{RustGisApp, Services};

    /// A store that counts the copies and removals asked of it and fails the next copy when
    /// told to.
    #[derive(Clone, Default)]
    struct Counting(Rc<RefCell<(usize, Option<String>, usize)>>, Rc<std::cell::Cell<(bool, bool)>>);

    impl RecoveryStore for Counting {
        /// Counts the copy; a failure set by the test is reported as the worker's would be.
        fn write(&self, _: Project, _: Recovery) {
            self.0.borrow_mut().0 += 1;
            self.1.set((false, self.1.get().1));
        }
        /// Counts the removal.
        fn clear(&self) {
            self.0.borrow_mut().2 += 1;
        }
        /// Nothing is in flight.
        fn flush_for(&self, _: Duration) {}
        /// Nothing waits.
        fn pending(&self) -> Option<Recovery> {
            None
        }
        /// Nothing waits.
        fn waiting(&self) -> usize {
            0
        }
        /// Nothing waits.
        fn read_pending(&self) -> Result<String, String> {
            Err("none".into())
        }
        /// Nothing waits.
        fn discard_pending(&self) {}
        /// Nothing waits.
        fn adopt_pending(&self) {}
        /// The failure set by the test, once.
        fn take_error(&self) -> Option<String> {
            self.0.borrow_mut().1.take()
        }

        #[cfg(not(target_arch = "wasm32"))]
        fn checkpoint_requested(&self) -> bool {
            self.1.get().0
        }
        #[cfg(not(target_arch = "wasm32"))]
        fn copy_pending(&self) -> bool {
            self.1.get().1
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn forced_journal_copies_wait_for_the_previous_copy_and_cooldown() {
        let store = Counting::default();
        let mut app = RustGisApp::new(Session::new(Project::default()))
            .with_services(Services { recovery: Some(Box::new(store.clone())), ..Default::default() });
        let ctx = egui::Context::default();
        let start = Instant::now();
        app.session.mark_unsaved();
        store.1.set((true, true));
        tick_at(&mut app, Some(&ctx), start);
        assert_eq!(store.0.borrow().0, 0);
        assert!(store.checkpoint_requested(), "the pending copy must not consume the request");
        store.1.set((true, false));
        tick_at(&mut app, Some(&ctx), start);
        assert_eq!(store.0.borrow().0, 1);
        assert!(!store.checkpoint_requested());
        store.1.set((true, false));
        tick_at(&mut app, Some(&ctx), start + Duration::from_secs(1));
        assert_eq!(store.0.borrow().0, 1);
        assert!(store.checkpoint_requested());
        tick_at(&mut app, Some(&ctx), start + super::JOURNAL_CHECKPOINT_INTERVAL);
        assert_eq!(store.0.borrow().0, 2);
    }

    /// A copy that failed in the background is made again at the next interval,
    /// though the project hasn't changed since, and the failure is told once.
    #[test]
    fn a_failed_copy_is_retried() {
        let store = Counting::default();
        let mut app = RustGisApp::new(Session::new(Project::default()))
            .with_services(Services { recovery: Some(Box::new(store.clone())), ..Default::default() });
        let ctx = egui::Context::default();
        app.run("layer.template", json!({"template": "points", "name": "Unsaved"})).unwrap();
        tick(&mut app, &ctx);
        assert_eq!(store.0.borrow().0, 1);
        // Unchanged: nothing more, even once the interval has passed.
        app.autosave.last = None;
        tick(&mut app, &ctx);
        assert_eq!(store.0.borrow().0, 1);
        // The write failed: told, and made again once the interval has passed.
        app.autosave.last = Some(web_time::Instant::now());
        store.0.borrow_mut().1 = Some("disk full".into());
        tick(&mut app, &ctx);
        assert!(app.session.notices.iter().any(|n| n.error && n.text.contains("disk full")));
        assert_eq!(store.0.borrow().0, 1, "not before the interval");
        app.autosave.last = None;
        tick(&mut app, &ctx);
        assert_eq!(store.0.borrow().0, 2);
        store.0.borrow_mut().1 = Some("disk full".into());
        let told = app.session.notices.len();
        tick(&mut app, &ctx);
        assert_eq!(app.session.notices.len(), told, "the same failure is told once");
        // Saved after a failure: the copy an earlier write left is still removed.
        app.run(
            "project.saveAs",
            json!({"path": std::env::temp_dir().join(format!("rustgis-retry-{}.rgis", std::process::id())).display().to_string()}),
        )
        .unwrap();
        tick(&mut app, &ctx);
        assert_eq!(store.0.borrow().2, 1, "removed once saved");
        let _ = std::fs::remove_file(std::env::temp_dir().join(format!("rustgis-retry-{}.rgis", std::process::id())));
    }

    #[test]
    fn phone_submits_one_edit_immediately_and_clears_after_save() {
        let store = Counting::default();
        let mut app = RustGisApp::new(Session::new(Project::default())).with_edit_recovery(Box::new(store.clone()));
        let ctx = egui::Context::default();
        let start = Instant::now();
        tick_at(&mut app, Some(&ctx), start);
        assert_eq!(store.0.borrow().0, 0, "a clean project needs no copy");

        app.run("layer.template", json!({"template": "points", "name": "Sites"})).unwrap();
        tick_at(&mut app, Some(&ctx), start);
        assert_eq!(store.0.borrow().0, 1, "the edit submits in the same frame");

        app.session.mark_saved();
        tick_at(&mut app, Some(&ctx), start);
        assert_eq!(store.0.borrow().2, 1, "an explicit save clears the copy");
    }

    #[test]
    fn phone_submits_a_burst_once_immediately_and_once_at_the_deadline() {
        let store = Counting::default();
        let mut app = RustGisApp::new(Session::new(Project::default())).with_edit_recovery(Box::new(store.clone()));
        let ctx = egui::Context::default();
        let start = Instant::now();
        app.run("layer.template", json!({"template": "points", "name": "Sites"})).unwrap();
        tick_at(&mut app, Some(&ctx), start);
        assert_eq!(store.0.borrow().0, 1);

        for millis in [500, 1_000, 1_999] {
            app.run("edit.addFeature", json!({"layer": "Sites", "geometry": {"type": "Point", "coordinates": [10, 5]}})).unwrap();
            tick_at(&mut app, Some(&ctx), start + Duration::from_millis(millis));
            assert_eq!(store.0.borrow().0, 1, "still within the interval");
        }
        let latest = app.session.state();
        tick_at(&mut app, Some(&ctx), start + PHONE_INTERVAL);
        assert_eq!(store.0.borrow().0, 2, "the last edit did not move the deadline");
        assert_eq!(app.autosave.written, Some(latest));
        app.run("tool.set", json!({"tool": "select"})).unwrap();
        tick_at(&mut app, Some(&ctx), start + 2 * PHONE_INTERVAL);
        assert_eq!(store.0.borrow().0, 2, "a view change needs no copy");
    }

    #[test]
    fn phone_exit_writes_the_edit_still_within_the_interval() {
        let dir = tempfile::tempdir().unwrap();
        let mut app =
            RustGisApp::new(Session::new(Project::default())).with_edit_recovery(Box::new(super::FolderStore::open(dir.path()).unwrap()));
        let ctx = egui::Context::default();
        let start = Instant::now();
        app.run("layer.template", json!({"template": "points", "name": "Sites"})).unwrap();
        tick_at(&mut app, Some(&ctx), start);
        app.run("edit.addFeature", json!({"layer": "Sites", "geometry": {"type": "Point", "coordinates": [10, 5]}})).unwrap();
        tick_at(&mut app, Some(&ctx), start + Duration::from_secs(1));
        assert_ne!(app.autosave.written, Some(app.session.state()));

        app.finish_recovery_copy();
        drop(app);

        let mut restarted =
            RustGisApp::new(Session::new(Project::default())).with_edit_recovery(Box::new(super::FolderStore::open(dir.path()).unwrap()));
        restarted.run("ui.recover", json!(null)).unwrap();
        assert_eq!(restarted.session.map().layers[0].dataset.features.len(), 1);
        restarted.services.recovery.as_ref().unwrap().flush();
    }

    /// Capture and checkpoint in one UI frame. With no exit hook or later frame, the next
    /// run can return the point and its photo to the home project once the writer has finished.
    #[test]
    fn phone_offers_a_captured_point_and_can_bring_the_recovered_package_back() {
        use rustgis_engine::data::zip;
        use rustgis_engine::map::{TileKind, TileLayer};

        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let basemap = dir.join("site.mbtiles");
        std::fs::write(&basemap, b"basemap bytes").unwrap();
        let sent = dir.join("Survey.rgisfield");
        let photo = dir.join("site.jpg");
        std::fs::write(&photo, b"photo bytes").unwrap();

        let mut home = Session::new(Project::new("Home"));
        home.path = Some(dir.join("Home.rgis"));
        home.run("layer.template", &json!({"template": "points", "name": "Sites"})).unwrap();
        home.map_mut().tiles.push(TileLayer::new("Site", TileKind::MbTiles, basemap.to_str().unwrap()));
        home.run("offline.package", &json!({"path": sent, "name": "Survey", "extent": [-20, -40, 60, 40]})).unwrap();

        let files = zip::read(&std::fs::read(&sent).unwrap()).unwrap();
        // Model the shell after opening the archive: the engine resolves unpacked files
        // to absolute paths. Use the test's own folder in place of the app's data directory.
        let unpacked = dir.join("field");
        for (name, bytes) in &files {
            let path = unpacked.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        let mut project = Project::load(&unpacked.join("Survey.rgis")).unwrap();
        let origin = project.field_origin.clone().unwrap();
        let expected_basemap = project.maps[0].tiles[0].url.clone();
        assert_eq!(std::path::Path::new(&expected_basemap), unpacked.join("basemaps/site.mbtiles"));
        // Simulate the camera taking a photo in the private folder before the edit.
        project.maps[0].layers[0].dataset.fields.push(rustgis_engine::data::Field::new("photos", rustgis_engine::data::FieldType::Text));
        let mut session = Session::new(project);
        session.restore_recovery_paths(None, Some(sent.clone()));
        session.mark_saved();
        let recovery = dir.join("recovery");
        let mut app = RustGisApp::new(session).with_edit_recovery(Box::new(super::FolderStore::open(&recovery).unwrap()));
        app.fonts_frames = 2;
        app.chrome = Some(|app, _| {
            if !app.session.dirty() {
                app.run_by_user("edit.enable", json!({"on": true})).unwrap();
                let photo = app.session.opened_package().unwrap().with_file_name("site.jpg");
                app.run_by_user(
                    "edit.addFeature",
                    json!({"layer": "Sites", "geometry": {"type": "Point", "coordinates": [10, 5]}, "attributes": {"photos": photo}}),
                )
                .unwrap();
            }
        });
        let ctx = egui::Context::default();
        let mut frame = ctx.run_ui(egui::RawInput::default(), |ui| app.ui(ui));
        frame.textures_delta.clear();
        assert_eq!(app.autosave.written, Some(app.session.state()), "the editing frame submits the copy");
        app.services.recovery.as_ref().unwrap().flush();
        drop(app);

        let mut restarted =
            RustGisApp::new(Session::new(Project::default())).with_edit_recovery(Box::new(super::FolderStore::open(&recovery).unwrap()));
        assert_eq!(restarted.run("ui.autosave", json!(null)).unwrap()["pending"]["name"], "Survey");
        restarted.run("ui.recover", json!(null)).unwrap();
        assert!(restarted.session.dirty() && restarted.session.path.is_none());
        assert_eq!(restarted.session.opened_package(), Some(sent.as_path()));
        assert_eq!(restarted.session.project.field_origin.as_ref(), Some(&origin));
        assert_eq!(restarted.session.map().tiles[0].url, expected_basemap);

        let back = dir.join("Return.rgisfield");
        restarted.session.run("offline.package", &json!({"path": back})).unwrap();
        // The home device can see only the returned package, so it has to unpack the photo.
        std::fs::remove_file(photo).unwrap();
        let result = home.run("offline.bringBack", &json!({"path": back})).unwrap();
        assert_eq!(result["added"], 1);
        assert_eq!(result["photos"], 1);
        assert_eq!(std::fs::read(dir.join("Survey photos/site.jpg")).unwrap(), b"photo bytes");
        restarted.services.recovery.as_ref().unwrap().flush();
    }

    /// Hidden fill settings are ordinary project data and survive package recovery.
    #[test]
    fn phone_recovers_a_field_packages_hidden_fill() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = Session::new(Project::new("Survey"));
        session.map_mut().name = "Survey (offline)".into();
        session.run("layer.template", &json!({"template": "polygons", "name": "Parcels"})).unwrap();
        session.run("layer.color", &json!({"layer": "Parcels", "color": "#33669964"})).unwrap();
        let parcels = session.map().layer_by_name("Parcels").unwrap();
        let renderer = parcels.renderer.clone();
        let layer = parcels.id;
        session.active_layer = Some(layer);
        session.restore_recovery_paths(None, Some(dir.path().join("Survey.rgisfield")));
        let mut app = RustGisApp::new(session).with_edit_recovery(Box::new(super::FolderStore::open(dir.path()).unwrap()));
        app.run("layer.noFill", json!({"layer": "Parcels"})).unwrap();
        app.finish_recovery_copy();
        drop(app);

        let mut restarted =
            RustGisApp::new(Session::new(Project::default())).with_edit_recovery(Box::new(super::FolderStore::open(dir.path()).unwrap()));
        restarted.run("ui.recover", json!(null)).unwrap();
        restarted.session.active_layer = Some(layer);
        let mark = restarted.session.notice_mark();
        restarted.run("layer.restoreFill", json!({"layer": "Parcels"})).unwrap();
        assert!(restarted.session.notices_since(mark).is_empty());
        assert_eq!(restarted.session.map().layer_by_name("Parcels").unwrap().renderer, renderer);
        restarted.services.recovery.as_ref().unwrap().flush();
    }

    #[test]
    fn recovery_actions_are_reachable_after_scrolling_a_long_diagnostic() {
        use egui_kittest::kittest::Queryable;

        let mut app = RustGisApp::new(Session::new(Project::default()));
        app.autosave.offer = Some(Recovery { name: "Survey".into(), time: now_secs(), ..Recovery::default() });
        app.autosave.offer_error = Some(
            (1..=12)
                .map(|line| format!("Diagnostic line {line} of 12 for the copy that was kept with unsaved changes."))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(360.0, 360.0))
            .allow_missing_glyphs()
            .with_context_setup(|ctx| crate::theme::install_fonts(ctx, &[], None))
            .build_ui_state(|ui, app| super::offer(app, ui.ctx()), app);
        h.run();
        h.hover_at(egui::pos2(180.0, 240.0));
        h.run();
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -1000.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        });
        h.run();

        for label in ["Discard", "Later"] {
            let button = h.get_by_role_and_label(egui::Role::Button, label);
            assert!(h.ctx.content_rect().contains_rect(button.rect()), "{label} is outside the viewport");
        }
        h.get_by_role_and_label(egui::Role::Button, "Later").click();
        h.run();
        assert!(h.state().autosave.later);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn desktop_restores_an_autosave_without_its_journal() {
        let dir = tempfile::tempdir().unwrap();
        let store = super::FolderStore::open_desktop(dir.path()).unwrap();
        let original = dir.path().join("Survey.rgis");
        std::fs::write(&original, "original").unwrap();
        let mut s = Session::new(Project::new("Survey"));
        s.path = Some(original.clone());
        s.on_journal = store.observe_commands(&s);
        store.write(
            s.project.clone(),
            Recovery {
                name: s.project.name.clone(),
                state: s.state(),
                time: now_secs(),
                path: Some(original.to_string_lossy().into_owned()),
                ..Recovery::default()
            },
        );
        s.run("project.rename", &json!({"name":"Later"})).unwrap();
        store.flush();
        drop(store);

        let store = super::FolderStore::open_desktop(dir.path()).unwrap();
        let before = store.pending().unwrap();
        let journal = dir.path().join(format!("commands-{}.journal", before.journal.unwrap().id));
        let hidden = dir.path().join("unavailable");
        std::fs::rename(&journal, &hidden).unwrap();
        let mut restored = RustGisApp::new(Session::new(Project::new("Open")))
            .with_services(Services { recovery: Some(Box::new(store)), ..Default::default() });
        let wait = |app: &mut RustGisApp| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while app.autosave.replay.is_some() {
                super::finish_replay(app);
                assert!(Instant::now() < deadline, "recovery worker didn't finish");
                std::thread::sleep(Duration::from_millis(1)); // test-wait: wait for the worker's result slot without spinning.
            }
        };
        let control = rustgis_engine::analysis::control::Control::stoppable();
        control.cancel();
        let source = restored.services.recovery.as_ref().unwrap().replay_source().unwrap();
        super::start_replay(&mut restored, source, before, control);
        wait(&mut restored);
        assert!(restored.autosave.offer_error.is_none());
        assert_eq!(restored.session.project.name, "Open");

        restored.run("ui.recover", Value::Null).unwrap();
        restored.run("project.new", json!({"name":"Changed"})).unwrap();
        wait(&mut restored);
        assert!(restored.autosave.offer_error.is_none());
        assert_eq!(restored.session.project.name, "Changed");

        restored.run("ui.recover", Value::Null).unwrap();
        std::fs::write(&original, "another program saved a new version").unwrap();
        wait(&mut restored);
        assert_eq!(restored.session.project.name, "Survey (recovered)");
        assert!(restored.session.path.is_none(), "Save must ask for a new destination");
        assert_eq!(std::fs::read_to_string(&original).unwrap(), "another program saved a new version");
        assert!(restored.autosave.replay_summary.is_some());
        restored.services.recovery.as_ref().unwrap().flush();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn desktop_restarts_the_base_and_recovers_through_its_app_entry_point() {
        use rustgis_engine::data::loss::LossCode;
        for stopped in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let store = super::FolderStore::open_desktop(dir.path()).unwrap();
            let mut app = RustGisApp::new(Session::new(Project::default()))
                .with_services(Services { recovery: Some(Box::new(store)), ..Default::default() });
            app.start_recovery_journal();
            app.run("layer.template", json!({"template":"points","name":"Old"})).unwrap();
            app.run("project.new", json!({"name":"Survey"})).unwrap();
            // The first frame can adjust the blank project's theme after journaling is enabled.
            app.session.map_mut().basemap = rustgis_engine::map::Basemap::Midnight;
            app.run("layer.template", json!({"template":"points","name":"Sites"})).unwrap();
            app.run("edit.addFeature", json!({"layer":"Sites","geometry":{"type":"Point","coordinates":[10,5]}})).unwrap();
            if stopped {
                app.run("layer.template", json!({"template":"points","name":"Later","password":"synthetic-credential"})).unwrap();
            }
            app.services.recovery.as_ref().unwrap().flush();
            drop(app);

            let store = super::FolderStore::open_desktop(dir.path()).unwrap();
            let mut restored = RustGisApp::new(Session::new(Project::default()))
                .with_services(Services { recovery: Some(Box::new(store)), ..Default::default() });
            restored.start_recovery_journal();
            assert_eq!(restored.run("ui.recover", Value::Null).unwrap()["pending"], true);
            let deadline = Instant::now() + Duration::from_secs(5);
            while restored.autosave.replay.is_some() {
                super::finish_replay(&mut restored);
                assert!(Instant::now() < deadline, "recovery worker didn't finish");
                std::thread::sleep(Duration::from_millis(1)); // test-wait: wait for the worker's result slot without spinning.
            }
            assert!(restored.autosave.offer_error.is_none(), "{:?}", restored.autosave.offer_error);
            assert!(restored.session.map().layer_by_name("Old").is_none());
            assert_eq!(restored.session.map().basemap, rustgis_engine::map::Basemap::Midnight);
            assert_eq!(restored.session.map().layer_by_name("Sites").unwrap().dataset.features.len(), 1);
            let notices: Vec<_> = restored.session.notices.iter().filter(|n| n.loss() == Some(LossCode::DroppedRecoveryCommands)).collect();
            assert_eq!(notices.len(), usize::from(stopped));
            if let Some(notice) = notices.first() {
                assert!(notice.text.contains("password"), "{}", notice.text);
                assert_eq!(
                    restored.autosave.replay_summary.as_deref(),
                    Some("Changes before “Layer Template” are back. Do that step and any after it again.")
                );
            }
            assert!(restored.session.map().layer_by_name("Later").is_none());
            restored.run("edit.undo", Value::Null).unwrap();
            assert!(restored.session.map().layer_by_name("Sites").unwrap().dataset.features.is_empty());
            restored.services.recovery.as_ref().unwrap().flush();
        }
    }
}
