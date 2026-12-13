//! The STAC Index menu's own formulas: **Custom formula…** opens a dialog that takes a name and a
//! formula over band names, such as `(nir - red) / (nir + red)`, checks it as it is typed against
//! the item's bands, and adds it as `stac.addIndex` with `formula`. A formula added is remembered
//! (the preference [`PREF`], name → formula) and offered in the Index menu of every item that has
//! its bands; the dialog's Saved list deletes one. The formula's rules are
//! [`stac::bands::formula`]'s. Desktop only, as the Index menu is.

use rustgis_engine::render::rustgis_tiles::stac::{self, Item, bands as sb};
use serde_json::json;

use crate::{RustGisApp, i18n};

/// The preference that keeps the saved formulas: a JSON object, name → formula.
const PREF: &str = "stac_formulas";

/// The longest name taken for a formula, in characters.
const MAX_NAME: usize = 100;

/// The most formulas kept.
const MAX_SAVED: usize = 100;

/// The Custom formula dialog, open on one card.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dialog {
    /// The card's item, by its place in the results.
    pub item: usize,
    /// That item's id: a new search that puts another item there closes the dialog.
    pub id: String,
    pub name: String,
    pub text: String,
    /// The saved entry last loaded from the Saved list, as stored: added unchanged, it is reused, not
    /// written again (so a newer formula another window saved under that name isn't put back).
    pub picked: Option<(String, String)>,
}

/// The saved formulas, name → formula, read from the preference once and kept. A preference that is
/// not an object of text (damaged, or from a newer RustGIS) is an error, and is then never written over.
pub(crate) fn saved(app: &mut RustGisApp) -> Result<Vec<(String, String)>, String> {
    if app.ui.stac.formulas.is_none() {
        app.ui.stac.formulas = Some(read(crate::assistant::pref(app, PREF).as_deref()));
    }
    app.ui.stac.formulas.clone().unwrap_or_else(|| Ok(Vec::new()))
}

/// The saved formulas in a preference's text (none when there is none).
fn read(pref: Option<&str>) -> Result<Vec<(String, String)>, String> {
    // Empty is none, as `assistant::pref` reads it, so both ways of reading the list agree.
    let Some(text) = pref.filter(|t| !t.is_empty()) else { return Ok(Vec::new()) };
    let value: serde_json::Value = serde_json::from_str(text).map_err(|_| unread())?;
    let map = value.as_object().ok_or_else(unread)?;
    map.iter().map(|(name, f)| f.as_str().map(|f| (name.clone(), f.to_string())).ok_or_else(unread)).collect()
}

fn unread() -> String {
    tl!("The saved formulas can't be read (damaged, or from a newer RustGIS), so they are kept as they are").to_string()
}

/// The preference's text for a list of formulas.
fn text_of(formulas: &[(String, String)]) -> String {
    let object: serde_json::Map<String, serde_json::Value> = formulas.iter().map(|(n, f)| (n.clone(), json!(f))).collect();
    serde_json::Value::Object(object).to_string()
}

/// Whether a change is refused for the cap: only one that grows the list past it, so a list already
/// longer (edited by hand, or a newer RustGIS's) can still be brought down.
fn over(before: usize, after: usize) -> bool {
    after > MAX_SAVED && after > before
}

/// Changes the saved formulas and keeps them, in the app and in the preference. Where the app has
/// `Services::update_pref` the change is made on what is stored at that moment, under its lock, so
/// another copy's formulas aren't written over; what is stored but can't be read (damaged, or a
/// newer RustGIS's) is never written over, and is the error. Without it the change is made on the
/// list read once, and saved with `save_pref`.
fn change(app: &mut RustGisApp, apply: &dyn Fn(&mut Vec<(String, String)>)) -> Result<(), String> {
    let too_many = || i18n::fmt("At most {n} formulas are kept", &[("n", &MAX_SAVED.to_string())]);
    let Some(update) = &app.services.update_pref else {
        let mut list = saved(app)?;
        let before = list.len();
        apply(&mut list);
        list.sort();
        if over(before, list.len()) {
            return Err(too_many());
        }
        app.save_pref(PREF, &text_of(&list));
        app.ui.stac.formulas = Some(Ok(list));
        return Ok(());
    };
    let (mut refused, mut kept) = (None::<String>, None::<Vec<(String, String)>>);
    let outcome = update(PREF, &mut |held| {
        let mut list = match read(held) {
            Ok(list) => list,
            Err(e) => {
                refused = Some(e);
                return None;
            }
        };
        let before = list.len();
        apply(&mut list);
        list.sort();
        if over(before, list.len()) {
            refused = Some(too_many());
            return None;
        }
        let text = text_of(&list);
        kept = Some(list);
        Some(text)
    });
    if let Some(e) = refused {
        return Err(e);
    }
    match outcome {
        crate::PrefUpdate::Saved | crate::PrefUpdate::Unchanged => {
            if let Some(list) = kept {
                app.ui.stac.formulas = Some(Ok(list));
            }
            Ok(())
        }
        crate::PrefUpdate::Busy => Err(tl!("The settings are busy: try again in a moment").to_string()),
        crate::PrefUpdate::Failed => Err(tl!("The settings could not be saved").to_string()),
        crate::PrefUpdate::Refused => Err(unread()),
    }
}

/// The saved formulas an item's bands can make, as (name, formula), for its Index menu.
pub(crate) fn offered(saved: &[(String, String)], bands: &[sb::Band]) -> Vec<(String, String)> {
    let takes = |f: &str| sb::hyphenated(f, bands).is_none() && sb::formula(f).is_ok_and(|f| sb::formula_offered(&f, bands));
    saved.iter().filter(|(_, f)| takes(f)).cloned().collect()
}

/// The layer an item's formula makes: "<item id> <name>", or the name alone where both would pass
/// the 200 characters `stac.addIndex` takes. Neither is ever cut.
fn layer_name(id: &str, name: &str) -> String {
    if id.chars().count() + 1 + name.chars().count() > 200 { name.to_string() } else { format!("{id} {name}") }
}

/// Adds an item's index by a formula: `stac.addIndex` reads the files' windows on a thread of its
/// own, with progress and Cancel in the Workflows pane, as a built-in index does.
///
/// Returns whether it started; why not (another is under way) is said by the pane and the status bar.
pub(crate) fn add(app: &mut RustGisApp, item: &Item, name: &str, formula: &str) -> bool {
    let layer = layer_name(&item.id, name);
    let p = json!({"item": stac::item_json(item), "formula": formula, "name": layer, "bbox": "view"});
    crate::analysispane::run_elsewhere(app, crate::stacui::BANDS_SECTION, "stac.addIndex", p);
    app.workflow.error.is_none()
}

/// What stops a formula from being added, or `None`: a name and a formula the item's bands can make.
fn problem(name: &str, text: &str, bands: &[sb::Band]) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return Some(tl!("Give the formula a name").to_string());
    }
    if name.chars().count() > MAX_NAME {
        return Some(i18n::fmt("The name is longer than {n} characters", &[("n", &MAX_NAME.to_string())]));
    }
    if sb::INDICES.iter().any(|i| i.id.eq_ignore_ascii_case(name) || i.name.eq_ignore_ascii_case(name)) {
        return Some(tl!("That name is a built-in index's").to_string());
    }
    if let Some(why) = sb::hyphenated(text, bands) {
        return Some(why);
    }
    let f = match sb::formula(text) {
        Ok(f) => f,
        Err(e) => return Some(e),
    };
    let missing: Vec<&str> =
        f.names.iter().map(String::as_str).filter(|n| sb::find_key(bands, n).or_else(|| sb::find(bands, n)).is_none()).collect();
    (!missing.is_empty()).then(|| i18n::fmt("This item has no band {names}", &[("names", &missing.join(", "))]))
}

/// The names an item's bands go by, for the dialog: common names, else keys, each once.
fn names(bands: &[sb::Band]) -> String {
    let mut seen = std::collections::BTreeSet::new();
    // Common names, then the keys that pick one band by themselves (two assets can share a common name).
    let common = bands.iter().map(|b| b.common.as_str());
    let keys = bands.iter().map(|b| b.asset.as_str()).filter(|k| sb::find_key(bands, k).is_some());
    let names: Vec<&str> = common
        .chain(keys)
        // Only names a formula can write are offered.
        .filter(|n| sb::is_name(n) && seen.insert(n.to_ascii_lowercase()))
        .collect();
    // At most 40 are listed, and the list says how many more there are.
    let listed = names.iter().take(40).copied().collect::<Vec<_>>().join(", ");
    match names.len().saturating_sub(40) {
        0 => listed,
        more => i18n::fmt("{names}, and {n} more", &[("names", &listed), ("n", &more.to_string())]),
    }
}

/// Draws the Custom formula dialog while it is open; Add adds the index and remembers the formula.
pub(crate) fn dialog(app: &mut RustGisApp, ctx: &egui::Context) {
    let Some(mut d) = app.ui.stac.formula.clone() else { return };
    // The item isn't cloned each frame (it carries its footprint), only to be added; its bands are listed afresh.
    let Some(bands) = app.ui.stac.items.get(d.item).filter(|i| i.id == d.id).map(sb::bands) else {
        app.ui.stac.formula = None;
        return;
    };
    let saved = saved(app);
    let (mut open, mut added, mut cancel, mut delete) = (true, false, false, None::<(String, String)>);
    egui::Window::new(tl!("Custom index formula"))
        .id(egui::Id::unique("stac_formula"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.set_max_width(440.0);
            ui.label(tl!("Write a formula over band names, for example (nir - red) / (nir + red). Use + - * / ( ) and numbers."));
            ui.add(egui::Label::new(i18n::fmt("Bands this item offers: {names}", &[("names", &names(&bands))])).wrap());
            match &saved {
                Ok(list) if !list.is_empty() => {
                    ui.horizontal(|ui| {
                        ui.label(tl!("Saved"));
                        egui::ComboBox::from_id_salt("stac_formula_saved").selected_text(tl!("Choose…")).show_ui(ui, |ui| {
                            for (name, f) in list {
                                if ui.selectable_label(d.name == *name, name).on_hover_text(f).clicked() {
                                    (d.name, d.text) = (name.clone(), f.clone());
                                    d.picked = Some((name.clone(), f.clone()));
                                }
                            }
                        });
                        // Only the saved formula the fields show: a typed name alone deletes nothing.
                        // As stored (a hand-edited entry may have spaces around it), or as the fields trim it.
                        let known = list
                            .iter()
                            .find(|(n, f)| *n == d.name && *f == d.text)
                            .or_else(|| list.iter().find(|(n, f)| *n == d.name.trim() && f == d.text.trim()));
                        if ui
                            .add_enabled(known.is_some(), egui::Button::new(tl!("Delete")))
                            .on_hover_text(tl!("Forget this saved formula"))
                            .clicked()
                        {
                            delete = known.cloned();
                        }
                    });
                }
                Ok(_) => {}
                Err(e) => {
                    ui.colored_label(ui.visuals().warn_fg_color, e);
                }
            }
            egui::Grid::new("stac_formula_fields").num_columns(2).show(ui, |ui| {
                ui.label(tl!("Name"));
                ui.add(egui::TextEdit::singleline(&mut d.name).hint_text(tl!("e.g. Green ratio")).desired_width(300.0));
                ui.end_row();
                ui.label(tl!("Formula"));
                ui.add(egui::TextEdit::singleline(&mut d.text).hint_text("(nir - red) / (nir + red)").desired_width(300.0));
                ui.end_row();
            });
            let why = problem(&d.name, &d.text, &bands);
            // Said once something is typed: an empty dialog is not an error yet.
            if let Some(w) = why.as_ref().filter(|_| !d.name.trim().is_empty() || !d.text.trim().is_empty()) {
                ui.colored_label(ui.visuals().error_fg_color, w);
            }
            ui.horizontal(|ui| {
                added = ui
                    .add_enabled(why.is_none(), egui::Button::new(tl!("Add")))
                    .on_hover_text(tl!("Add this index for the part of the map in view, and remember the formula"))
                    .clicked();
                cancel = ui.button(tl!("Cancel")).clicked();
            });
        });
    if let Some(shown) = delete {
        // The entry is no longer saved as picked: a later Add under this name remembers the formula again.
        d.picked = None;
        // Only the formula shown is forgotten: one changed since under that name is kept, and shown.
        let found = std::cell::Cell::new(false);
        let forget = |list: &mut Vec<(String, String)>| {
            found.set(list.contains(&shown));
            list.retain(|e| *e != shown);
        };
        match change(app, &forget) {
            Err(e) => app.session.notify(i18n::fmt("The formula was not forgotten: {why}", &[("why", &e)]), true),
            Ok(()) if !found.get() => {
                app.session.notify(tl!("That saved formula has changed since it was listed, so it is kept").to_string(), true);
            }
            Ok(()) => {}
        }
    }
    if added {
        let (name, text) = (d.name.trim().to_string(), d.text.trim().to_string());
        // A saved formula added as it was loaded is reused: nothing to remember again.
        // Only while the list still holds it: one forgotten since is remembered again.
        let held = |e: &(String, String)| saved.as_ref().is_ok_and(|l| l.contains(e));
        let reused = d.picked.as_ref().is_some_and(|e| e.0 == d.name && e.1 == d.text && held(e));
        // A run that can't start keeps the dialog and what is typed in it.
        let item = app.ui.stac.items.get(d.item).cloned();
        if item.is_some_and(|item| add(app, &item, &name, &text)) {
            match (!reused).then(|| remember(app, &name, &text)) {
                // A notice, not the pane's line: the dialog closes and Workflows opens, and the run goes on either way.
                Some(Err(e)) => {
                    app.session.notify(i18n::fmt("The index was started, but the formula was not remembered: {why}", &[("why", &e)]), true);
                }
                Some(Ok(true)) => app.session.notify(i18n::fmt("Replaced the saved formula {name}", &[("name", &name)]), false),
                Some(Ok(false)) | None => {}
            }
            app.ui.stac.formula = None;
            return;
        }
    }
    app.ui.stac.formula = (open && !cancel).then_some(d);
}

/// Remembers `text` under `name`, replacing any formula saved under it. Returns whether a different
/// formula was replaced: Add says so, as it replaces it unasked.
fn remember(app: &mut RustGisApp, name: &str, text: &str) -> Result<bool, String> {
    let replaced = std::cell::Cell::new(false);
    let put = |list: &mut Vec<(String, String)>| {
        replaced.set(list.iter().any(|(n, t)| n == name && t != text));
        list.retain(|(n, _)| n != name);
        list.push((name.to_string(), text.to_string()));
        list.sort();
    };
    change(app, &put)?;
    Ok(replaced.get())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(assets: &[&str]) -> Item {
        let assets: serde_json::Map<String, serde_json::Value> = assets
            .iter()
            .map(|b| {
                let a = json!({"href": format!("https://scene.invalid/{b}.tif"), "type": "image/tiff; application=geotiff; profile=cloud-optimized",
                    "eo:bands": [{"common_name": b}]});
                (b.to_string(), a)
            })
            .collect();
        let feature = json!({"type": "Feature", "id": "scene", "bbox": [0, 0, 1, 1], "properties": {"datetime": "2024-06-01T00:00:00Z"}, "assets": assets});
        stac::item_from_json(&feature, None).unwrap()
    }

    #[test]
    fn the_saved_formulas_are_read_and_a_preference_that_cant_be_is_said_and_kept() {
        assert_eq!(read(None).unwrap(), []);
        assert_eq!(read(Some("")).unwrap(), [], "empty is none");
        assert_eq!(read(Some(r#"{"Green ratio": "green / red"}"#)).unwrap(), [("Green ratio".to_string(), "green / red".to_string())]);
        // Damaged, or a newer RustGIS's shape: an error, so nothing is written over it.
        for text in ["not json", "[1]", r#"{"a": {"formula": "nir"}}"#] {
            assert!(read(Some(text)).unwrap_err().contains("kept as they are"), "{text}");
        }
    }

    #[test]
    fn a_saved_formula_is_offered_only_for_an_item_with_its_bands() {
        let saved = vec![("Green ratio".to_string(), "green / red".to_string()), ("Edge".to_string(), "rededge / nir".to_string())];
        let b = sb::bands(&item(&["red", "green", "nir"]));
        assert_eq!(offered(&saved, &b), [("Green ratio".to_string(), "green / red".to_string())]);
    }

    #[test]
    fn the_dialog_says_what_stops_a_formula_before_it_is_added() {
        let b = sb::bands(&item(&["red", "green", "nir"]));
        assert!(problem("Mine", "(nir - red) / (nir + red)", &b).is_none());
        assert!(problem(" ", "nir / red", &b).is_some_and(|w| w.contains("name")));
        assert!(problem("NDVI", "nir / red", &b).is_some_and(|w| w.contains("built-in")));
        assert!(problem("ndvi (vegetation)", "nir / red", &b).is_some_and(|w| w.contains("built-in")));
        assert!(problem("Mine", "nir ^ 2", &b).is_some_and(|w| w.contains("'^'")));
        assert!(problem("Mine", "(nir - swir16) / rededge", &b).is_some_and(|w| w.contains("swir16, rededge")));
        assert!(problem(&"n".repeat(101), "nir / red", &b).is_some_and(|w| w.contains("100")));
        // A long id leaves the name alone as the layer's, whole.
        assert_eq!(layer_name("scene", "Mine"), "scene Mine");
        assert_eq!(layer_name(&"i".repeat(199), "A"), "A");
        assert_eq!(layer_name(&"i".repeat(198), "A").chars().count(), 200);
    }

    #[test]
    fn a_remembered_formula_is_kept_in_the_preference_and_reads_back() {
        let mut app = RustGisApp::with_sample();
        let saved_prefs = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
        let keep = saved_prefs.clone();
        app.services.save_pref = Some(Box::new(move |k: &str, v: &str| keep.lock().unwrap().push((k.to_string(), v.to_string()))));
        let list = vec![("Green ratio".to_string(), "green / red".to_string())];
        change(&mut app, &|l| l.push(("Green ratio".to_string(), "green / red".to_string()))).unwrap();
        assert_eq!(saved(&mut app).unwrap(), list);
        let prefs = saved_prefs.lock().unwrap().clone();
        assert_eq!(prefs, [(PREF.to_string(), r#"{"Green ratio":"green / red"}"#.to_string())]);
        assert_eq!(read(Some(&prefs[0].1)).unwrap(), list, "what is kept reads back");
    }

    /// Remembering under a saved name replaces its formula and says so; the same text or a new
    /// name replaces nothing.
    #[test]
    fn remembering_under_a_saved_name_says_it_replaced_the_formula() {
        let mut app = RustGisApp::with_sample();
        app.ui.stac.formulas = Some(Ok(vec![("Mine".to_string(), "nir / red".to_string())]));
        assert_eq!(remember(&mut app, "Mine", "red / nir"), Ok(true));
        assert_eq!(saved(&mut app).unwrap(), [("Mine".to_string(), "red / nir".to_string())]);
        assert_eq!(remember(&mut app, "Mine", "red / nir"), Ok(false));
        assert_eq!(remember(&mut app, "Other", "nir"), Ok(false));
        assert_eq!(saved(&mut app).unwrap().len(), 2);
    }

    /// A list longer than the cap (edited by hand) takes no more, but can be brought down.
    #[test]
    fn a_list_past_the_cap_can_be_shortened_and_not_grown() {
        let mut app = RustGisApp::with_sample();
        app.ui.stac.formulas = Some(Ok((0..MAX_SAVED + 2).map(|i| (format!("f{i:03}"), "nir".to_string())).collect()));
        assert!(change(&mut app, &|l| l.push(("more".to_string(), "red".to_string()))).is_err());
        change(&mut app, &|l| l.retain(|(n, _)| n != "f000")).unwrap();
        assert_eq!(saved(&mut app).unwrap().len(), MAX_SAVED + 1);
    }

    /// Where `update_pref` is there the change is made on what is stored now (another copy's
    /// formulas stay), and what can't be read is refused and left as it is.
    #[test]
    fn a_change_is_made_on_what_is_stored_and_an_unreadable_value_is_never_written_over() {
        use std::sync::{Arc, Mutex};
        let stored = Arc::new(Mutex::new(Some(r#"{"Other copy":"nir / red"}"#.to_string())));
        let held = stored.clone();
        let services = crate::Services {
            update_pref: Some(Box::new(move |_, f| {
                let mut value = held.lock().unwrap();
                match f(value.as_deref()) {
                    Some(next) => {
                        *value = Some(next);
                        crate::PrefUpdate::Saved
                    }
                    None => crate::PrefUpdate::Unchanged,
                }
            })),
            ..Default::default()
        };
        let mut app = RustGisApp::with_sample().with_services(services);
        change(&mut app, &|l| l.push(("Mine".to_string(), "green / red".to_string()))).unwrap();
        let now = read(stored.lock().unwrap().as_deref()).unwrap();
        assert_eq!(now.len(), 2, "{now:?}");
        assert_eq!(saved(&mut app).unwrap(), now);

        *stored.lock().unwrap() = Some(r#"{"a": {"formula": "nir"}}"#.to_string());
        let before = stored.lock().unwrap().clone();
        let err = change(&mut app, &|l| l.push(("Mine".to_string(), "green / red".to_string()))).unwrap_err();
        assert!(err.contains("kept as they are"), "{err}");
        assert_eq!(*stored.lock().unwrap(), before);
    }
}
