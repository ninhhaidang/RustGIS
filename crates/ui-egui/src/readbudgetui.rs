//! Settings › Performance › Whole-Read Memory, stored outside the project.

use rustgis_engine::data::source::read_budget;
use rustgis_engine::{READ_BUDGET_KEY as PREF, READ_BUDGET_VERSION as VERSION};
use serde_json::Value;

use crate::RustGisApp;

/// What a saved value says.
enum Saved {
    /// A cap in MiB, or Automatic.
    Read(Option<u32>),
    /// This version's own value that doesn't parse, such as one edited by hand: Automatic, and a
    /// save replaces it.
    Damaged,
    /// Another version's value: kept as it is.
    Newer,
}

fn parse(saved: &str) -> Saved {
    match saved.strip_prefix(VERSION) {
        None => Saved::Newer,
        Some("auto") => Saved::Read(None),
        Some(text) => match text.parse().ok().filter(|&n| read_budget::valid(n)) {
            Some(n) => Saved::Read(Some(n)),
            None => Saved::Damaged,
        },
    }
}

/// How to treat an absent cap at startup or after another copy changes the preference.
pub(crate) enum OnMissing {
    Keep,
    Reset,
}

pub(crate) fn load(app: &mut RustGisApp, missing: OnMissing) {
    let stored = app.services.load_pref.as_ref().and_then(|load| load(PREF));
    let saved = match stored.as_deref() {
        Some(text) => parse(text),
        None if matches!(missing, OnMissing::Reset) => Saved::Read(None),
        None => return,
    };
    match saved {
        Saved::Read(setting) => {
            let _ = read_budget::set(setting);
        }
        Saved::Damaged => {
            let _ = read_budget::set(None);
            app.session.notify(crate::tl!("The saved whole-read memory cap couldn't be read. Using Automatic."), true);
        }
        // A value this version can't read is left in the store. It starts in Automatic.
        Saved::Newer => {
            let _ = read_budget::set(None);
            app.session.notify(crate::tl!("The saved whole-read memory cap isn't supported by this version. Using Automatic."), true);
        }
    }
}

pub(crate) fn command(app: &mut RustGisApp, p: &Value) -> Result<Value, String> {
    let result = app.session.run("gp.readBudget", p)?;
    if p.get("mib").is_some() && !app.embedded {
        // Save the value returned by this command even if another caller changes the process cap.
        save(app, result["mib"].as_u64());
    }
    Ok(result)
}

/// What the desktop and phone say when the running cap has changed and the save is queued.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_budget_save_pending() -> String {
    crate::tl!("Settings are busy. The whole-read memory cap changed for this run. RustGIS will retry saving it.").to_string()
}

/// What the desktop and phone say when settings another copy saved can't be read yet
/// (`rustgis_engine::prefs::read_overtaken`).
#[cfg(not(target_arch = "wasm32"))]
pub fn settings_not_read_yet(error: &str) -> String {
    crate::i18n::fmt("Settings another copy of RustGIS saved couldn't be read yet ({error}). Trying again.", &[("error", error)])
}

fn save(app: &mut RustGisApp, cap_mib: Option<u64>) {
    let value = format!("{VERSION}{}", cap_mib.map_or_else(|| "auto".into(), |n| n.to_string()));
    let held = app.services.load_pref.as_ref().and_then(|load| load(PREF));
    if held.is_some_and(|text| matches!(parse(&text), Saved::Newer)) {
        newer_notice(app);
    } else if let Some(save) = &app.services.save_pref {
        // On desktop this queues a busy write for the normal frame/exit retry path.
        // The preferences writer checks the version again while holding the file lock.
        save(PREF, &value);
    }
}

fn newer_notice(app: &mut RustGisApp) {
    app.session.notify(
        crate::tl!("The whole-read memory cap changed for this run. The saved value is kept because this version can't read it."),
        true,
    );
}
