//! RustGIS desktop app.
//!
//! `rustgis [project.rgis | data.geojson|csv|shp …] [setup.rgissetup] [--sample] [--backend dx12|vulkan|gl|metal]`
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![cfg_attr(not(target_os = "macos"), forbid(unsafe_code))]
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use eframe::wgpu;
use rustgis_engine::{Project, Session};
use rustgis_ui_egui::RustGisApp;
use serde_json::json;

#[cfg(test)]
mod keychain_tests;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod macos_documents;
#[cfg(target_os = "macos")]
mod menu;
#[cfg(any(target_os = "macos", test))]
mod open_documents;

/// The app, and this run's marker (see [`running`]), cleared when eframe closes it.
struct App(RustGisApp, running::Shared, Menus, #[cfg(target_os = "macos")] open_documents::Inbox);

/// macOS: the menu bar (built once the app runs), the ids of the items chosen from it, and
/// the commands chosen and not run yet.
#[cfg(target_os = "macos")]
#[derive(Default)]
struct Menus {
    bar: Option<menu::MenuBar>,
    /// What the last build was for: a failed one is tried again only when that changes.
    tried: Option<menu::Signature>,
    /// The language and keymap the signature was last taken for: it's taken again only then.
    seen: Option<(rustgis_ui_egui::i18n::Lang, u64)>,
    chosen: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    pending: Vec<menu::Action>,
}
#[cfg(not(target_os = "macos"))]
#[derive(Default)]
struct Menus {}

/// Preferences in `prefs.json` beside the platform's other app settings. Settings that can't be
/// read or saved are said in the window, not only logged: a setting that looks saved but isn't
/// would be lost silently when RustGIS closes.
mod prefs {
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use rustgis_ui_egui::Services;
    use serde_json::{Map, Value};

    pub fn dir() -> Option<PathBuf> {
        rustgis_engine::data::dirs::config_dir()
    }

    /// A problem with the preferences file, waiting for the window to say it.
    #[derive(Debug, PartialEq)]
    pub enum Notice {
        /// The file couldn't be read: the defaults are in use.
        Unreadable(String),
        /// A malformed file was moved here, and new settings started in its place.
        SetAside(PathBuf),
        /// A setting couldn't be saved.
        NotSaved(String),
        /// Settings another copy saved can't be read yet, and why: the window's stay meanwhile.
        NotReadYet(String),
        /// The whole-read cap is queued for the next preference retry.
        ReadBudgetPending,
        /// Settings were saved without the lock other copies of RustGIS share, and why.
        Unlocked(String),
        /// Changes of this many settings, left to save, were dropped in one retry: another copy
        /// saved them since (the engine logs which).
        Overtaken(usize),
    }

    static PREFS_UNAVAILABLE: AtomicBool = AtomicBool::new(false);
    static NOTICES: Mutex<Vec<Notice>> = Mutex::new(Vec::new());
    /// Repeated equivalent failures stay quiet; changed recovery details must reach the window.
    static LAST_FAILURE: Mutex<Option<String>> = Mutex::new(None);

    /// The waiting notices; a panic while one was added doesn't lose the others.
    fn notices() -> std::sync::MutexGuard<'static, Vec<Notice>> {
        NOTICES.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The saved preferences, or none when the file can't be read: said once a run.
    fn read() -> Map<String, Value> {
        static WARNED: AtomicBool = AtomicBool::new(false);
        rustgis_engine::prefs::read().unwrap_or_else(|error| {
            PREFS_UNAVAILABLE.store(true, Ordering::Relaxed);
            if !WARNED.swap(true, Ordering::Relaxed) {
                log::warn!("{error}");
                notices().push(Notice::Unreadable(error));
            }
            Map::new()
        })
    }

    /// Keeps what a save came to for the window: a malformed file set aside (which also explains
    /// an earlier read failure still waiting), or a failure whose outcome changed since last time.
    /// A save made without the shared lock is said once a session, whatever the save came to.
    pub fn saved(result: Result<Option<PathBuf>, String>) {
        // Saved without the lock (said once a session): two copies can then write over each
        // other's settings, data sources included. Asked whatever the save came to, as a file
        // replaced without the lock whose sync then failed is an error.
        if let Some(why) = rustgis_engine::prefs::unlocked_once() {
            notices().push(Notice::Unlocked(why));
        }
        match result {
            Ok(set_aside) => {
                *LAST_FAILURE.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                if let Some(path) = set_aside {
                    PREFS_UNAVAILABLE.store(true, Ordering::Relaxed);
                    log::warn!("unreadable preferences set aside as {}", path.display());
                    let mut notices = notices();
                    notices.retain(|n| !matches!(n, Notice::Unreadable(_)));
                    notices.push(Notice::SetAside(path));
                }
            }
            Err(error) => {
                // A failed durability check can follow replacement of a malformed file.
                PREFS_UNAVAILABLE.store(true, Ordering::Relaxed);
                log::warn!("{error}");
                let mut last = LAST_FAILURE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if last.as_deref() != Some(error.as_str()) {
                    *last = Some(error.clone());
                    notices().push(Notice::NotSaved(error));
                }
            }
        }
    }

    /// Writes again the settings left to save while another copy of RustGIS saved its own,
    /// waiting up to `wait` for it (none on the UI thread); what they came to is kept as
    /// [`saved`] keeps it. Whether any is still left.
    pub fn retry_saves(wait: std::time::Duration) -> Option<rustgis_ui_egui::PrefsLeft> {
        use rustgis_engine::prefs::Retried;
        let (results, left) = rustgis_engine::prefs::retry_pending(wait);
        let mut overtaken = 0;
        for result in results {
            match result {
                Retried::Saved(set_aside) => saved(Ok(set_aside)),
                Retried::Failed(error) => saved(Err(error)),
                // Said once for the pass, with a count (the engine logs each key); the window
                // reads them again (`overtaken_prefs`).
                Retried::Overtaken(_) => overtaken += 1,
            }
        }
        if overtaken > 0 {
            notices().push(Notice::Overtaken(overtaken));
        }
        left.map(|why| match why {
            rustgis_engine::prefs::Left::Busy => rustgis_ui_egui::PrefsLeft::Busy,
            rustgis_engine::prefs::Left::Failed => rustgis_ui_egui::PrefsLeft::Failed,
        })
    }

    /// The problems since the last call, oldest first.
    pub fn take_notices() -> Vec<Notice> {
        std::mem::take(&mut *notices())
    }

    /// A save during logic or UI may queue a notice after this frame's drain. Ensure another
    /// frame delivers it even when the user stops interacting with the window.
    pub fn repaint_if_pending(ctx: &egui::Context) {
        if !notices().is_empty() {
            ctx.request_repaint();
        }
    }

    /// A notice's text in the current language.
    pub fn text(notice: &Notice) -> String {
        use rustgis_ui_egui::i18n::fmt;
        match notice {
            Notice::Unreadable(error) => {
                fmt("Your settings couldn't be read ({error}), so RustGIS is using its defaults.", &[("error", error)])
            }
            Notice::SetAside(path) => fmt(
                "Your settings couldn't be read, so RustGIS started new ones. The old settings file was kept as {path}.",
                &[("path", &path.display().to_string())],
            ),
            Notice::NotSaved(error) => fmt("Settings could not be saved reliably ({error}).", &[("error", error)]),
            Notice::NotReadYet(error) => rustgis_ui_egui::settings_not_read_yet(error),
            Notice::ReadBudgetPending => rustgis_ui_egui::read_budget_save_pending(),
            Notice::Overtaken(1) => {
                fmt("1 setting changed here wasn't saved: another copy of RustGIS saved it since, so that copy's value is kept.", &[])
            }
            Notice::Overtaken(count) => fmt(
                "{count} settings changed here weren't saved: another copy of RustGIS saved them since, so that copy's values are kept.",
                &[("count", &count.to_string())],
            ),
            Notice::Unlocked(why) => fmt(
                "Settings are saved without a lock ({why}), so two copies of RustGIS open at once can overwrite each other's saved settings, data sources included.",
                &[("why", why)],
            ),
        }
    }

    /// The desktop's keychain and the preference hooks over `prefs.json`; saves report through
    /// [`saved`].
    pub fn services() -> Services {
        let secrets: std::sync::Arc<dyn rustgis_engine::data::secrets::SecretStore> =
            std::sync::Arc::new(rustgis_keychain::Keychain::default());
        // The ChatGPT sign-in's tokens go to the same keychain (its accounts stay in the file).
        rustgis_assistant::chatgpt::set_secret_store(Some(secrets.clone()));
        Services {
            // A value left to save is newer than the file's: it is what the setting is.
            load_pref: Some(Box::new(|key: &str| {
                rustgis_engine::prefs::pending(key).or_else(|| read().get(key).and_then(Value::as_str).map(str::to_string))
            })),
            // While another copy of RustGIS saves its preferences, a value is kept to save and
            // `retry_prefs` writes it on a later frame (and `on_exit` at the end).
            save_pref: Some(Box::new(|key: &str, value: &str| match rustgis_engine::prefs::write(key, value) {
                Ok(rustgis_engine::prefs::Updated::Saved(set_aside)) => saved(Ok(set_aside)),
                Ok(rustgis_engine::prefs::Updated::Unchanged) => saved(Ok(None)),
                // Never written over, nor tried again this session; said once for the key.
                Ok(rustgis_engine::prefs::Updated::Newer) => {
                    if let Some(notice) = rustgis_engine::prefs::newer_notice_once(key) {
                        saved(Err(notice));
                    }
                }
                Ok(rustgis_engine::prefs::Updated::Busy) if key == rustgis_engine::READ_BUDGET_KEY => {
                    notices().push(Notice::ReadBudgetPending);
                }
                Ok(_) => {}
                Err(error) => saved(Err(error)),
            })),
            retry_prefs: Some(Box::new(retry_saves)),
            overtaken_prefs: Some(Box::new(|| {
                rustgis_engine::prefs::read_overtaken().map(|read| read.map(Into::into)).map_err(|unread| {
                    if unread.changed {
                        log::warn!("settings another copy saved can't be read yet: {}", unread.error);
                        notices().push(Notice::NotReadYet(unread.error));
                    }
                    rustgis_ui_egui::PrefsLeft::Failed
                })
            })),
            read_pref: Some(Box::new(rustgis_engine::prefs::read_one)),
            pref_waits: Some(Box::new(rustgis_engine::prefs::waits_to_be_read_again)),
            update_pref: Some(Box::new(|key: &str, value: &mut dyn FnMut(Option<&str>) -> Option<String>| {
                use rustgis_engine::prefs::Updated;
                use rustgis_ui_egui::PrefUpdate;
                match rustgis_engine::prefs::update(key, value) {
                    Ok(Updated::Saved(set_aside)) => {
                        saved(Ok(set_aside));
                        PrefUpdate::Saved
                    }
                    Ok(Updated::Unchanged) => PrefUpdate::Unchanged,
                    Ok(Updated::Busy) => PrefUpdate::Busy,
                    // Never written over; the window says it (once) and stops trying.
                    Ok(Updated::Newer) => {
                        log::warn!("{}", rustgis_engine::prefs::newer_notice(key));
                        PrefUpdate::Refused
                    }
                    Err(error) => {
                        saved(Err(error));
                        PrefUpdate::Failed
                    }
                }
            })),
            update_pref_checked: Some(Box::new(|key: &str, value: &mut dyn FnMut(Option<&str>) -> Result<Option<String>, ()>| {
                use rustgis_engine::prefs::Updated;
                use rustgis_ui_egui::PrefUpdate;
                match rustgis_engine::prefs::update_checked(key, |held| value(held).map_err(|()| Updated::Newer)) {
                    Ok(Updated::Saved(set_aside)) => {
                        saved(Ok(set_aside));
                        PrefUpdate::Saved
                    }
                    Ok(Updated::Unchanged) => PrefUpdate::Unchanged,
                    Ok(Updated::Busy) => PrefUpdate::Busy,
                    Ok(Updated::Newer) => {
                        log::warn!(
                            "kept stored preference \"{key}\" because it changed concurrently, is unreadable, or is from a newer RustGIS"
                        );
                        PrefUpdate::Refused
                    }
                    Err(error) => {
                        saved(Err(error));
                        PrefUpdate::Failed
                    }
                }
            })),
            // A value left to save is newer than the file's, as for `load_pref`.
            load_access_pref: Some(Box::new(|key: &str| match rustgis_engine::prefs::pending(key) {
                Some(value) => Some(value),
                None => match read().get(key) {
                    Some(value) => Some(value.as_str().unwrap_or_default().to_owned()),
                    None if PREFS_UNAVAILABLE.load(Ordering::Relaxed) => Some("ask".into()),
                    None => None,
                },
            })),
            secrets: Some(secrets),
            ..Services::default()
        }
    }
}

/// What the start of a run says of the last one: an internal error it met (`crash_log`, which a
/// caught one writes too) and, when it didn't close (`unclean`), the command it was running then,
/// said apart, as the error may have been an earlier command's. Without a crash log, a run that
/// didn't close was stopped from outside (most often by running out of memory) or by a crash
/// RustGIS can't catch, such as a stack overflow.
fn last_run_notice(app: &RustGisApp, crash_log: Option<&std::path::Path>, unclean: bool, last: Option<&running::Breadcrumb>) -> String {
    use rustgis_ui_egui::i18n::{fmt, t};
    let what = last.map(|b| {
        let name = app.session.registry.get(b.command.as_str()).map_or(b.command.as_str(), |spec| t(spec.label));
        let at = crash::utc(b.at);
        match &b.target {
            Some(target) => fmt("{command} on {target}, started {at} UTC", &[("command", name), ("target", target), ("at", &at)]),
            None => fmt("{command}, started {at} UTC", &[("command", name), ("at", &at)]),
        }
    });
    let report = |log: &std::path::Path| {
        fmt(
            "RustGIS ran into an internal error last time. The details are in {path}; please attach them to a bug report.",
            &[("path", &log.display().to_string())],
        )
    };
    let closed = match (unclean, &what, crash_log) {
        (false, _, _) => None,
        (true, Some(what), _) => Some(fmt("RustGIS didn't close normally last time, while running {what}.", &[("what", what)])),
        (true, None, _) => Some(t("RustGIS didn't close normally last time, between commands.").to_string()),
    };
    let cause = (unclean && crash_log.is_none()).then(|| {
        let mut cause = t("With no crash report, it was most likely stopped from outside (the computer running out of memory, a forced quit or a power cut) or by a crash RustGIS can't catch, such as a stack overflow.").to_string();
        if what.is_some() {
            cause.push(' ');
            cause.push_str(t("If it happens again with the same data, try a smaller part of it, such as by filtering or clipping it first."));
        }
        cause
    });
    [closed, cause, crash_log.map(report)].into_iter().flatten().collect::<Vec<_>>().join(" ")
}

/// Crash reports. A panic, caught or not, is written to `crash.log` in the settings folder (a
/// release build on Windows has no console to print it to), and the next launch says where it is.
mod crash {
    use std::io::Write;
    use std::path::{Path, PathBuf};

    /// The log never grows past this size.
    const MAX_LOG: u64 = 256 * 1024;

    /// Writes every panic to `<dir>/crash.log`, then reports it as before.
    pub fn install(dir: Option<PathBuf>) {
        let Some(dir) = dir else { return };
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            write(&dir, info);
            previous(info);
        }));
    }

    /// Appends a panic to `<dir>/crash.log`: the version, system, time, thread and the incident's
    /// reference, the panic and its backtrace. The log starts over past its cap.
    fn write(dir: &Path, info: &std::panic::PanicHookInfo<'_>) {
        let path = dir.join("crash.log");
        let used = std::fs::metadata(&path).map_or(0, |m| m.len());
        let thread = std::thread::current();
        let entry = format!(
            "--- RustGIS {} on {} {}, {} UTC, thread {}{}\n{info}\n{}\n\n",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            utc_now(),
            thread.name().unwrap_or("unnamed"),
            rustgis_engine::data::incident::last_id().map(|id| format!(", incident {id}")).unwrap_or_default(),
            std::backtrace::Backtrace::force_capture(),
        );
        // The log starts over when this entry doesn't fit, and one huge entry is cut to the cap.
        let append = used.saturating_add(entry.len() as u64) <= MAX_LOG;
        let mut cut = entry.len().min(usize::try_from(MAX_LOG).unwrap_or(usize::MAX));
        while !entry.is_char_boundary(cut) {
            cut -= 1;
        }
        let file = std::fs::create_dir_all(dir).and_then(|_| {
            let mut options = std::fs::OpenOptions::new();
            options.create(true).write(true).append(append).truncate(!append);
            // Readable by this user only: an error message can quote file paths or data.
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            options.open(&path)
        });
        if let Ok(mut file) = file {
            let _ = file.write_all(entry.get(..cut).unwrap_or_default().as_bytes());
        }
    }

    fn utc_now() -> String {
        utc(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()))
    }

    /// Seconds since 1970 as `YYYY-MM-DD HH:MM:SS` (UTC).
    pub(crate) fn utc(secs: u64) -> String {
        let (days, rest) = (secs / 86_400, secs % 86_400);
        let (year, month, day) = rustgis_engine::data::date::civil_from_days(i64::try_from(days).unwrap_or(0));
        format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}", rest / 3600, rest % 3600 / 60, rest % 60)
    }

    /// The crash log an earlier session left, moved to `crash-last.log` so it is mentioned once.
    pub fn take_previous(dir: Option<PathBuf>) -> Option<PathBuf> {
        let dir = dir?;
        let log = dir.join("crash.log");
        if !log.is_file() {
            return None;
        }
        let seen = dir.join("crash-last.log");
        std::fs::rename(&log, &seen).ok()?;
        Some(seen)
    }
}

/// Whether the last launch ended without a clean exit, told by a marker file this run holds
/// (locked) and empties when it closes. A crash of any kind (a panic, a native abort, a stack
/// overflow, running out of memory), a kill or a power cut leaves it set; a panic that was caught
/// and recovered from doesn't. A second copy running alongside can't lock it, so it doesn't count.
mod running {
    use std::fs::{File, OpenOptions};
    use std::io::{Read, Seek, Write};
    use std::path::Path;

    /// The marker, held while this run lasts.
    pub struct Marker {
        file: File,
        /// This run has it to itself: no other copy can take it while this one runs.
        locked: bool,
        /// The command noted has ended, but is kept until the work it started in the background
        /// has too ([`Marker::settle`]).
        ended: bool,
    }

    /// Why a run has no marker: shown as it starts without autosave.
    #[derive(Debug)]
    pub struct NoMarker {
        pub why: String,
        /// Another copy holds it, as opposed to a settings folder that can't be written.
        pub other_copy: bool,
    }

    /// The command the last run was running when it ended without closing, as its marker held it.
    #[derive(Debug, PartialEq, Eq)]
    pub struct Breadcrumb {
        /// The registered command's id.
        pub command: String,
        /// What it worked on, redacted as a message is ([`rustgis_engine::data::diagnostics::Run`]).
        pub target: Option<String>,
        /// When it started, in seconds since 1970 (UTC).
        pub at: u64,
    }

    /// The marker's text while `run` runs: `running`, then the command, its target and its start,
    /// tab-separated on a second line.
    fn running_text(run: Option<&rustgis_engine::data::diagnostics::Run>, at: u64) -> String {
        match run {
            None => "running".to_string(),
            Some(run) => {
                // One line of fields: tabs and line breaks in a layer's name read as spaces.
                let clean = |s: &str| s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>();
                format!("running\n{}\t{}\t{at}", clean(&run.command), clean(run.target.as_deref().unwrap_or("")))
            }
        }
    }

    /// The command a marker's text says was running ([`running_text`]), if any.
    fn breadcrumb(text: &str) -> Option<Breadcrumb> {
        let line = text.strip_prefix("running\n")?;
        let mut fields = line.trim_end().split('\t');
        let command = fields.next().filter(|c| !c.is_empty())?.to_string();
        let target = fields.next().filter(|t| !t.is_empty()).map(str::to_string);
        let at = fields.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        Some(Breadcrumb { command, target, at })
    }

    /// Takes `<dir>/running` for this run: the marker, or why there is none (another copy holds
    /// it, or the folder can't be written), whether the previous run didn't close cleanly, and the
    /// command it was running then, when its marker says.
    pub fn start(dir: Option<&Path>) -> (Result<Marker, NoMarker>, bool, Option<Breadcrumb>) {
        let none = |why: String| Err(NoMarker { why, other_copy: false });
        let Some(dir) = dir else { return (none("this computer has no settings folder for RustGIS".into()), false, None) };
        // Readable by this user only: it names the command running and what it worked on.
        let file = std::fs::create_dir_all(dir).and_then(|_| {
            let mut options = OpenOptions::new();
            options.read(true).write(true).create(true).truncate(false);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let file = options.open(dir.join("running"))?;
            // `mode` applies only when the file is made: one an earlier version made is set too.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            }
            Ok(file)
        });
        let mut file = match file {
            Ok(f) => f,
            Err(e) => {
                log::warn!("no run marker in {} ({e}): an unclean exit won't be noticed", dir.display());
                return (none(format!("the settings folder {} can't be written ({e})", dir.display())), false, None);
            }
        };
        let locked = match file.try_lock() {
            Ok(()) => true,
            Err(std::fs::TryLockError::WouldBlock) => {
                log::info!("the run marker is held: another copy of RustGIS is running");
                let why = "another copy of RustGIS is running, and only the first keeps a recovery copy".into();
                return (Err(NoMarker { why, other_copy: true }), false, None);
            }
            // The folder can't lock files (some network or FUSE folders): keep the marker unlocked,
            // so unclean exits are still noticed. Without a lock, copies running side by side share
            // it: the second is taken for an unclean exit (it only loses its start-up project), and
            // when it closes first it clears the marker, so a later crash of the first goes
            // unnoticed. Every copy still clears the marker on a clean exit: none holds a lock here,
            // and a marker nobody clears would make every later launch look unclean.
            Err(std::fs::TryLockError::Error(e)) => {
                log::warn!("could not lock the run marker ({e}): a second copy running alongside will look like an unclean exit");
                false
            }
        };
        // A clean exit leaves the marker empty: anything in it (whatever it reads as) means the
        // last run didn't close, and so does a marker that can't be read.
        let mut bytes = Vec::new();
        let unclean = match file.read_to_end(&mut bytes) {
            Ok(_) => !bytes.is_empty(),
            Err(e) => {
                log::warn!("could not read the run marker ({e}): taking the last run as not closed");
                true
            }
        };
        // What it was running when it ended, when it says.
        let crumb = if unclean { breadcrumb(&String::from_utf8_lossy(&bytes)) } else { None };
        // Written over what is there, then cut to its length: a write that fails leaves the old
        // content, so a marker that was set never reads as a clean exit.
        const RUNNING: &[u8] = b"running";
        let marked =
            file.rewind().and_then(|_| file.write_all(RUNNING)).and_then(|_| file.set_len(RUNNING.len() as u64)).and_then(|_| file.flush());
        if let Err(e) = marked {
            log::warn!("could not mark this run: {e}");
        }
        (Ok(Marker { file, locked, ended: false }), unclean, crumb)
    }

    impl Marker {
        /// Whether no other copy can hold the marker while this run lasts: only then is the
        /// recovery folder this run's alone.
        pub fn locked(&self) -> bool {
            self.locked
        }

        /// Writes what is running now (`run`, or nothing between commands), so a run that ends
        /// without closing leaves it for the next launch to say. A few bytes over the old ones; a
        /// write that fails leaves the marker set, as a run without a note.
        pub fn note(&mut self, run: Option<&rustgis_engine::data::diagnostics::Run>, at: u64) {
            // A command's end is kept for [`Marker::settle`]: what it started may still run.
            self.ended = run.is_none();
            if self.ended {
                return;
            }
            self.write(&running_text(run, at));
        }

        /// Between frames: once no work runs in the background (`busy`), a command that has ended
        /// is no longer noted, and the marker says only that this run is open.
        pub fn settle(&mut self, busy: bool) {
            if self.ended && !busy {
                self.ended = false;
                self.write(&running_text(None, 0));
            }
        }

        fn write(&mut self, text: &str) {
            let written =
                self.file.rewind().and_then(|_| self.file.write_all(text.as_bytes())).and_then(|_| self.file.set_len(text.len() as u64));
            if let Err(e) = written {
                log::warn!("could not note the running command in the run marker: {e}");
            }
        }

        /// A clean exit: the next launch starts as usual. Dropping the file releases the lock.
        pub fn close(self) {
            if let Err(e) = self.file.set_len(0) {
                log::warn!("could not clear the run marker: {e}");
            }
        }
    }

    /// The marker as the app and `main` both hold it: whichever sees the clean exit first
    /// clears it (the app's `on_exit`, or `main` when `run_native` returns, which also covers
    /// eframe failing to start before the app exists).
    pub type Shared = std::sync::Arc<std::sync::Mutex<Option<Marker>>>;

    /// Notes what a shared marker's run is running now ([`Marker::note`]).
    pub fn note(marker: &Shared, run: Option<&rustgis_engine::data::diagnostics::Run>) {
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut held = marker.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(m) = held.as_mut() {
            m.note(run, at);
        }
    }

    /// [`Marker::settle`] on a shared marker.
    pub fn settle(marker: &Shared, busy: bool) {
        let mut held = marker.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(m) = held.as_mut() {
            m.settle(busy);
        }
    }

    /// Clears a shared marker once.
    pub fn close(marker: &Shared) {
        let taken = marker.lock().map(|mut m| m.take()).unwrap_or_else(|poisoned| poisoned.into_inner().take());
        if let Some(m) = taken {
            m.close();
        }
    }
}

/// Deliver native paths and counted notices in the app's selected language.
/// A frame keeps its first project so a second clean project cannot silently replace it;
/// other files still use the existing drop flow. This handoff only classifies path suffixes.
#[cfg(any(target_os = "macos", test))]
fn append_documents(app: &mut RustGisApp, inbox: &open_documents::Inbox, raw_input: &mut egui::RawInput) {
    let (unreadable, excess) = inbox.append(raw_input);
    let mut project_seen = false;
    let mut additional_projects = 0usize;
    raw_input.dropped_files.retain(|file| {
        if !file.path().to_str().is_some_and(rustgis_engine::project::opens_as_project) {
            return true;
        }
        if project_seen {
            additional_projects += 1;
            false
        } else {
            project_seen = true;
            true
        }
    });
    rustgis_ui_egui::i18n::set_current(app.chosen_lang());
    for (n, message) in [
        (unreadable, "macOS supplied {n} file references whose paths couldn't be read. Those files weren't opened."),
        (
            excess,
            "{n} files requested by macOS weren't queued because too many requests are waiting. Open them again after the current files finish opening.",
        ),
    ] {
        if n != 0 {
            app.session.notify(rustgis_ui_egui::i18n::fmt(message, &[("n", &n.to_string())]), true);
        }
    }
    if additional_projects != 0 {
        app.session.notify(
            rustgis_ui_egui::i18n::fmt(
                "Additional project files not opened: {n}. Open projects one at a time.",
                &[("n", &additional_projects.to_string())],
            ),
            false,
        );
    }
}

/// A monitor at `at`, `size` large, both in pixels, in points at `pixels_per_point`, as egui gives
/// a window's position.
fn in_points(at: (i32, i32), size: (u32, u32), pixels_per_point: f32) -> egui::Rect {
    let ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 { pixels_per_point } else { 1.0 };
    egui::Rect::from_min_size(egui::pos2(at.0 as f32 / ppp, at.1 as f32 / ppp), egui::vec2(size.0 as f32 / ppp, size.1 as f32 / ppp))
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        // The GPU map backend draws inside egui's wgpu pass; hand over the render state.
        self.0.set_render_state(frame.wgpu_render_state().cloned());
        // A window of its own about to open where it was last: on a monitor still there?
        if self.0.wants_monitors()
            && let Some(window) = frame.winit_window()
        {
            // Each in its own scale, as a window on it gives its position: a mixed-DPI desktop.
            let zoom = ctx.zoom_factor();
            let monitors = window
                .available_monitors()
                .map(|m| {
                    let (at, size) = (m.position(), m.size());
                    in_points((at.x, at.y), (size.width, size.height), zoom * m.scale_factor() as f32)
                })
                .collect();
            self.0.set_monitors(monitors);
        }
        #[cfg(target_os = "macos")]
        {
            let titlebar = macos::titlebar();
            // egui repaints on events only: when the window system answers late, draw again.
            if titlebar != self.0.ui.titlebar {
                ctx.request_repaint();
            }
            self.0.ui.titlebar = titlebar;
        }
        // Preference notices from the last frame.
        for notice in prefs::take_notices() {
            let text = prefs::text(&notice);
            let error = !matches!(notice, prefs::Notice::ReadBudgetPending);
            self.0.session.notify(text, error);
        }
        self.0.logic(ctx);
        // A command that has ended stays noted while what it started runs in the background.
        running::settle(&self.1, self.0.work_under_way());
        #[cfg(target_os = "macos")]
        self.menus(ctx);
        if self.0.quit_requested {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        prefs::repaint_if_pending(ctx);
    }
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.0.ui(ui);
        prefs::repaint_if_pending(ui.ctx());
    }
    #[cfg(not(target_os = "macos"))]
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.0.drop_stale_clicks(raw_input);
    }
    /// macOS: the Edit items arrive as clipboard events and keys (Undo and Redo in a focused text
    /// field), so the app reads them as it reads typed ones; the others wait for `logic`. While
    /// the shortcut editor is recording, the menu takes the keys it shows first: they go to it.
    #[cfg(target_os = "macos")]
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.0.drop_stale_clicks(raw_input);
        append_documents(&mut self.0, &self.3, raw_input);
        let Some(bar) = &self.2.bar else { return };
        let capturing = self.0.capturing_shortcut();
        let press = |events: &mut Vec<egui::Event>, k: egui::KeyboardShortcut| {
            for pressed in [true, false] {
                events.push(egui::Event::Key { key: k.logical_key, physical_key: None, pressed, repeat: false, modifiers: k.modifiers });
            }
        };
        for (action, shown) in bar.take_chosen() {
            if capturing {
                if let Some(k) = shown {
                    press(&mut raw_input.events, k);
                }
                continue;
            }
            match action {
                menu::Action::Cut => raw_input.events.push(egui::Event::Cut),
                menu::Action::Copy => raw_input.events.push(egui::Event::Copy),
                menu::Action::Paste => {
                    if let Some(text) = menu::clipboard_text() {
                        raw_input.events.push(egui::Event::Paste(text));
                    }
                }
                menu::Action::SelectAll => {
                    if let Some(k) = shown {
                        press(&mut raw_input.events, k);
                    }
                }
                // Undo and Redo as when typed: a focused text field or Model Designer's canvas takes
                // the Mac's key, the keymap the key it gives them; with none, the command runs.
                menu::Action::Keys { command, .. } => {
                    let own = ctx.text_edit_focused() || (self.0.mb.shown() && !ctx.egui_wants_keyboard_input());
                    let typed = shown.filter(|k| self.0.shortcut_command(*k).as_deref() == Some(command));
                    match if own { menu::text_key(action) } else { typed } {
                        Some(k) => press(&mut raw_input.events, k),
                        None => self.2.pending.push(action),
                    }
                }
                _ => self.2.pending.push(action),
            }
        }
    }
    /// Every way eframe closes the app comes here, Cmd+Q on macOS included, which may not
    /// return from `run_native`: the run ended cleanly.
    fn on_exit(&mut self) {
        self.0.end_exports();
        self.0.end_autosave();
        // Settings left to save while another copy of RustGIS saved its own: tried once more,
        // waiting a little for it within one deadline (closing isn't the path that must answer at
        // once); what still isn't saved is logged with why and said in the session.
        self.0.save_prefs_at_exit(std::time::Duration::from_millis(1500));
        // Session plugins' programs end with the app, with what they started.
        rustgis_engine::plugins::session::stop_all();
        // The installer starts before the marker goes, so a RustGIS started meanwhile finds this
        // one still running.
        #[cfg(windows)]
        run_installer(&self.0);
        running::close(&self.1);
    }
}

#[cfg(target_os = "macos")]
impl App {
    /// The menu bar: built once the app runs, again for a new language, shortcut or extension
    /// choice; its items
    /// greyed out as their commands are; the commands chosen from it run, unless a dialog (Save
    /// changes?) has the keys, as the keymap's do.
    fn menus(&mut self, ctx: &egui::Context) {
        // The items and shortcuts shown can only change with the language, the keymap or the
        // extensions that are on.
        let seen = (self.0.chosen_lang(), self.0.shortcuts_fingerprint());
        if self.2.seen != Some(seen) {
            self.2.seen = Some(seen);
            let now = menu::signature(&self.0);
            if self.2.bar.as_ref().is_none_or(|b| *b.built_for() != now) && self.2.tried.as_ref() != Some(&now) {
                self.2.tried = Some(now);
                match menu::MenuBar::new(&self.0, self.2.chosen.clone()) {
                    Ok(bar) => self.2.bar = Some(bar),
                    Err(e) => log::warn!("menu bar: {e}"),
                }
            }
        }
        // While the shortcut editor records, the items stay on: their keys go to it (raw_input_hook).
        let blocked = ctx.memory(|m| m.top_modal_layer()).is_some();
        if let Some(bar) = &mut self.2.bar {
            bar.follow(&self.0, blocked);
        }
        if blocked {
            self.2.pending.clear();
            return;
        }
        // One a frame: one that opens a dialog (Save changes?) keeps the next from running.
        if self.2.pending.is_empty() {
            return;
        }
        let action = self.2.pending.remove(0);
        if !self.2.pending.is_empty() {
            ctx.request_repaint();
        }
        if action == menu::Action::CloseWindow {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if let Some((id, params)) = menu::command_of(action) {
            match self.0.run_by_user(id, params) {
                // Running out of undo isn't news, as with the keys.
                Err(_) if matches!(action, menu::Action::Keys { .. }) => {}
                Err(e) => self.0.session.notify(e, true),
                Ok(_) => {}
            }
        }
    }
}

/// Chooses the interface language before anything on this thread speaks: opening the autosave
/// store (and saying why it couldn't) comes before `with_services` reads the rest.
fn choose_startup_language(app: &mut RustGisApp, saved: Option<String>) {
    if let Some(language) = saved {
        app.ui.language = language;
    }
    rustgis_ui_egui::i18n::set_current(app.chosen_lang());
}

/// This run's recovery folder, `recovery` in the app-data folder `data` (see
/// `docs/installation.md`), or why there is none: the app then starts without autosave and says so.
fn recovery_store(data: Option<std::path::PathBuf>) -> Result<Box<dyn rustgis_ui_egui::RecoveryStore>, String> {
    let dir = data.ok_or("this computer has no folder for RustGIS's app data")?.join("recovery");
    let store = rustgis_ui_egui::FolderStore::open_desktop(&dir)?;
    Ok(Box::new(store))
}

/// The files that are setups, and the others.
fn setups_apart(files: Vec<&String>) -> (Vec<&String>, Vec<&String>) {
    files.into_iter().partition(|f| rustgis_ui_egui::is_setup_file(f))
}

/// Opens the setups named on the command line (or double-clicked), before the app starts: the
/// map it starts with is the setup's. The last one stays in use. Returns what didn't open.
fn open_setups(app: &mut RustGisApp, setups: &[&String]) -> Vec<String> {
    // What is said of them is shown as written, before the first frame sets the language.
    rustgis_ui_egui::i18n::set_current(app.chosen_lang());
    let from_here = |f: &&String| rustgis_engine::cmd::given_paths::in_shell(f);
    setups.iter().filter_map(|f| app.run("ui.setup", json!({"open": from_here(f)})).err()).collect()
}

/// Opens the files named on the command line: a project or a project package as the project, any
/// other file as data. Returns what didn't open, one message per file.
fn open_files(app: &mut RustGisApp, files: &[&String]) -> Vec<String> {
    let mut errors = Vec::new();
    // The project first, whatever the order given, so data named with it goes into it, as a drop does.
    let mut files = files.to_vec();
    files.sort_by_key(|f| rustgis_engine::project::open_command(f) != "project.open");
    for f in files {
        // Typed in a shell (or given by the system as a full path): read from its working folder,
        // not from the folder of a project named before it (#3390).
        let path = rustgis_engine::cmd::given_paths::from_working_folder(f);
        // Read on their own threads once the window shows: data named after a project waits for it
        // and goes into it.
        if let Err(e) = app.run(rustgis_engine::project::open_command(f), json!({"path": path})) {
            errors.push(format!("{f}: {e}"));
        }
    }
    errors
}

/// The value of `--name value` or `--name=value`, the first one given.
fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == name {
            return it.next().map(String::as_str);
        }
        if let Some(v) = a.strip_prefix(name).and_then(|r| r.strip_prefix('=')) {
            return Some(v);
        }
    }
    None
}

/// Command-line arguments that name files, excluding options and the value after `--backend`.
fn file_arguments(args: &[String]) -> Vec<&String> {
    args.iter()
        .enumerate()
        .filter(|(i, a)| !(a.starts_with("--") || *i > 0 && args.get(i - 1).is_some_and(|p| p == "--backend")))
        .map(|(_, a)| a)
        .collect()
}

/// Keeps command-line arguments RustGIS can use and gives unreadable file names display text.
/// `--name=value` options that aren't UTF-8 are kept as lossy text so they aren't mistaken for
/// file names. Other unreadable arguments, including ones beginning with `--`, are reported.
/// A value after bare `--backend` keeps its position even when it isn't UTF-8: [`flag`] consumes
/// it, rather than consuming the file after it as the value.
fn command_line(raw: impl IntoIterator<Item = std::ffi::OsString>) -> (Vec<String>, Vec<String>) {
    let mut args = Vec::new();
    let mut unreadable = Vec::new();
    let mut backend_value = false;
    for argument in raw {
        let argument = argument.into_string();
        if backend_value {
            args.push(argument.unwrap_or_else(|argument| argument.to_string_lossy().into_owned()));
            backend_value = false;
        } else {
            match argument {
                Ok(argument) => {
                    backend_value = argument == "--backend";
                    args.push(argument);
                }
                Err(argument) => {
                    let argument = argument.to_string_lossy().into_owned();
                    if argument.starts_with("--") && argument.contains('=') {
                        args.push(argument);
                    } else {
                        unreadable.push(argument);
                    }
                }
            }
        }
    }
    (args, unreadable)
}

/// One translated notice for command-line arguments whose names could not be read.
fn unreadable_arguments_notice(unreadable: &[String]) -> Option<String> {
    match unreadable {
        [] => None,
        [name] => Some(rustgis_ui_egui::i18n::fmt("{name}: its name isn't valid UTF-8, so it wasn't opened.", &[("name", name)])),
        names => Some(rustgis_ui_egui::i18n::fmt(
            "{n} command-line arguments have names that aren't valid UTF-8, so they weren't opened: {names}",
            &[("n", &names.len().to_string()), ("names", &names.join(", "))],
        )),
    }
}

/// The graphics backends the window may open with: `--backend` (a comma-separated list of `dx12`,
/// `vulkan`, `gl` and `metal`), else `WGPU_BACKEND`, else every backend but Vulkan on Windows and
/// everything wgpu offers elsewhere. Windows starts on Direct3D 12 because some Vulkan drivers
/// (Intel's for UHD 630 graphics, #470) crash while wgpu looks for an adapter, which closes the app
/// before it can show or log anything; Direct3D 12 is the native API there. A list naming none of
/// those four counts as not given (wgpu also knows `webgpu` and `noop`, which draw no window).
fn backends(flag: Option<&str>, env: Option<&str>, windows: bool) -> wgpu::Backends {
    let desktop = wgpu::Backends::DX12 | wgpu::Backends::VULKAN | wgpu::Backends::GL | wgpu::Backends::METAL;
    let parse = |list: &str| Some(wgpu::Backends::from_comma_list(list) & desktop).filter(|b| !b.is_empty());
    let chosen = flag.and_then(parse).or_else(|| env.and_then(parse));
    chosen.unwrap_or(if windows { wgpu::Backends::DX12 | wgpu::Backends::GL } else { wgpu::Backends::PRIMARY | wgpu::Backends::GL })
}

/// Help › Check for Updates › Install and Restart: the downloaded, checked installer runs as
/// RustGIS closes, silently, and opens RustGIS again when done (#1290). It waits for this
/// process to end before replacing its files (`packaging/windows/rustgis.nsi`).
///
/// Nothing can be shown here, as RustGIS closes: the next start says whether the update arrived
/// (`UpdateState::last_install_notice`), a failure to run the installer included.
#[cfg(windows)]
fn run_installer(app: &RustGisApp) {
    use std::os::windows::process::CommandExt;
    let Some(i) = app.update.installer_at_exit() else { return };
    // NSIS reads `/D=` last and unquoted, spaces and all: raw, not quoted as an argument.
    match std::process::Command::new(&i.installer).args(&i.args).raw_arg(&i.folder).spawn() {
        Ok(_) => log::info!("running {} to update RustGIS", i.installer.display()),
        Err(e) => log::warn!("could not run the installer {} ({e}): RustGIS stays as it is", i.installer.display()),
    }
}

/// Run the desktop event loop, retaining native document callbacks and the crash marker until exit.
fn main() -> eframe::Result {
    let (args, unreadable_arguments) = command_line(std::env::args_os().skip(1));
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("rustgis {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    // Datum grids: RustGIS's own folder, then those PROJ uses on this computer (#2032 A4).
    rustgis_engine::data::raster::crs::use_grid_folders();
    // What an earlier session left, before this one can write a new log.
    let crashed = crash::take_previous(prefs::dir());
    // Whether it closed cleanly: if not, the Start With project isn't opened (it may be what
    // crashed, and reopening it on every launch would leave no way into Settings).
    let (marker, unclean, last_command) = running::start(prefs::dir().as_deref());
    crash::install(prefs::dir());
    // Every panic an incident with a reference, which the crash log above names and a caught bug's
    // message gives (installed after it, so it runs first).
    rustgis_engine::data::incident::install();
    // Finder can supply documents before eframe creates the app. Keep the native target alive
    // through run_native and attach its wakeup when the app's egui context becomes available.
    #[cfg(target_os = "macos")]
    let (_documents, document_inbox) = macos_documents::Registration::install().map_err(|e| eframe::Error::AppCreation(e.into()))?;
    let backend = flag(&args, "--backend");
    // Options and the value after `--backend` aren't files. A setup isn't one to work on either:
    // with nothing else named, the app starts as usual, with the setup.
    let (setups, files) = setups_apart(file_arguments(&args));
    // Installed plugins, before the first session lists commands and tools.
    let plugin_errors = rustgis_engine::cmd::plugins::load_installed();
    // An unreadable argument was still an attempted file: start blank as for one that fails to open.
    let mut app = if args.iter().any(|a| a == "--sample") || (files.is_empty() && unreadable_arguments.is_empty()) {
        RustGisApp::with_sample()
    } else {
        RustGisApp::new(Session::new(Project::default()))
    };
    // Commands run on the window's own thread: a raster read in place lands as the map draws
    // rather than holding the window for a slow host.
    app.session.in_place_wait = false;
    // Nor may a plugin command hold it past the usual two minutes.
    app.session.on_window_thread = true;
    let mut services = prefs::services();
    // Autosave, in a recovery folder only the copy holding the run marker uses: a second copy
    // running alongside would offer, or overwrite, the first one's unsaved work.
    // Without the marker to itself, a run can't tell whether another copy uses the folder: it
    // doesn't autosave, and says why, in the user's language: the store opens before
    // `with_services` reads the preference, so choose it first.
    let startup_language = services.load_pref.as_ref().and_then(|load| load("language"));
    choose_startup_language(&mut app, startup_language);
    let no_autosave = match &marker {
        Ok(m) if m.locked() => match recovery_store(rustgis_engine::data::dirs::app_data_dir()) {
            Ok(store) => {
                services.recovery = Some(store);
                None
            }
            Err(e) => Some(e),
        },
        Ok(_) => Some("the settings folder can't lock files, so a second copy of RustGIS couldn't be told apart".into()),
        Err(no) => Some(no.why.clone()),
    };
    // The macOS menu's keys, before stored shortcuts load: consumed keys stay out of the keymap;
    // a forwarded key may keep its own command, and the editor refuses other commands on it.
    #[cfg(target_os = "macos")]
    let app = {
        let mut app = app;
        app.ui.reserved_shortcuts = menu::reserved();
        app.ui.forwarded_shortcuts = menu::forwarded();
        app
    };
    let mut app = app.with_services(services);
    // The marker, shared from here: what runs is noted in it, start-up commands (a project or file
    // opened) included, so a run that ends without closing says what it was doing.
    let other_copy = marker.as_ref().is_err_and(|no| no.other_copy);
    // Without a marker an unclean exit isn't noticed, so the report can't say the last run closed.
    let tracked = marker.is_ok();
    let marker: running::Shared = std::sync::Arc::new(std::sync::Mutex::new(marker.ok()));
    let crumbs = marker.clone();
    app.session.on_run = Some(Box::new(move |run| running::note(&crumbs, run)));
    // Add Data and Load All read on a thread of their own, so a large file doesn't hold the window.
    app.reads_off_frame = true;
    // A development build warns of whatever still holds the window past 100 ms, naming it.
    app.watch_interface_thread();
    // Linked local files changed by another program are reported, with Reload Data (#1477).
    app.watch_files = true;
    for e in open_setups(&mut app, &setups) {
        eprintln!("rustgis: {e}");
    }
    // Settings › Start-up; `--sample` still opens the sample.
    let blank = if args.iter().any(|a| a == "--sample") {
        Some(false)
    } else {
        (!files.is_empty() || !unreadable_arguments.is_empty()).then_some(true)
    };
    if let Err(e) = app.start(&rustgis_ui_egui::Start { blank, after_crash: unclean, ..Default::default() }) {
        log::warn!("start-up: {e}");
    }
    if crashed.is_some() || unclean {
        // Notices are shown as written: translate this one now that the language is known.
        rustgis_ui_egui::i18n::set_current(app.chosen_lang());
        let notice = last_run_notice(&app, crashed.as_deref(), unclean, last_command.as_ref());
        // Kept for Report a Problem too: Messages may have let it go by then.
        app.last_run = rustgis_engine::problem_report::LastRun::Left(notice.clone());
        app.session.notify(notice, true);
    } else if tracked {
        app.last_run = rustgis_engine::problem_report::LastRun::Closed;
    }
    if let Some(e) = no_autosave {
        log::warn!("no autosave: {e}");
        rustgis_ui_egui::i18n::set_current(app.chosen_lang());
        let text = rustgis_ui_egui::i18n::fmt("Autosave is off: {error}", &[("error", &e)]);
        app.session.notify(text, true);
    }
    for e in plugin_errors {
        log::warn!("{e}");
        app.session.notify(e, true);
    }
    if !unreadable_arguments.is_empty() {
        rustgis_ui_egui::i18n::set_current(app.chosen_lang());
        if let Some(notice) = unreadable_arguments_notice(&unreadable_arguments) {
            log::warn!("{notice}");
            app.session.notify(notice, true);
        }
    }
    // Help › Check for Updates' Install and Restart, last time: did the update arrive? Not asked
    // by a second copy, started while the first is still open: it would take the note of an
    // update that hasn't run yet. A settings folder that can't lock, or can't be written, can't
    // tell a second copy apart, and is asked anyway: a note the installer may still be at work on
    // is left alone, and asked about again once it can't be, and the notice isn't put off for good.
    if !other_copy
        && let Some((text, error)) = {
            rustgis_ui_egui::i18n::set_current(app.chosen_lang());
            app.update.last_install_notice()
        }
    {
        app.session.notify(text, error);
    }
    for e in open_files(&mut app, &files) {
        eprintln!("rustgis: {e}");
    }
    app.session.mark_saved();
    app.start_recovery_journal();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("RustGIS")
        .with_app_id("org.rustgis.RustGIS")
        .with_inner_size([1480.0, 920.0])
        .with_min_inner_size([900.0, 560.0])
        .with_drag_and_drop(true);
    // macOS: the header is the title bar, with the window buttons floating over its left end.
    // The bundle's rustgis.icns is the Dock icon. A window icon would replace it with the bare
    // logo, and no icon makes eframe fall back to egui's; an empty icon opts out of both (eframe
    // 0.37: its icon setter skips an empty one). Check the Dock again when eframe is updated.
    #[cfg(target_os = "macos")]
    {
        viewport = viewport
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false)
            .with_icon(egui::IconData::default());
    }
    #[cfg(not(target_os = "macos"))]
    if let Some((size, rgba)) = rustgis_engine::render::logo::rgba(256) {
        viewport = viewport.with_icon(egui::IconData { rgba, width: size, height: size });
    }
    let mut wgpu_options = eframe::WgpuConfiguration::default();
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut wgpu_options.wgpu_setup {
        let env = std::env::var("WGPU_BACKEND").ok();
        setup.instance_descriptor.backends = backends(backend, env.as_deref(), cfg!(windows));
    }
    #[cfg_attr(not(target_os = "macos"), expect(unused_mut, reason = "only macOS sets its own menu bar"))]
    let mut options = eframe::NativeOptions { viewport, wgpu_options, ..Default::default() };
    // macOS: the app's own menu bar (menu.rs) in place of winit's minimal one.
    #[cfg(target_os = "macos")]
    {
        options.event_loop_builder = Some(Box::new(|builder| {
            use winit::platform::macos::EventLoopBuilderExtMacOS as _;
            builder.with_default_menu(false);
        }));
    }
    let held = marker.clone();
    let menus = Menus::default();
    let result = eframe::run_native(
        "RustGIS",
        options,
        Box::new(move |cc| {
            app.enable_native_font_downloads(&cc.egui_ctx);
            app.enable_desktop_file_pickers(&cc.egui_ctx);
            // The menu's choices wake the app: egui draws only on events.
            #[cfg(target_os = "macos")]
            menu::listen(menus.chosen.clone(), cc.egui_ctx.clone());
            #[cfg(target_os = "macos")]
            document_inbox.set_context(&cc.egui_ctx);
            Ok(Box::new(App(
                app,
                held,
                menus,
                #[cfg(target_os = "macos")]
                document_inbox,
            )))
        }),
    );
    running::close(&marker);
    result
}

#[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
#[cfg(test)]
mod tests {
    use super::{backends, crash, flag, prefs, running, unreadable_arguments_notice};
    #[cfg(unix)]
    use super::{command_line, file_arguments};
    use eframe::wgpu::Backends;

    #[cfg(unix)]
    #[test]
    fn command_line_keeps_valid_arguments_and_sets_aside_an_invalid_one() {
        use std::os::unix::ffi::OsStringExt as _;

        let raw = [
            std::ffi::OsString::from("--sample"),
            std::ffi::OsString::from_vec(vec![b'a', 0xff, b'.', b'g', b'e', b'o', b'j', b's', b'o', b'n']),
            std::ffi::OsString::from("places.csv"),
        ];
        let (args, unreadable) = command_line(raw);
        assert_eq!(args, ["--sample", "places.csv"]);
        assert_eq!(unreadable, ["a�.geojson"]);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_backend_value_keeps_its_argument_position() {
        use std::os::unix::ffi::OsStringExt as _;

        let invalid = std::ffi::OsString::from_vec(vec![b'n', 0xff]);
        let (args, unreadable) = command_line(["--backend".into(), invalid, "a.geojson".into()]);
        let files = file_arguments(&args);

        assert_eq!(flag(&args, "--backend"), Some("n�"));
        assert_eq!(files.iter().map(|file| file.as_str()).collect::<Vec<_>>(), ["a.geojson"]);
        assert!(unreadable.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_option_is_not_set_aside_as_a_file() {
        use std::os::unix::ffi::OsStringExt as _;

        let invalid = std::ffi::OsString::from_vec(vec![b'-', b'-', b'b', b'a', b'c', b'k', b'e', b'n', b'd', b'=', 0xff]);
        let (args, unreadable) = command_line([invalid, "a.geojson".into()]);
        let files = file_arguments(&args);

        assert_eq!(flag(&args, "--backend"), Some("�"));
        assert_eq!(files.iter().map(|file| file.as_str()).collect::<Vec<_>>(), ["a.geojson"]);
        assert!(unreadable.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_argument_starting_with_dashes_is_reported() {
        use std::os::unix::ffi::OsStringExt as _;

        let invalid = std::ffi::OsString::from_vec(vec![b'-', b'-', 0xff, b'.', b'g', b'e', b'o', b'j', b's', b'o', b'n']);
        let (args, unreadable) = command_line([invalid]);

        assert!(args.is_empty());
        assert_eq!(unreadable, ["--�.geojson"]);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_argument_before_backend_is_still_set_aside() {
        use std::os::unix::ffi::OsStringExt as _;

        let invalid = std::ffi::OsString::from_vec(vec![b'a', 0xff]);
        let (args, unreadable) = command_line([invalid, "--backend".into(), "gl".into()]);

        assert_eq!(args, ["--backend", "gl"]);
        assert_eq!(unreadable, ["a�"]);
    }

    #[test]
    fn unreadable_arguments_notice_text() {
        rustgis_ui_egui::i18n::set_current(rustgis_ui_egui::i18n::Lang::EN);
        assert_eq!(
            unreadable_arguments_notice(&["a�.geojson".into()]),
            Some("a�.geojson: its name isn't valid UTF-8, so it wasn't opened.".into())
        );
        assert_eq!(
            unreadable_arguments_notice(&["a�.geojson".into(), "b�.csv".into()]),
            Some("2 command-line arguments have names that aren't valid UTF-8, so they weren't opened: a�.geojson, b�.csv".into())
        );
        assert_eq!(unreadable_arguments_notice(&[]), None);
    }

    /// The autosave store opens before `with_services` reads the preference: the startup choice
    /// must already be the saved one. The worker's use of the language it is given is covered by
    /// `rustgis_ui_egui::autosave::tests::the_worker_follows_a_language_change`; this test keeps
    /// the order that matters here, which a store opened in a test would not exercise.
    #[test]
    fn the_startup_language_is_the_saved_one() {
        const CHILD: &str = "RUSTGIS_TEST_STARTUP_LANGUAGE";
        if std::env::var_os(CHILD).is_some() {
            let dir = prefs::dir().unwrap();
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(rustgis_engine::prefs::FILE), r#"{"language":"de"}"#).unwrap();
            let services = prefs::services();
            let saved = services.load_pref.as_ref().and_then(|load| load("language"));
            let mut app = super::RustGisApp::with_sample();
            super::choose_startup_language(&mut app, saved);
            assert_eq!(rustgis_ui_egui::i18n::current().code(), "de");
            return;
        }
        let dir = std::env::temp_dir().join(format!("rustgis-startup-language-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = TempDir(dir.clone());
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::the_startup_language_is_the_saved_one"])
            .env("RUSTGIS_CONFIG_DIR", &dir)
            .env("RUSTGIS_APP_DATA_DIR", &dir)
            .env(CHILD, "1")
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&result.stdout);
        assert!(result.status.success() && out.contains("1 passed"), "{out}");
    }

    /// A setting another copy saved meanwhile isn't put back to its default by one failed read of
    /// the preferences: it waits, the failure said once, for the next read that works; one chosen
    /// here meanwhile wins.
    #[test]
    fn a_failed_read_keeps_the_settings_another_copy_saved_waiting() {
        // A child owns the settings directory and the process-wide settings state.
        const CHILD: &str = "RUSTGIS_TEST_OVERTAKEN_READ";
        if std::env::var_os(CHILD).is_some() {
            let path = prefs::dir().unwrap().join(rustgis_engine::prefs::FILE);
            std::fs::write(&path, r#"{"language":"en","start_project":"blank"}"#).unwrap();
            let lock = std::fs::File::create(path.with_extension("json.lock")).unwrap();
            lock.try_lock().unwrap();
            let services = prefs::services();
            services.save_pref.as_ref().unwrap()("language", "de");
            services.save_pref.as_ref().unwrap()("start_project", "sample");
            // The other copy picks French, and removes the start project.
            std::fs::write(&path, r#"{"language":"fr"}"#).unwrap();
            drop(lock);
            assert_eq!(services.retry_prefs.as_ref().unwrap()(std::time::Duration::ZERO), None);
            assert_eq!(prefs::take_notices(), [prefs::Notice::Overtaken(2)]);
            let overtaken = services.overtaken_prefs.as_ref().unwrap();
            // A folder in the file's place can't be read as one.
            std::fs::rename(&path, path.with_extension("away")).unwrap();
            std::fs::create_dir(&path).unwrap();
            assert!(matches!(overtaken(), Err(rustgis_ui_egui::PrefsLeft::Failed)));
            assert!(matches!(overtaken(), Err(rustgis_ui_egui::PrefsLeft::Failed)));
            let said = prefs::take_notices();
            let [prefs::Notice::NotReadYet(why)] = said.as_slice() else { panic!("said once: {said:?}") };
            assert!(prefs::text(&said[0]).ends_with("Trying again."));
            // Only a read is left: nothing of this copy's that closing would lose.
            assert_eq!(services.retry_prefs.as_ref().unwrap()(std::time::Duration::ZERO), None);
            // A start project chosen here meanwhile, left to save while another copy saves: it is
            // the setting, not what that copy stored.
            let lock = std::fs::File::create(path.with_extension("json.lock")).unwrap();
            lock.try_lock().unwrap();
            services.save_pref.as_ref().unwrap()("start_project", "last");
            drop(lock);
            std::fs::remove_dir(&path).unwrap();
            std::fs::rename(path.with_extension("away"), &path).unwrap();
            let read = overtaken().unwrap().unwrap();
            assert_eq!(((read.load)("language").as_deref(), (read.load)("start_project").as_deref()), (Some("fr"), Some("last")));
            assert!(matches!(overtaken(), Ok(None)));
            assert!(prefs::take_notices().is_empty(), "nothing more to say");
            // A save that then fails with the same words is said: the failed read wasn't a save's.
            prefs::saved(Err(why.clone()));
            assert_eq!(prefs::take_notices(), [prefs::Notice::NotSaved(why.clone())]);
            return;
        }
        let dir = std::env::temp_dir().join(format!("rustgis-overtaken-read-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = TempDir(dir.clone());
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::a_failed_read_keeps_the_settings_another_copy_saved_waiting"])
            .env("RUSTGIS_CONFIG_DIR", &dir)
            .env("RUSTGIS_APP_DATA_DIR", &dir)
            .env(CHILD, "1")
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&result.stdout);
        assert!(result.status.success() && out.contains("1 passed"), "{out}");
    }

    /// In the window's frames, a setting chosen while the file couldn't be read, and still left to
    /// save when the window first reads the file again (another copy holds the lock), doesn't go
    /// over a save that copy then makes: that copy's value is kept, said, and read into the window.
    #[test]
    fn a_kept_choice_does_not_go_over_a_save_made_after_the_file_is_read_again() {
        // A child owns the settings directory and the process-wide settings state.
        const CHILD: &str = "RUSTGIS_TEST_KEPT_THEN_SAVED";
        if std::env::var_os(CHILD).is_some() {
            use std::cell::Cell;
            use std::rc::Rc;
            let path = prefs::dir().unwrap().join(rustgis_engine::prefs::FILE);
            std::fs::write(&path, r#"{"last_project":"/en.rgis"}"#).unwrap();
            let mut app = super::RustGisApp::with_sample().with_services(prefs::services());
            let save = |app: &super::RustGisApp, value: &str| app.services.save_pref.as_ref().unwrap()("last_project", value);
            let lock_path = path.with_extension("json.lock");
            let lock = std::fs::File::create(&lock_path).unwrap();
            lock.try_lock().unwrap();
            save(&app, "/de.rgis");
            // The other copy saves its own, and this window's change is dropped.
            std::fs::write(&path, r#"{"last_project":"/fr.rgis"}"#).unwrap();
            drop(lock);
            assert_eq!(app.services.retry_prefs.as_ref().unwrap()(std::time::Duration::ZERO), None);
            assert_eq!(prefs::take_notices(), [prefs::Notice::Overtaken(1)]);
            // The file can't be read; another last project is chosen here.
            std::fs::rename(&path, path.with_extension("away")).unwrap();
            std::fs::create_dir(&path).unwrap();
            app.ui.last_project = Some("/it.rgis".into());
            save(&app, "/it.rgis");
            prefs::take_notices();
            std::fs::remove_dir(&path).unwrap();
            std::fs::rename(path.with_extension("away"), &path).unwrap();
            // Readable again, while the other copy holds the lock.
            let lock = std::fs::File::create(&lock_path).unwrap();
            lock.try_lock().unwrap();
            let real = app.services.overtaken_prefs.take().unwrap();
            let read = Rc::new(Cell::new(false));
            let seen = read.clone();
            app.services.overtaken_prefs = Some(Box::new(move || {
                let got = real();
                seen.set(seen.get() || matches!(got, Ok(Some(_))));
                got
            }));
            let ctx = egui::Context::default();
            let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while !read.get() && std::time::Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: the window's retry delay.
                app.logic(&ctx);
            }
            assert!(read.get(), "read again");
            assert_eq!(app.ui.last_project.as_deref(), Some("/it.rgis"), "the choice made here kept");
            // That copy then saves another, and lets go.
            std::fs::write(&path, r#"{"last_project":"/es.rgis"}"#).unwrap();
            drop(lock);
            let mut said = Vec::new();
            while app.ui.last_project.as_deref() != Some("/es.rgis") && std::time::Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: the window's retry delay.
                app.logic(&ctx);
                said.extend(prefs::take_notices());
            }
            assert_eq!(said, [prefs::Notice::Overtaken(1)]);
            assert_eq!(app.ui.last_project.as_deref(), Some("/es.rgis"), "theirs read into the window");
            assert_eq!(rustgis_engine::prefs::read().unwrap()["last_project"], "/es.rgis", "theirs kept");
            return;
        }
        let dir = std::env::temp_dir().join(format!("rustgis-kept-then-saved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = TempDir(dir.clone());
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::a_kept_choice_does_not_go_over_a_save_made_after_the_file_is_read_again"])
            .env("RUSTGIS_CONFIG_DIR", &dir)
            .env("RUSTGIS_APP_DATA_DIR", &dir)
            .env(CHILD, "1")
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&result.stdout);
        assert!(result.status.success() && out.contains("1 passed"), "{out}");
    }

    /// Saved connections that couldn't be read as the app started are loaded once the file can be
    /// read, and nothing is written over them meanwhile.
    #[test]
    fn connections_unread_at_the_start_are_loaded_later() {
        // A child owns the settings directory and the process-wide settings state.
        const CHILD: &str = "RUSTGIS_TEST_CONNECTIONS_UNREAD";
        if std::env::var_os(CHILD).is_some() {
            let path = prefs::dir().unwrap().join(rustgis_engine::prefs::FILE);
            let stored = r#"{"connections":"{\"version\":1,\"next\":2,\"connections\":[{\"id\":\"c1\",\"kind\":\"wms\",\"name\":\"Mine\",\"address\":\"https://w.example/wms\"}]}"}"#;
            let key = rustgis_engine::connections::PREF;
            let stored = stored.replacen("connections", key, 1);
            // A folder in the file's place can't be read as one.
            std::fs::create_dir(&path).unwrap();
            let mut app = super::RustGisApp::with_sample().with_services(prefs::services());
            let ctx = egui::Context::default();
            app.logic(&ctx);
            assert!(app.session.connections.connections.is_empty());
            std::fs::remove_dir(&path).unwrap();
            std::fs::write(&path, &stored).unwrap();
            let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while app.session.connections.connections.is_empty() && std::time::Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: the window's retry delay.
                app.logic(&ctx);
            }
            assert_eq!(app.session.connections.connections[0].name, "Mine");
            let want: serde_json::Value = serde_json::from_str(&stored).unwrap();
            assert_eq!(rustgis_engine::prefs::read().unwrap()[key], want[key], "as it was stored");
            return;
        }
        let dir = std::env::temp_dir().join(format!("rustgis-connections-unread-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = TempDir(dir.clone());
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::connections_unread_at_the_start_are_loaded_later"])
            .env("RUSTGIS_CONFIG_DIR", &dir)
            .env("RUSTGIS_APP_DATA_DIR", &dir)
            .env(CHILD, "1")
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&result.stdout);
        assert!(result.status.success() && out.contains("1 passed"), "{out}");
    }

    /// A setting chosen again in the window while another copy's value of it can't be read stays:
    /// it is what the window has once the preferences can be read, and what they then hold.
    #[test]
    fn a_setting_chosen_while_another_copys_cant_be_read_stays_and_is_saved() {
        // A child owns the settings directory and the process-wide settings state.
        const CHILD: &str = "RUSTGIS_TEST_CHOSEN_WHILE_UNREAD";
        if std::env::var_os(CHILD).is_some() {
            let path = prefs::dir().unwrap().join(rustgis_engine::prefs::FILE);
            std::fs::write(&path, r#"{"sharp_tiles":"on","ask_file_layers":"on"}"#).unwrap();
            let mut app = super::RustGisApp::with_sample().with_services(prefs::services());
            let lock = std::fs::File::create(path.with_extension("json.lock")).unwrap();
            lock.try_lock().unwrap();
            let save = |app: &super::RustGisApp, key: &str, value: &str| app.services.save_pref.as_ref().unwrap()(key, value);
            save(&app, "sharp_tiles", "x");
            save(&app, "ask_file_layers", "x");
            std::fs::write(&path, r#"{"sharp_tiles":"off","ask_file_layers":"off"}"#).unwrap();
            drop(lock);
            assert_eq!(app.services.retry_prefs.as_ref().unwrap()(std::time::Duration::ZERO), None);
            assert_eq!(prefs::take_notices(), [prefs::Notice::Overtaken(2)]);
            std::fs::rename(&path, path.with_extension("away")).unwrap();
            std::fs::create_dir(&path).unwrap();
            let ctx = egui::Context::default();
            app.logic(&ctx);
            assert!(app.ui.sharp_tiles && app.ui.ask_layers, "left as they are");
            app.run("ui.sharpTiles", serde_json::json!({"on": true})).unwrap();
            std::fs::remove_dir(&path).unwrap();
            std::fs::rename(path.with_extension("away"), &path).unwrap();
            let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while app.ui.ask_layers && std::time::Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: the window's retry delay.
                app.logic(&ctx);
            }
            assert!(app.ui.sharp_tiles && !app.ui.ask_layers, "chosen here, and the other copy's");
            assert_eq!(rustgis_engine::prefs::read().unwrap()["sharp_tiles"], "on");
            return;
        }
        let dir = std::env::temp_dir().join(format!("rustgis-chosen-while-unread-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = TempDir(dir.clone());
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::a_setting_chosen_while_another_copys_cant_be_read_stays_and_is_saved"])
            .env("RUSTGIS_CONFIG_DIR", &dir)
            .env("RUSTGIS_APP_DATA_DIR", &dir)
            .env(CHILD, "1")
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&result.stdout);
        assert!(result.status.success() && out.contains("1 passed"), "{out}");
    }

    #[test]
    fn malformed_preferences_keep_assistant_access_at_ask() {
        use rustgis_assistant::AssistantAccess;
        use rustgis_ui_egui::assistant;

        // A child owns the preferences directory and the process-wide recovery state.
        const CASE: &str = "RUSTGIS_TEST_MALFORMED_ASSISTANT_PREFS";
        if let Ok(case) = std::env::var(CASE) {
            let file = prefs::dir().unwrap().join(rustgis_engine::prefs::FILE);
            let ctx = egui::Context::default();
            let access = || {
                let mut app = super::RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
                app.services = prefs::services();
                assistant::open(&mut app, &ctx);
                assistant::access(&app)
            };
            assert_eq!(access(), AssistantAccess::ProjectFolder, "a missing file gets the desktop default");
            std::fs::write(&file, r#"{"assistant_access":"ask"}"#).unwrap();
            assert_eq!(access(), AssistantAccess::Ask);
            std::fs::write(&file, r#"{"assistant_access":false}"#).unwrap();
            assert_eq!(access(), AssistantAccess::Ask, "an invalid access value cannot widen access");
            let services = prefs::services();
            assert_eq!(services.load_pref.as_ref().unwrap()("assistant_access"), None);
            std::fs::write(&file, r#"{"assistant_access":"ask""#).unwrap();
            if case == "read-first" {
                assert_eq!(access(), AssistantAccess::Ask, "a malformed file cannot widen access");
            }
            // Saved as the window saves it, which says what a save came to through `saved`.
            services.save_pref.as_ref().unwrap()("theme", "light");
            assert!(file.with_extension("json.bad").is_file());
            assert_eq!(access(), AssistantAccess::Ask, "recovery cannot widen access");
            std::fs::write(&file, r#"{"assistant_access":"project"}"#).unwrap();
            assert_eq!(access(), AssistantAccess::ProjectFolder, "a saved choice is still respected");
            return;
        }

        for case in ["read-first", "save-first"] {
            let dir = std::env::temp_dir().join(format!("rustgis-assistant-prefs-{case}-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let _cleanup = TempDir(dir.clone());
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tests::malformed_preferences_keep_assistant_access_at_ask"])
                .env("RUSTGIS_CONFIG_DIR", &dir)
                .env("RUSTGIS_APP_DATA_DIR", &dir)
                .env(CASE, case)
                .output()
                .unwrap();
            let out = String::from_utf8_lossy(&result.stdout);
            // A name that stops matching would run nothing and still exit cleanly.
            assert!(result.status.success() && out.contains("1 passed"), "{case}: {out}");
        }
    }

    /// The UI handoff reports each loss kind once, with counts, and stays quiet for clean input.
    #[test]
    fn native_documents_say_what_was_lost_and_clean_input_is_quiet() {
        let mut app = super::RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.ui.language = "en".into();
        app.session.notices.clear();
        let inbox = super::open_documents::Inbox::default();
        inbox.receive(super::open_documents::Batch { paths: vec!["project.rgis".into()], unreadable: 2, excess: 7 });
        let mut input = egui::RawInput::default();
        super::append_documents(&mut app, &inbox, &mut input);
        assert_eq!(input.dropped_files.len(), 1);
        assert_eq!(app.session.notices.len(), 2);
        assert!(app.session.notices.iter().all(|notice| notice.error));
        assert!(app.session.notices[0].text.starts_with("macOS supplied 2 file references"));
        assert!(app.session.notices[1].text.starts_with("7 files requested by macOS"));

        app.session.notices.clear();
        super::append_documents(&mut app, &inbox, &mut egui::RawInput::default());
        assert!(app.session.notices.is_empty(), "the drained loss counts must not be repeated");
        inbox.receive(super::open_documents::Batch { paths: vec!["clean.csv".into()], ..Default::default() });
        let mut clean = egui::RawInput::default();
        super::append_documents(&mut app, &inbox, &mut clean);
        assert_eq!(clean.dropped_files.len(), 1);
        assert!(app.session.notices.is_empty(), "accepted files must not report a loss");
    }

    /// One native frame must not open and immediately replace a clean project without warning.
    #[test]
    fn native_requests_keep_first_project_and_report_remaining() {
        let dir = std::env::temp_dir().join(format!("rustgis-native-projects-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _cleanup = TempDir(dir.clone());
        let first = dir.join("first.rgis");
        let second = dir.join("second.rgisx");
        let mut source = rustgis_engine::Session::new(rustgis_engine::Project::default());
        source.run("project.saveAs", &serde_json::json!({"path": first.display().to_string()})).unwrap();
        std::fs::copy(&first, &second).unwrap();
        let mut app = super::RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.ui.language = "en".into();
        let inbox = super::open_documents::Inbox::default();
        inbox.receive(super::open_documents::Batch { paths: vec![first.clone(), second.clone()], ..Default::default() });
        let mut input = egui::RawInput::default();
        super::append_documents(&mut app, &inbox, &mut input);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(input, |ui| app.logic(ui.ctx()));
        output.textures_delta.clear();
        assert_eq!(app.session.path.as_deref(), Some(first.as_path()), "the first project must remain visible");
        let notices: Vec<_> = app.session.notices.iter().filter(|n| n.text.starts_with("Additional project files not opened:")).collect();
        assert_eq!(notices.len(), 1);
        assert!(notices[0].text.contains(": 1."));

        // A later, single-project request is a normal replacement and gives no omission notice.
        app.session.notices.clear();
        inbox.receive(super::open_documents::Batch { paths: vec![second.clone()], ..Default::default() });
        let mut input = egui::RawInput::default();
        super::append_documents(&mut app, &inbox, &mut input);
        let mut output = ctx.run_ui(input, |ui| app.logic(ui.ctx()));
        output.textures_delta.clear();
        assert_eq!(app.session.path.as_deref(), Some(second.as_path()));
        assert!(!app.session.notices.iter().any(|n| n.text.starts_with("Additional project files not opened:")));
    }

    #[test]
    fn windows_starts_without_vulkan_unless_asked() {
        // #470: Intel's Vulkan driver crashed the app before its window opened.
        let default = backends(None, None, true);
        assert!(default.contains(Backends::DX12) && !default.contains(Backends::VULKAN));
        assert!(backends(None, None, false).contains(Backends::VULKAN));
        // The flag first, then WGPU_BACKEND; a list with nothing known in it is ignored.
        assert_eq!(backends(Some("vulkan"), Some("gl"), true), Backends::VULKAN);
        assert_eq!(backends(None, Some("gl"), true), Backends::GL);
        assert_eq!(backends(Some("GL, dx12"), None, true), Backends::GL | Backends::DX12);
        assert_eq!(backends(Some("nonsense"), None, true), default);
        assert_eq!(backends(Some("nonsense"), Some("gl"), true), Backends::GL);
        assert_eq!(backends(Some("webgpu,noop"), None, false), backends(None, None, false));
        assert_eq!(backends(Some("noop,dx12"), None, true), Backends::DX12);
        let args: Vec<String> = ["a.rgis", "--backend", "gl"].map(String::from).into();
        assert_eq!(flag(&args, "--backend"), Some("gl"));
        assert_eq!(flag(&["--backend=dx12".to_string()], "--backend"), Some("dx12"));
        assert_eq!(flag(&["--backend".to_string()], "--backend"), None);
    }

    /// Runs a test in a fresh instance of the test executable so sibling tests that spawn child
    /// processes cannot inherit an open file lock across fork/exec while this test drops and
    /// retakes it.
    fn isolate_process_test(name: &str) -> bool {
        const CHILD: &str = "RUSTGIS_ISOLATED_TEST";
        if std::env::var(CHILD).as_deref() == Ok(name) {
            return false;
        }
        let output =
            std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", name]).env(CHILD, name).output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut summaries = stdout.lines().filter(|line| line.starts_with("test result:"));
        let ran_one = summaries.next().is_some_and(|line| line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;"))
            && summaries.next().is_none();
        assert!(
            output.status.success() && ran_one,
            "isolated test {name} failed ({}):\n{stdout}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        true
    }

    #[test]
    fn a_run_that_did_not_close_says_the_command_it_was_running() {
        if isolate_process_test("tests::a_run_that_did_not_close_says_the_command_it_was_running") {
            return;
        }
        let dir = std::env::temp_dir().join(format!("rustgis-running-crumb-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _cleanup = TempDir(dir.clone());
        let (first, _, _) = running::start(Some(&dir));
        let mut first = first.unwrap();
        let run = rustgis_engine::data::diagnostics::Run {
            id: 1,
            command: "gp.run".into(),
            before: 0,
            after: None,
            target: Some("Parcels\tcounty".into()),
            tool: None,
        };
        first.note(Some(&run), 1_700_000_000);
        // It ends without closing, in the middle of the command.
        drop(first);
        let (second, unclean, crumb) = running::start(Some(&dir));
        assert!(unclean);
        assert_eq!(crumb, Some(running::Breadcrumb { command: "gp.run".into(), target: Some("Parcels county".into()), at: 1_700_000_000 }));
        // A command that ended stays noted while what it started runs on; once that is done,
        // there is nothing to say, and a clean close says nothing at all.
        let mut second = second.unwrap();
        second.note(Some(&run), 1_700_000_000);
        second.note(None, 0);
        second.settle(true);
        drop(second);
        let (second, unclean, crumb) = running::start(Some(&dir));
        assert!(unclean && crumb.is_some_and(|c| c.command == "gp.run"), "kept while work runs on");
        let mut second = second.unwrap();
        second.note(Some(&run), 1_700_000_000);
        second.note(None, 0);
        second.settle(false);
        drop(second);
        let (third, unclean, crumb) = running::start(Some(&dir));
        assert!(unclean && crumb.is_none());
        third.unwrap().close();
        let (_, unclean, crumb) = running::start(Some(&dir));
        assert!(!unclean && crumb.is_none());
    }

    #[test]
    fn a_run_that_did_not_close_is_noticed_once() {
        if isolate_process_test("tests::a_run_that_did_not_close_is_noticed_once") {
            return;
        }
        let dir = std::env::temp_dir().join(format!("rustgis-running-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // Removed however the test ends (declared first, so dropped after the markers).
        let _cleanup = TempDir(dir.clone());
        let (first, unclean, _) = running::start(Some(&dir));
        assert!(first.is_ok() && !unclean, "a first run");
        // Held alone: autosave may use the recovery folder.
        assert!(first.as_ref().is_ok_and(running::Marker::locked));
        // Another copy running alongside can't take it, and doesn't count as a crash.
        let (second, unclean, _) = running::start(Some(&dir));
        // It says why, which the app shows as it starts without autosave.
        assert!(second.as_ref().err().is_some_and(|no| no.other_copy && no.why.contains("another copy")) && !unclean);
        // A folder that can't be written isn't another copy.
        assert!(running::start(None).0.err().is_some_and(|no| !no.other_copy));
        // This run ends without closing (a crash): the next one notices, once it closes cleanly.
        drop(first);
        let (after_crash, unclean, _) = running::start(Some(&dir));
        assert!(unclean);
        after_crash.unwrap().close();
        let (next, unclean, _) = running::start(Some(&dir));
        assert!(!unclean);
        drop(next);
    }

    /// A folder removed when the test ends, passed or failed.
    struct TempDir(std::path::PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_project_package_on_the_command_line_opens_as_the_project() {
        let dir = std::env::temp_dir().join(format!("rustgis-args-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = TempDir(dir.clone());
        let pkg = dir.join("lesson.RGISPKG").display().to_string();
        let mut s = rustgis_engine::Session::new(rustgis_engine::sample::world_project());
        s.run("project.package", &serde_json::json!({"path": pkg})).unwrap();
        let maps = s.project.maps.len();
        let mut app = super::RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let errors = super::open_files(&mut app, &[&pkg]);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(app.session.project.maps.len(), maps);
        assert!(app.session.path.is_none(), "a package opens unsaved, so Save asks where to write a project");
    }

    /// A setup named alone (or double-clicked) starts the app as usual, on the map the setup asks
    /// for; one that can't be used says why, once, and the app starts without it.
    #[test]
    fn a_setup_on_the_command_line_is_what_the_app_starts_with() {
        let dir = std::env::temp_dir().join(format!("rustgis-args-setup-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = TempDir(dir.clone());
        let lesson = dir.join("lesson1.RGISSETUP").display().to_string();
        let setup = serde_json::json!({
            "format": "rustgis-setup", "version": 1, "name": "Lesson 1",
            "map": {"basemap": "blank", "projection": "EPSG:3035", "start": "blank"},
        });
        std::fs::write(&lesson, setup.to_string()).unwrap();
        let bad = dir.join("bad.rgissetup").display().to_string();
        std::fs::write(&bad, "{}").unwrap();
        let data = "sites.csv".to_string();
        assert_eq!(super::setups_apart(vec![&data, &lesson]), (vec![&lesson], vec![&data]));

        let start = |file: &String| {
            let mut app = super::RustGisApp::with_sample().with_services(Default::default());
            let errors = super::open_setups(&mut app, &[file]);
            app.start(&Default::default()).unwrap();
            (app, errors)
        };
        let (app, errors) = start(&lesson);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(app.setup.name(), Some("Lesson 1"));
        assert!(app.session.map().layers.is_empty(), "the setup starts with a blank map");
        assert_eq!(app.session.map().basemap, rustgis_engine::map::Basemap::Blank);
        assert_eq!(app.session.map().projection.code(), "EPSG:3035");

        let (app, errors) = start(&bad);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(app.setup.name(), None);
        assert!(!app.session.map().layers.is_empty(), "the sample, as without a setup");
        assert_eq!(app.session.notices.iter().filter(|n| n.error).count(), 1);

        // Not every shell reads `~` itself (cmd.exe, a quoted path): it is the home folder, as for a project.
        let (_, errors) = start(&"~/no-such-lesson.rgissetup".to_string());
        assert!(errors.len() == 1 && errors[0].contains("no-such-lesson.rgissetup") && !errors[0].contains('~'), "{errors:?}");
    }

    /// Data named before a project on the command line goes into the project, as data named after it does.
    #[test]
    fn data_named_before_a_project_goes_into_it() {
        let dir = std::env::temp_dir().join(format!("rustgis-args-order-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _cleanup = TempDir(dir.clone());
        let project = dir.join("other.rgis").display().to_string();
        rustgis_engine::Session::new(rustgis_engine::Project::new("Other")).project.save(std::path::Path::new(&project)).unwrap();
        let data = dir.join("sites.csv").display().to_string();
        std::fs::write(&data, "name,lon,lat\nA,8.5,47.4\n").unwrap();
        let mut app = super::RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let errors = super::open_files(&mut app, &[&data, &project]);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(app.session.path.as_deref(), Some(std::path::Path::new(&project)));
        assert!(app.session.map().layer_by_name("sites").is_some(), "the data went into the project opened");
    }

    /// A recovery folder that can't be made (a file in its way) or no app-data folder at all gives
    /// a reason, which the app shows as it starts without autosave; a usable one
    /// gives the store.
    #[test]
    fn a_recovery_folder_that_does_not_open_says_why() {
        let dir = std::env::temp_dir().join(format!("rustgis-recovery-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _cleanup = TempDir(dir.clone());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("recovery"), "a file, not a folder").unwrap();
        let blocked = super::recovery_store(Some(dir.clone())).err().unwrap();
        assert!(blocked.contains("recovery"), "{blocked}");
        assert!(super::recovery_store(None).err().unwrap().contains("app data"));
        assert!(super::recovery_store(Some(dir.join("fresh"))).is_ok());
    }

    /// Settings dropped in one retry, as another copy saved them since, are said once with a count.
    #[test]
    fn dropped_settings_are_said_with_a_count() {
        assert!(prefs::text(&prefs::Notice::Overtaken(1)).starts_with("1 setting changed here wasn't saved"));
        assert!(prefs::text(&prefs::Notice::Overtaken(3)).starts_with("3 settings changed here weren't saved"));
    }

    /// A save without the lock says why, and that any setting can be written over.
    #[test]
    fn a_save_without_the_lock_says_why() {
        let text = prefs::text(&prefs::Notice::Unlocked("couldn't open prefs.json.lock".into()));
        assert!(text.contains("couldn't open prefs.json.lock") && text.contains("saved settings, data sources included"), "{text}");
    }

    #[test]
    fn a_busy_read_budget_save_announces_the_pending_retry() {
        // Isolate the config directory and process-wide notices from other tests.
        const CHILD: &str = "RUSTGIS_TEST_BUSY_READ_BUDGET_SAVE";
        if std::env::var_os(CHILD).is_some() {
            let file = prefs::dir().unwrap().join(rustgis_engine::prefs::FILE);
            let old = r#"{"whole_read_budget":"v1:256"}"#;
            std::fs::write(&file, old).unwrap();
            let lock = std::fs::File::create(file.with_extension("json.lock")).unwrap();
            lock.try_lock().unwrap();
            let mut app =
                super::RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default())).with_services(prefs::services());
            app.run("ui.readBudget", serde_json::json!({"mib": 512})).unwrap();
            assert_eq!(prefs::take_notices(), [prefs::Notice::ReadBudgetPending]);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), old);
            drop(lock);

            assert!(prefs::retry_saves(std::time::Duration::ZERO).is_none());
            assert_eq!(rustgis_engine::prefs::read().unwrap()[rustgis_engine::READ_BUDGET_KEY], "v1:512");
            assert!(prefs::take_notices().is_empty(), "a successful retry stays quiet");
            return;
        }

        let dir = std::env::temp_dir().join(format!("rustgis-busy-budget-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _cleanup = TempDir(dir.clone());
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::a_busy_read_budget_save_announces_the_pending_retry"])
            .env("RUSTGIS_CONFIG_DIR", &dir)
            .env(CHILD, "1")
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&result.stdout);
        assert!(result.status.success() && out.contains("1 passed"), "{out}");
    }

    #[test]
    fn an_unchanged_read_budget_save_rearms_the_refusal_notice() {
        const CHILD: &str = "RUSTGIS_TEST_DESKTOP_READ_BUDGET_REFUSAL";
        if std::env::var_os(CHILD).is_some() {
            let file = prefs::dir().unwrap().join(rustgis_engine::prefs::FILE);
            let save = prefs::services().save_pref.unwrap();
            let newer = r#"{"whole_read_budget":"v2:adaptive"}"#;
            let refuse = || {
                std::fs::write(&file, newer).unwrap();
                save(rustgis_engine::READ_BUDGET_KEY, "v1:512");
                assert_eq!(std::fs::read_to_string(&file).unwrap(), newer);
                let said = prefs::take_notices();
                assert!(matches!(&said[..], [prefs::Notice::NotSaved(error)] if error.contains("newer RustGIS")), "{said:?}");
            };
            refuse();
            let already_saved = r#"{"whole_read_budget": "v1:512"}"#;
            std::fs::write(&file, already_saved).unwrap();
            save(rustgis_engine::READ_BUDGET_KEY, "v1:512");
            assert!(prefs::take_notices().is_empty());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), already_saved);
            refuse();
            return;
        }

        let dir = std::env::temp_dir().join(format!("rustgis-budget-refusal-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _cleanup = TempDir(dir.clone());
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::an_unchanged_read_budget_save_rearms_the_refusal_notice"])
            .env("RUSTGIS_CONFIG_DIR", &dir)
            .env(CHILD, "1")
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&result.stdout);
        assert!(result.status.success() && out.contains("1 passed"), "{out}");
    }

    #[test]
    fn settings_that_cannot_be_saved_are_said_once_until_saving_works() {
        use prefs::Notice;
        // Clean saves say nothing.
        prefs::saved(Ok(None));
        assert_eq!(prefs::take_notices(), []);
        // An idle window must get another frame when a save queues a notice late in a frame.
        let ctx = egui::Context::default();
        let frame = || {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| prefs::repaint_if_pending(ui.ctx()));
            output.textures_delta.clear();
        };
        for _ in 0..4 {
            frame();
        }
        assert!(!ctx.has_requested_repaint(), "clean preferences keep the window idle");
        // A full disk: said once, not for every setting that follows.
        prefs::saved(Err("no space left".into()));
        prefs::saved(Err("no space left".into()));
        frame();
        assert!(ctx.has_requested_repaint(), "the pending failure requests its delivery frame");
        assert_eq!(prefs::take_notices(), [Notice::NotSaved("no space left".into())]);
        for _ in 0..4 {
            frame();
        }
        assert!(!ctx.has_requested_repaint(), "draining the notice lets the window settle");
        // Recovery can advance during a failure episode: do not retain obsolete instructions.
        let changed =
            "preferences were replaced, but their durability could not be confirmed; malformed preferences were kept at prefs.json.bad";
        prefs::saved(Err(changed.into()));
        assert_eq!(prefs::take_notices(), [Notice::NotSaved(changed.into())]);
        prefs::saved(Err(changed.into()));
        assert!(prefs::take_notices().is_empty(), "equivalent recovery outcomes stay quiet");
        // Once a save works, the next failure is news again.
        prefs::saved(Ok(None));
        prefs::saved(Err("read-only".into()));
        assert_eq!(prefs::take_notices(), [Notice::NotSaved("read-only".into())]);
        prefs::saved(Ok(None));
        // A malformed file set aside says where it went.
        let bad = std::path::PathBuf::from("prefs.json.bad");
        prefs::saved(Ok(Some(bad.clone())));
        assert_eq!(prefs::take_notices(), [Notice::SetAside(bad.clone())]);
        let text = prefs::text(&Notice::SetAside(bad));
        assert!(text.contains("prefs.json.bad"), "{text}");
        // Both a failed replacement and an unconfirmed final flush give an accurate notice.
        for error in ["read-only", "preferences were replaced, but their durability could not be confirmed"] {
            let text = prefs::text(&Notice::NotSaved(error.into()));
            assert!(text.contains("Settings could not be saved reliably") && text.contains(error), "{text}");
            assert!(!text.contains("changes last only until"), "{text}");
        }
    }

    #[test]
    fn crash_times_are_utc_dates() {
        assert_eq!(crash::utc(0), "1970-01-01 00:00:00");
        assert_eq!(crash::utc(951_782_400), "2000-02-29 00:00:00");
        assert_eq!(crash::utc(1_700_000_000), "2023-11-14 22:13:20");
    }

    #[test]
    fn a_panic_is_logged_and_reported_once() {
        let dir = std::env::temp_dir().join(format!("rustgis-crash-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        crash::install(Some(dir.clone()));
        let _ = std::thread::spawn(|| panic!("boom for the crash log")).join();
        let log = std::fs::read_to_string(dir.join("crash.log")).unwrap();
        assert!(log.contains("boom for the crash log") && log.contains(env!("CARGO_PKG_VERSION")), "{log}");
        // The next launch finds it once.
        let seen = crash::take_previous(Some(dir.clone())).unwrap();
        assert!(seen.ends_with("crash-last.log") && seen.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&seen).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert!(crash::take_previous(Some(dir.clone())).is_none());
        let _ = std::panic::take_hook();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
