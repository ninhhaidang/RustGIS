//! Settings › Performance › Whole-Read Memory, stored outside the project.

use rustgis_engine::data::source::read_budget;
use serde_json::Value;

use crate::{PrefUpdate, RustGisApp};

const PREF: &str = "whole_read_budget";
const VERSION: &str = "v1:";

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

pub(crate) fn load(app: &mut RustGisApp) {
    let Some(saved) = app.services.load_pref.as_ref().and_then(|load| load(PREF)) else { return };
    match parse(&saved) {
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

fn save(app: &mut RustGisApp, cap_mib: Option<u64>) {
    let value = format!("{VERSION}{}", cap_mib.map_or_else(|| "auto".into(), |n| n.to_string()));
    if let Some(update) = &app.services.update_pref {
        let mut unreadable = false;
        let outcome = update(PREF, &mut |held| {
            unreadable = held.is_some_and(|text| matches!(parse(text), Saved::Newer));
            (!unreadable && held != Some(value.as_str())).then(|| value.clone())
        });
        if unreadable || outcome == PrefUpdate::Refused {
            newer_notice(app);
        } else if outcome == PrefUpdate::Busy {
            app.session.notify(crate::tl!("Settings are busy. The whole-read memory cap changed for this run. Try saving it again."), true);
        }
    } else {
        let held = app.services.load_pref.as_ref().and_then(|load| load(PREF));
        if held.is_some_and(|text| matches!(parse(&text), Saved::Newer)) {
            newer_notice(app);
        } else if let Some(save) = &app.services.save_pref {
            save(PREF, &value);
        }
    }
}

fn newer_notice(app: &mut RustGisApp) {
    app.session.notify(
        crate::tl!("The whole-read memory cap changed for this run. The saved value is kept because this version can't read it."),
        true,
    );
}
