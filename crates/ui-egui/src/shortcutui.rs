//! User customization of keyboard shortcuts.
use crate::{
    RustGisApp,
    keymap::{self, Chord, Keymap},
    uicmds::{self, Shortcut},
};
use egui::{Context, Event};
use serde_json::{Value, json};

const PREF: &str = "shortcut_changes";

#[derive(Clone)]
struct Target {
    command: String,
    params: Value,
}

#[derive(Default)]
pub struct Editor {
    pub open: bool,
    pub filter: String,
    capture: Option<Target>,
    pending: Option<(Chord, Target)>,
    notice_clipboard: bool,
    /// A key the menu bar keeps was pressed.
    notice_reserved: bool,
    pub(crate) import: Option<crate::shortcutfile::Preview>,
}

impl Editor {
    /// Hold off global shortcuts while capturing a key or confirming a change.
    pub fn capturing(&self) -> bool {
        self.capture.is_some() || self.pending.is_some() || self.import.is_some()
    }
}

/// Delay between retries when another copy of RustGIS keeps preferences busy during a checked
/// shortcut save.
const RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(250);

/// Persist only valid differences, checking under the preferences lock (or live storage) that no
/// newer or unreadable shortcut preferences were written since startup (#5025).
pub(crate) fn save(app: &mut RustGisApp) {
    let _ = save_checked(app);
}

fn same_stored(held: Option<&str>, base: Option<&str>) -> bool {
    fn norm(s: Option<&str>) -> &str {
        match s.map(str::trim) {
            None | Some("") | Some("[]") => "[]",
            Some(other) => other,
        }
    }
    norm(held) == norm(base)
}

/// Replacement authority for an explicit Reset All (#5025).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ShortcutReset {
    /// Fresh Reset All request: replace whatever is currently stored under the preferences lock
    /// (avoiding stale caches such as mobile `load_pref`).
    Current,
    /// Pending retry after a Reset All hit a busy lock: replace only this captured value.
    Value(Option<String>),
}

/// Persistent status label shown in the shortcut editor when changes cannot be saved normally.
pub(crate) fn status_label(ui: &crate::UiState) -> Option<&'static str> {
    if ui.shortcut_preferences_blocked {
        Some(if ui.shortcut_preferences_unreplaceable {
            tl!("Saved shortcuts are from a newer RustGIS and cannot be replaced by this version. Changes apply only to this session.")
        } else {
            tl!(
                "Saved shortcuts are unreadable or exceed the limit. Changes apply only to this session; Reset All replaces the saved shortcuts."
            )
        })
    } else if ui.shortcut_preferences_overtaken {
        Some(tl!(
            "Another copy of RustGIS changed saved shortcuts. Changes apply only to this session; Reset All replaces the saved shortcuts."
        ))
    } else if ui.shortcut_preferences_full {
        Some(tl!("Too many shortcut changes to save. Changes apply only to this session."))
    } else {
        None
    }
}

fn block_for_newer(app: &mut RustGisApp, unreplaceable: bool) {
    app.ui.shortcut_preferences_blocked = true;
    app.ui.shortcut_preferences_unreplaceable = unreplaceable;
    app.ui.shortcut_preferences_retry = false;
    app.ui.shortcut_preferences_retry_at = None;
    app.ui.shortcut_preferences_reset_target = None;
    let message = if unreplaceable {
        crate::tl!("Saved shortcuts are from a newer RustGIS and cannot be replaced by this version. Changes apply only to this session.")
    } else {
        crate::tl!(
            "Saved shortcuts are unreadable or from a newer RustGIS. Changes apply only to this session; Reset All replaces the saved shortcuts."
        )
    };
    app.session.notify(message, false);
}

fn notify_overtaken(app: &mut RustGisApp) {
    let first = !app.ui.shortcut_preferences_overtaken;
    app.ui.shortcut_preferences_overtaken = true;
    app.ui.shortcut_preferences_retry = false;
    app.ui.shortcut_preferences_retry_at = None;
    app.ui.shortcut_preferences_reset_target = None;
    if first {
        app.session.notify(
            crate::tl!(
                "Another copy of RustGIS changed saved shortcuts. Changes apply only to this session; Reset All replaces the saved shortcuts."
            ),
            false,
        );
    }
}

/// Like [`save`], returning the [`crate::PrefUpdate`] outcome so confirmed imports can roll back
/// and report an error if another window or tab saved unreadable/newer or concurrent shortcuts first.
pub(crate) fn save_checked(app: &mut RustGisApp) -> crate::PrefUpdate {
    if app.ui.shortcut_preferences_blocked || app.ui.shortcut_preferences_overtaken {
        return crate::PrefUpdate::Refused;
    }
    let defaults = Keymap::new(&app.session.registry);
    let Some(changes) = app.ui.keymap.preferences(&defaults) else {
        // Too many changes to store: the saved ones stay as they are, and these apply to this session.
        app.ui.shortcut_preferences_full = true;
        app.ui.shortcut_preferences_retry = false;
        app.ui.shortcut_preferences_retry_at = None;
        return crate::PrefUpdate::Unchanged;
    };
    app.ui.shortcut_preferences_full = false;
    let reset_target = app.ui.shortcut_preferences_reset_target.clone();
    let base = app.ui.shortcut_preferences_base.clone();
    let written = changes.clone();
    if let Some(update) = &app.services.update_pref_checked {
        let mut payload = Some(changes);
        let mut overtaken = false;
        let mut replaced_other_copy = false;
        let mut closure_ran = false;
        let outcome = update(PREF, &mut |held| {
            closure_ran = true;
            // Reset All replacement authority is either fresh under the lock (`Current`) or scoped
            // strictly to the value captured when a busy lock forced a retry (`Value`), rejecting
            // any different present value even if it happens to match `base` (#5025).
            match reset_target.as_ref() {
                Some(ShortcutReset::Current) => {
                    if held.is_some() && !same_stored(held, base.as_deref()) {
                        replaced_other_copy = true;
                    }
                }
                Some(ShortcutReset::Value(expected)) => {
                    if expected.as_deref() != held {
                        if let Some(stored) = held {
                            if !Keymap::preferences_readable(stored) {
                                return Err(());
                            }
                            overtaken = true;
                            return Err(());
                        }
                    } else if held.is_some() && !same_stored(held, base.as_deref()) {
                        replaced_other_copy = true;
                    }
                }
                None => {
                    if let Some(stored) = held
                        && !Keymap::preferences_readable(stored)
                    {
                        return Err(());
                    }
                    // Only treat a present stored value as a concurrent write: `None` covers both an
                    // absent key and a malformed file that `write_raw` is setting aside into `.bad`.
                    if held.is_some() && !same_stored(held, base.as_deref()) {
                        overtaken = true;
                        return Err(());
                    }
                }
            }
            Ok(payload.take())
        });
        match outcome {
            crate::PrefUpdate::Saved | crate::PrefUpdate::Unchanged => {
                app.ui.shortcut_preferences_retry = false;
                app.ui.shortcut_preferences_retry_at = None;
                app.ui.shortcut_preferences_reset_target = None;
                app.ui.shortcut_preferences_base = Some(written);
                if replaced_other_copy {
                    app.session.notify(crate::tl!("Reset All replaced shortcut changes saved by another copy of RustGIS."), false);
                }
            }
            crate::PrefUpdate::Busy => {
                if matches!(app.ui.shortcut_preferences_reset_target, Some(ShortcutReset::Current)) {
                    let target = app.services.load_pref.as_ref().and_then(|load| load(PREF));
                    app.ui.shortcut_preferences_reset_target = Some(ShortcutReset::Value(target));
                }
                app.ui.shortcut_preferences_retry = true;
                app.ui.shortcut_preferences_retry_at = Some(web_time::Instant::now() + RETRY_DELAY);
            }
            crate::PrefUpdate::Refused if overtaken => notify_overtaken(app),
            crate::PrefUpdate::Refused => block_for_newer(app, !closure_ran),
            crate::PrefUpdate::Failed => {
                app.ui.shortcut_preferences_retry = false;
                app.ui.shortcut_preferences_retry_at = None;
                // Consume Reset All authorization on failure too (including post-replacement
                // directory-sync failure) so a later ordinary edit cannot overwrite a newer file.
                app.ui.shortcut_preferences_reset_target = None;
                // If replacement succeeded before directory sync failed, advance `base` to the
                // persisted value so the window's next edit does not mistake its own write for
                // another copy's change.
                if let Some(held) = app.services.load_pref.as_ref().and_then(|load| load(PREF))
                    && same_stored(Some(&held), Some(&written))
                {
                    app.ui.shortcut_preferences_base = Some(written);
                }
            }
        }
        return outcome;
    }
    // Fallback when a host or test wires only `load_pref` + `save_pref`: re-check live storage
    // before writing so unreadable/newer or concurrent preferences saved since startup are kept.
    let Some(save) = &app.services.save_pref else {
        app.ui.shortcut_preferences_reset_target = None;
        return crate::PrefUpdate::Saved;
    };
    let held = app.services.load_pref.as_ref().and_then(|load| load(PREF));
    match reset_target.as_ref() {
        Some(ShortcutReset::Current) => {}
        Some(ShortcutReset::Value(expected)) => {
            if expected.as_deref() != held.as_deref()
                && let Some(stored) = held.as_deref()
            {
                if !Keymap::preferences_readable(stored) {
                    block_for_newer(app, false);
                    return crate::PrefUpdate::Refused;
                }
                notify_overtaken(app);
                return crate::PrefUpdate::Refused;
            }
        }
        None => {
            if let Some(stored) = held.as_deref()
                && !Keymap::preferences_readable(stored)
            {
                block_for_newer(app, false);
                return crate::PrefUpdate::Refused;
            }
            if held.is_some() && !same_stored(held.as_deref(), base.as_deref()) {
                notify_overtaken(app);
                return crate::PrefUpdate::Refused;
            }
        }
    }
    save(PREF, &changes);
    app.ui.shortcut_preferences_reset_target = None;
    app.ui.shortcut_preferences_base = Some(changes);
    crate::PrefUpdate::Saved
}

/// Saves defaults after an explicit Reset All, replacing the unreadable/newer or concurrent saved
/// shortcuts observed under the preferences lock. If the preferences lock is busy, pins the retry
/// to the fresh snapshot on disk so retries replace only what the user asked to reset.
pub(crate) fn save_reset(app: &mut RustGisApp) {
    app.ui.shortcut_preferences_blocked = false;
    app.ui.shortcut_preferences_unreplaceable = false;
    app.ui.shortcut_preferences_overtaken = false;
    app.ui.shortcut_preferences_full = false;
    app.ui.shortcut_preferences_retry = false;
    app.ui.shortcut_preferences_retry_at = None;
    app.ui.shortcut_preferences_reset_target = Some(ShortcutReset::Current);
    let _ = save_checked(app);
}

/// Schedules a repaint after [`RETRY_DELAY`] when a checked shortcut save during `ui` found the
/// preferences lock busy so an idle window wakes to run [`retry_save`] (#5025).
pub(crate) fn wake_after_ui(app: &RustGisApp, ctx: &Context) {
    if app.ui.shortcut_preferences_retry && !app.ui.shortcut_preferences_blocked {
        ctx.request_repaint_after(RETRY_DELAY);
    }
}

/// Retries a checked shortcut save that previously found the preferences lock busy.
pub(crate) fn retry_save(app: &mut RustGisApp) -> Option<std::time::Duration> {
    if !app.ui.shortcut_preferences_retry || app.ui.shortcut_preferences_blocked {
        return None;
    }
    let now = web_time::Instant::now();
    if let Some(at) = app.ui.shortcut_preferences_retry_at
        && now < at
    {
        return Some(at.saturating_duration_since(now));
    }
    match save_checked(app) {
        crate::PrefUpdate::Busy => Some(RETRY_DELAY),
        _ => None,
    }
}

/// Retries any pending busy checked shortcut save until `deadline` as the app closes; returns
/// `true` if the lock stayed busy through the deadline.
pub(crate) fn save_at_exit(app: &mut RustGisApp, deadline: web_time::Instant) -> bool {
    if !app.ui.shortcut_preferences_retry || app.ui.shortcut_preferences_blocked {
        return false;
    }
    loop {
        if save_checked(app) != crate::PrefUpdate::Busy {
            return false;
        }
        let now = web_time::Instant::now();
        if now >= deadline {
            return true;
        }
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::sleep(deadline.saturating_duration_since(now).min(std::time::Duration::from_millis(50)));
        #[cfg(target_arch = "wasm32")]
        return true;
    }
}

/// Load saved overrides, leaving native menu conflicts out while retaining permitted defaults.
/// Explicit removals still apply; only a rejected assignment restores its displaced default.
pub fn load(app: &mut RustGisApp) {
    let loaded = app.services.load_pref.as_ref().and_then(|load| load(PREF));
    app.ui.shortcut_preferences_base = loaded.clone();
    if let Some(changes) = loaded {
        app.ui.shortcut_preferences_blocked = !app.ui.keymap.apply_preferences(&changes);
    }
    // A forwarded menu key reaches its own command; other bindings on menu keys cannot run.
    let skipped: Vec<Chord> = app.ui.keymap.bindings.iter().filter(|b| reserved(app, b.chord, &b.command)).map(|b| b.chord).collect();
    app.ui.keymap.bindings.retain(|b| !skipped.contains(&b.chord));
    if !skipped.is_empty() {
        let defaults = Keymap::new(&app.session.registry);
        for &chord in &skipped {
            if let Some(binding) = defaults.command_for(chord)
                && !reserved(app, chord, &binding.command)
            {
                app.ui.keymap.assign(chord, &binding.command, binding.params.clone());
            }
        }
    }
    report_skipped(app, &skipped);
}

/// A bounded native key list shared by the import preview and the completion notice.
pub(crate) fn skipped_keys(skipped: &[Chord]) -> String {
    let mut keys = skipped.iter().take(5).map(|c| c.text(cfg!(target_os = "macos"))).collect::<Vec<_>>().join(", ");
    if skipped.len() > 5 {
        keys.push_str(", …");
    }
    keys
}

/// One notice for menu conflicts left out of loaded preferences or a confirmed portable import.
/// The total counts every skipped binding; the short key list says when more are left out.
pub(crate) fn report_skipped(app: &mut RustGisApp, skipped: &[Chord]) {
    if !skipped.is_empty() {
        let keys = skipped_keys(skipped);
        let message = if skipped.len() == 1 {
            "{count} shortcut binding was not loaded because its key is kept by the native menu: {keys}"
        } else {
            "{count} shortcut bindings were not loaded because their keys are kept by the native menu: {keys}"
        };
        app.session.notify(crate::i18n::fmt(message, &[("count", &skipped.len().to_string()), ("keys", &keys)]), false);
    }
}

/// Whether the native menu bar prevents this command from using a chord. A menu that forwards
/// the chord to its own command keeps it from every other command, including imported bindings.
pub(crate) fn reserved(app: &RustGisApp, chord: Chord, command: &str) -> bool {
    let same = |k: &egui::KeyboardShortcut| {
        (k.modifiers.command || k.modifiers.mac_cmd) == chord.command
            && k.modifiers.alt == chord.alt
            && k.modifiers.shift == chord.shift
            && k.logical_key == chord.key
    };
    if let Some((_, own)) = app.ui.forwarded_shortcuts.iter().find(|(k, _)| same(k)) {
        return *own != command;
    }
    app.ui.reserved_shortcuts.iter().any(same)
}

fn assign(app: &mut RustGisApp, editor: &mut Editor, chord: Chord, target: Target) {
    if keymap::is_clipboard(chord) {
        editor.notice_clipboard = true;
    } else if reserved(app, chord, &target.command) {
        editor.notice_reserved = true;
    } else if app.ui.keymap.command_for(chord).is_some_and(|b| !b.runs(&target.command, &target.params)) {
        editor.pending = Some((chord, target));
    } else if app.ui.keymap.assign(chord, &target.command, target.params) {
        save(app);
    }
}

fn rows(app: &RustGisApp, web: bool) -> Vec<(String, Value, String)> {
    let mut rows = Vec::new();
    for c in &app.session.registry.commands {
        if !c.needs_input() && !matches!(c.id, "edit.copy" | "edit.cut" | "edit.paste") {
            rows.push((c.id.to_string(), Value::Null, tl!(crate::keymap::run_name(c.id, c.label)).to_string()));
        }
    }
    for command in uicmds::UI_COMMANDS.iter().filter(|command| command.shortcut == Shortcut::Customizable) {
        if let Some(label) = command.label {
            rows.push((command.id.to_string(), Value::Null, tl!(label).to_string()));
        }
    }
    for c in rustgis_engine::plugins::commands() {
        let label = c.plugin.manifest.translate(app.lang().code(), &c.decl.label).to_string();
        rows.push((c.id, Value::Null, label));
    }
    for &(tool, label) in keymap::MAP_TOOLS {
        rows.push(("tool.set".to_string(), json!({"tool": tool}), crate::i18n::fmt("Map Tool: {tool}", &[("tool", tl_raw!(label))])));
    }
    for (command, params, _) in app.ui.keymap.grouped() {
        if !rows.iter().any(|(c, p, _)| c == command && p == params) {
            rows.push((command.to_string(), params.clone(), keymap::label(app, command, params)));
        }
    }
    rows.retain(|(id, _, _)| crate::chrome::command_available(id, web) && !crate::extensionsui::hidden(app, id));
    let mut seen = std::collections::HashSet::new();
    rows.retain(|(command, params, _)| seen.insert((command.clone(), params.to_string())));
    rows.sort_by_cached_key(|a| a.2.to_lowercase());
    rows
}

/// Whether Command Search can open a matching row in the editor.
pub fn can_customize(app: &RustGisApp, id: &str) -> bool {
    if !crate::chrome::command_available(id, cfg!(target_arch = "wasm32"))
        || crate::extensionsui::hidden(app, id)
        || matches!(id, "edit.copy" | "edit.cut" | "edit.paste")
    {
        return false;
    }
    let shortcut = uicmds::ui_command(id).map(|command| command.shortcut);
    if shortcut == Some(Shortcut::NeedsDialog) {
        return false;
    }
    shortcut == Some(Shortcut::Customizable)
        || app.session.registry.commands.iter().any(|c| c.id == id && !c.needs_input())
        || rustgis_engine::plugins::command(id).is_some()
        || app.ui.keymap.bindings.iter().any(|b| b.command == id)
}

/// The chord a key press assigns. On a Mac, Ctrl alone is not one: ⌘ is the command key there
/// and Ctrl is a separate modifier, so Ctrl+T and Ctrl+⌘+T are skipped rather than stored as T
/// and ⌘T. Elsewhere `mac_cmd` is never set and `command` mirrors Ctrl.
fn captured_chord(event: &Event) -> Option<Chord> {
    match event {
        Event::Key { key, pressed: true, repeat: false, modifiers, .. }
            if !(modifiers.ctrl && (!modifiers.command || modifiers.mac_cmd)) =>
        {
            Some(Chord { command: modifiers.command, alt: modifiers.alt, shift: modifiers.shift, key: *key })
        }
        _ => None,
    }
}

/// Draws the editor after the normal map and dialogs.
pub fn show(app: &mut RustGisApp, ctx: &Context) {
    let mut editor = std::mem::take(&mut app.ui.shortcut_editor);
    let was_capturing = editor.capture.is_some();
    if !editor.open {
        app.ui.shortcut_editor = editor;
        return;
    }
    let mut open = true;
    let mut remove = None;
    let mut restore = None;
    let mut reset_all = false;
    let mut assign_escape = false;
    let mut file_command = None;
    let defaults = Keymap::new(&app.session.registry);
    let rows = rows(app, cfg!(target_arch = "wasm32"));
    egui::Window::new(tl!("Keyboard Shortcuts"))
        .id(egui::Id::unique("shortcut_editor"))
        .open(&mut open)
        .default_width(620.0)
        .default_height(500.0)
        // Near the middle, by its corner: folded, its title stays where it is.
        .default_pos(ctx.content_rect().center() - egui::vec2(310.0, 290.0))
        .resizable(true)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                let label = ui.label(tl!("Search commands"));
                ui.add_enabled(!editor.capturing(), egui::TextEdit::singleline(&mut editor.filter)).labelled_by(label.id);
                if ui.button(tl!("Reset All")).clicked() {
                    reset_all = true;
                }
            });
            ui.horizontal(|ui| {
                if ui.add_enabled(!editor.capturing(), egui::Button::new(tl!("Import…"))).clicked() {
                    file_command = Some("ui.shortcuts.import");
                }
                if ui.add_enabled(!editor.capturing(), egui::Button::new(tl!("Export…"))).clicked() {
                    file_command = Some("ui.shortcuts.export");
                }
            });
            if let Some(label) = status_label(&app.ui) {
                ui.label(label);
            }
            if cfg!(target_arch = "wasm32") {
                ui.label(tl!("Your browser may reserve some shortcuts."));
            }
            ui.label(tl!("While typing, shortcuts without Ctrl/⌘ are paused. First-person navigation keeps Escape, Home and Delete."));
            if editor.notice_clipboard {
                ui.label(tl!("Copy, Cut and Paste keys cannot be reassigned."));
            }
            if editor.notice_reserved {
                ui.label(tl!("The menu bar keeps that key: choose another."));
            }
            if editor.capture.is_some() {
                ui.horizontal(|ui| {
                    ui.label(tl!("Press a key combination to assign it. Escape cancels."));
                    assign_escape = ui.button(tl!("Assign Escape")).clicked();
                    if ui.button(tl!("Cancel")).clicked() {
                        editor.capture = None;
                    }
                });
            }
            let filter = editor.filter.to_lowercase();
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                let mut listed = false;
                for (command, params, label) in &rows {
                    if !filter.is_empty() && !label.to_lowercase().contains(&filter) && !command.to_lowercase().contains(&filter) {
                        continue;
                    }
                    listed = true;
                    ui.horizontal_wrapped(|ui| {
                        ui.label(label);
                        for chord in app.ui.keymap.keys_for(command, params).collect::<Vec<_>>() {
                            if ui.small_button(format!("{} ×", chord.shown(ctx))).on_hover_text(tl!("Remove shortcut")).clicked() {
                                remove = Some(chord);
                            }
                        }
                        if ui
                            .small_button(tl!("Add…"))
                            .on_hover_text(tl!("Tab, Enter, Space and arrow key bindings can override keyboard navigation."))
                            .clicked()
                        {
                            editor.notice_clipboard = false;
                            editor.notice_reserved = false;
                            editor.capture = Some(Target { command: command.clone(), params: params.clone() });
                        }
                        for chord in defaults.keys_for(command, params) {
                            if app.ui.keymap.command_for(chord).is_none_or(|b| !b.runs(command, params))
                                && ui.small_button(crate::i18n::fmt("Reset {key}", &[("key", &chord.shown(ctx))])).clicked()
                            {
                                restore = Some((chord, Target { command: command.clone(), params: params.clone() }));
                            }
                        }
                    });
                    ui.separator();
                }
                if !listed {
                    ui.label(egui::RichText::new(tl!("No command matches")).weak());
                }
            });
        });
    if !open {
        editor = Editor::default();
    }
    if reset_all {
        app.ui.keymap = defaults;
        editor.capture = None;
        editor.pending = None;
        editor.notice_clipboard = false;
        editor.notice_reserved = false;
        save_reset(app);
    }
    if let Some(chord) = remove {
        app.ui.keymap.remove(chord);
        save(app);
    }
    if let Some((chord, target)) = restore {
        assign(app, &mut editor, chord, target);
    }
    if assign_escape {
        if let Some(target) = editor.capture.take()
            && let Some(chord) = Chord::parse("Escape")
        {
            assign(app, &mut editor, chord, target);
        }
    } else if was_capturing && editor.capture.is_some() {
        let chord = ctx.input(|i| i.events.iter().find_map(captured_chord));
        if let Some(chord) = chord
            && let Some(target) = editor.capture.take()
        {
            if chord == (Chord { command: false, alt: false, shift: false, key: egui::Key::Escape }) {
                editor.capture = None;
            } else {
                assign(app, &mut editor, chord, target);
            }
        }
    }
    if let Some((chord, target)) = editor.pending.clone() {
        let existing = app.ui.keymap.command_for(chord).map(|b| keymap::label(app, &b.command, &b.params)).unwrap_or_default();
        egui::Modal::new(egui::Id::unique("shortcut_conflict")).show(ctx, |ui| {
            ui.heading(tl!("Shortcut already assigned"));
            ui.label(crate::i18n::fmt("{key} is used by {command}.", &[("key", &chord.shown(ctx)), ("command", &existing)]));
            ui.horizontal(|ui| {
                if ui.button(tl!("Replace")).clicked() {
                    if app.ui.keymap.assign(chord, &target.command, target.params.clone()) {
                        save(app);
                    }
                    editor.pending = None;
                }
                if ui.button(tl!("Cancel")).clicked() {
                    editor.pending = None;
                }
            });
        });
    }
    let mut confirm_import = None;
    let mut cancel_import = false;
    if let Some(preview) = &editor.import {
        egui::Modal::new(egui::Id::unique("shortcut_import")).show(ctx, |ui| {
            ui.heading(tl!("Import Keyboard Shortcuts"));
            ui.label(crate::i18n::fmt(
                "Bindings: {bindings} · Conflicts: {conflicts} · Unknown commands: {unknown}",
                &[
                    ("bindings", &preview.summary.get("bindings").unwrap_or(&Value::Null).to_string()),
                    ("conflicts", &preview.summary.get("conflicts").unwrap_or(&Value::Null).to_string()),
                    ("unknown", &preview.summary.get("unknown_commands").unwrap_or(&Value::Null).to_string()),
                ],
            ));
            if !preview.skipped.is_empty() {
                let message = if preview.skipped.len() == 1 {
                    "Will skip {count} shortcut binding kept by the native menu: {keys}"
                } else {
                    "Will skip {count} shortcut bindings kept by the native menu: {keys}"
                };
                ui.label(crate::i18n::fmt(
                    message,
                    &[("count", &preview.skipped.len().to_string()), ("keys", &skipped_keys(&preview.skipped))],
                ));
            }
            ui.label(tl!("Imported bindings replace conflicting keys. Unknown commands are kept for later use."));
            if app.ui.shortcut_preferences_blocked {
                ui.label(tl!("Reset unreadable saved shortcuts before importing."));
            }
            ui.horizontal(|ui| {
                if ui.add_enabled(!app.ui.shortcut_preferences_blocked, egui::Button::new(tl!("Import"))).clicked() {
                    confirm_import = Some(preview.text.clone());
                }
                if ui.button(tl!("Cancel")).clicked() {
                    cancel_import = true;
                }
            });
        });
    }
    if cancel_import {
        editor.import = None;
    }
    app.ui.shortcut_editor = editor;
    let result = if let Some(text) = confirm_import {
        app.run("ui.shortcuts.import", json!({"text":text, "confirm":true}))
    } else if let Some(id) = file_command {
        app.run(id, Value::Null)
    } else {
        Ok(Value::Null)
    };
    if let Err(error) = result {
        app.session.notify(error, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_engine::{Project, Session};

    #[test]
    fn web_rows_exclude_desktop_commands_even_with_existing_bindings() {
        let mut app = RustGisApp::new(Session::new(Project::default()));
        for id in ["ui.checkUpdate", "ui.mcpRelay", "ui.themeLoad", "ui.themeReload"] {
            app.ui.keymap.assign(Chord::parse("F8").unwrap(), id, Value::Null);
            assert!(!crate::chrome::command_available(id, true));
            assert!(!rows(&app, true).iter().any(|(command, _, _)| command == id));
            assert!(rows(&app, false).iter().any(|(command, _, _)| command == id));
        }
        assert!(crate::chrome::command_available("ui.theme", true));
    }

    #[test]
    fn conflicting_and_clipboard_keys_are_not_changed_without_confirmation() {
        let mut app = RustGisApp::new(Session::new(Project::default()));
        let mut editor = Editor::default();
        let target = Target { command: "select.clear".into(), params: Value::Null };
        let chord = Chord::parse("Mod+T").unwrap();
        let before = app.ui.keymap.command_for(chord).unwrap().command.clone();
        assign(&mut app, &mut editor, chord, target.clone());
        assert!(editor.pending.is_some());
        assert_eq!(app.ui.keymap.command_for(chord).unwrap().command, before);
        editor.pending = None;
        let clipboard = Chord::parse("Mod+C").unwrap();
        assign(&mut app, &mut editor, clipboard, target);
        assert!(editor.notice_clipboard);
        assert!(app.ui.keymap.command_for(clipboard).is_none());
        // A key the menu bar keeps (macOS's ⌘Q) is refused too.
        app.ui.reserved_shortcuts = vec![egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Q)];
        let quit = Chord::parse("Mod+Q").unwrap();
        assign(&mut app, &mut editor, quit, Target { command: "select.clear".into(), params: Value::Null });
        assert!(editor.notice_reserved);
        assert!(app.ui.keymap.command_for(quit).is_none());
        // A stored shortcut on it is left out when the shortcuts load.
        let stored = std::rc::Rc::new(r#"[{"keys": "Mod+Q", "command": "select.clear"}, {"keys": "Mod+J", "command": "select.clear"}]"#);
        app.services.load_pref = Some(Box::new(move |key| (key == PREF).then(|| stored.to_string())));
        load(&mut app);
        assert!(app.ui.keymap.command_for(quit).is_none());
        assert!(app.ui.keymap.command_for(Chord::parse("Mod+J").unwrap()).is_some());
        // Select All's menu item forwards its key: its own command may be restored, not another.
        let all = Chord::parse("Mod+A").unwrap();
        app.ui.forwarded_shortcuts = vec![(egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::A), "select.all")];
        app.ui.keymap.remove(all);
        editor.notice_reserved = false;
        assign(&mut app, &mut editor, all, Target { command: "select.all".into(), params: Value::Null });
        assert!(!editor.notice_reserved);
        assert_eq!(app.ui.keymap.command_for(all).unwrap().command, "select.all");
        assign(&mut app, &mut editor, all, Target { command: "select.clear".into(), params: Value::Null });
        assert!(editor.notice_reserved);
        assert_eq!(app.ui.keymap.command_for(all).unwrap().command, "select.all");
        // ⌃T (Ctrl without ⌘) isn't the bare T.
        assert!(app.shortcut_command(egui::KeyboardShortcut::new(egui::Modifiers::CTRL, egui::Key::T)).is_none());
    }

    #[test]
    fn capture_takes_the_command_key_not_a_bare_ctrl() {
        let press =
            |modifiers: egui::Modifiers| Event::Key { key: egui::Key::T, physical_key: None, pressed: true, repeat: false, modifiers };
        assert_eq!(captured_chord(&press(egui::Modifiers::COMMAND)), Chord::parse("Mod+T"));
        // On a Mac, Ctrl+T is Ctrl alone: it is skipped, not stored as a bare T.
        assert_eq!(captured_chord(&press(egui::Modifiers::CTRL)), None);
    }

    /// #6159: a filter nothing matches says so instead of leaving the list blank.
    #[test]
    fn a_filter_with_no_match_says_so() {
        use egui_kittest::kittest::Queryable;

        let mut app = RustGisApp::new(Session::new(Project::default()));
        app.ui.shortcut_editor.open = true;
        let mut h = egui_kittest::Harness::builder()
            .with_size(egui::vec2(800.0, 700.0))
            .build_ui_state(|ui, app: &mut RustGisApp| show(app, ui.ctx()), app);
        for (filter, says) in [("chatbot", true), ("ui.theme", false), ("", false)] {
            h.state_mut().ui.shortcut_editor.filter = filter.into();
            h.run_steps(3);
            assert_eq!(h.query_by_label("No command matches").is_some(), says, "{filter:?}");
        }
    }

    #[test]
    fn search_customize_requires_an_editor_row() {
        let mut app = RustGisApp::new(Session::new(Project::default()));
        assert!(can_customize(&app, "ui.theme"));
        assert!(!can_customize(&app, "layer.addData"));
        assert!(!can_customize(&app, "edit.copy"));
        assert!(!can_customize(&app, "ui.identify"));
        assert!(app.ui.keymap.assign(Chord::parse("D").unwrap(), "layer.addData", json!({"path": "example.geojson"})));
        assert!(can_customize(&app, "layer.addData"));
    }

    /// Command Search's menu entry and the editor's rows must agree: every row can be customized,
    /// and every command that can be customized has a row. Plugins are the process's, and other
    /// tests load and unload theirs meanwhile, so of the plugins' commands only those of this test's
    /// own plugin are compared.
    #[test]
    fn search_customize_agrees_with_the_editor_rows() {
        use rustgis_engine::plugins;
        let pkg = plugins::Package::from_zip(&plugins::testing::package("ui-shortcut-rows", &["edit"])).unwrap();
        plugins::load(pkg, "test").unwrap();
        let ours = |id: &str| !id.starts_with(plugins::PREFIX) || id.starts_with("plugin:ui-shortcut-rows/");
        let app = RustGisApp::new(Session::new(Project::default()));
        let ids: std::collections::HashSet<String> = rows(&app, false).into_iter().map(|(id, _, _)| id).filter(|id| ours(id)).collect();
        assert!(ids.iter().any(|id| id.starts_with("plugin:ui-shortcut-rows/")), "its plugin's commands have rows");
        for id in &ids {
            assert!(can_customize(&app, id), "{id} has an editor row but Command Search cannot customize it");
        }
        let registry = app.session.registry.commands.iter().map(|c| c.id.to_string());
        let ui = uicmds::search_entries().map(|(id, _, _)| id.to_string());
        let plugin_commands = plugins::commands().into_iter().map(|c| c.id);
        let bound = app.ui.keymap.bindings.iter().map(|b| b.command.clone());
        for id in registry.chain(ui).chain(plugin_commands).chain(bound).filter(|id| ours(id)) {
            assert_eq!(can_customize(&app, &id), ids.contains(&id), "{id}");
        }
        plugins::unload("ui-shortcut-rows");
    }

    #[test]
    fn reset_target_and_status_labels_handle_overtaken_unreplaceable_and_stale_cache() {
        use std::cell::{Cell, RefCell};
        use std::rc::Rc;

        let a = r#"[{"keys":"F8","command":"select.clear"}]"#.to_string();
        let b = r#"[{"keys":"F9","command":"select.clear"}]"#.to_string();

        // 1. Overtaken refusal sets persistent status_label; repeated saves keep label without
        // repeating the notice.
        let mut app = RustGisApp::new(Session::new(Project::default()));
        let stored = Rc::new(RefCell::new(Some(a.clone())));
        let cached_load = Rc::new(RefCell::new(Some(a.clone())));
        let busy = Rc::new(Cell::new(false));
        let refuse_before_closure = Rc::new(Cell::new(false));
        {
            let cached_load = cached_load.clone();
            app.services.load_pref = Some(Box::new(move |key| (key == PREF).then(|| cached_load.borrow().clone()).flatten()));
        }
        {
            let stored = stored.clone();
            let busy = busy.clone();
            let refuse_before_closure = refuse_before_closure.clone();
            app.services.update_pref_checked = Some(Box::new(move |key, f| {
                if key != PREF {
                    return crate::PrefUpdate::Unchanged;
                }
                if refuse_before_closure.get() {
                    return crate::PrefUpdate::Refused;
                }
                if busy.get() {
                    return crate::PrefUpdate::Busy;
                }
                let mut cur = stored.borrow_mut();
                match f(cur.as_deref()) {
                    Ok(Some(next)) => {
                        *cur = Some(next);
                        crate::PrefUpdate::Saved
                    }
                    Ok(None) => crate::PrefUpdate::Unchanged,
                    Err(()) => crate::PrefUpdate::Refused,
                }
            }));
        }
        load(&mut app);
        assert_eq!(status_label(&app.ui), None);

        // Another copy writes B while this window still has base = A.
        *stored.borrow_mut() = Some(b.clone());
        assert_eq!(save_checked(&mut app), crate::PrefUpdate::Refused);
        assert!(app.ui.shortcut_preferences_overtaken);
        let overtaken_label = status_label(&app.ui).expect("persistent overtaken label");
        assert!(overtaken_label.contains("Another copy of RustGIS"), "unexpected label: {overtaken_label}");
        let notices_after_first = app.session.notices.len();
        assert_eq!(save_checked(&mut app), crate::PrefUpdate::Refused);
        assert_eq!(app.session.notices.len(), notices_after_first, "overtaken notice must not repeat");
        assert_eq!(status_label(&app.ui), Some(overtaken_label));

        // 2. Reset All succeeds on the first click even if `load_pref` still returns stale cache A
        // while `update_pref_checked` reads fresh B under the lock (mobile cache case).
        *cached_load.borrow_mut() = Some(a.clone());
        app.ui.keymap = Keymap::new(&app.session.registry);
        save_reset(&mut app);
        assert_eq!(stored.borrow().as_deref(), Some("[]"));
        assert_eq!(status_label(&app.ui), None);

        // 3. Busy Reset All targeting B rejects a retry if another copy restores A (even though
        // A equals this window's base).
        app.ui.shortcut_preferences_base = Some(a.clone());
        *stored.borrow_mut() = Some(b.clone());
        *cached_load.borrow_mut() = Some(b.clone());
        busy.set(true);
        save_reset(&mut app);
        assert!(app.ui.shortcut_preferences_retry);
        assert_eq!(app.ui.shortcut_preferences_reset_target, Some(ShortcutReset::Value(Some(b.clone()))));
        // Another copy restores A before retry runs.
        *stored.borrow_mut() = Some(a.clone());
        busy.set(false);
        assert_eq!(save_checked(&mut app), crate::PrefUpdate::Refused);
        assert_eq!(stored.borrow().as_deref(), Some(a.as_str()), "must not replace restored A when Reset All targeted B");
        assert!(app.ui.shortcut_preferences_overtaken);

        // 4. Unreplaceable stored value (closure never runs) sets persistent unreplaceable label
        // that does not promise Reset All can replace it, for both ordinary saves and Reset All.
        app.ui.shortcut_preferences_blocked = false;
        app.ui.shortcut_preferences_unreplaceable = false;
        app.ui.shortcut_preferences_overtaken = false;
        refuse_before_closure.set(true);
        assert_eq!(save_checked(&mut app), crate::PrefUpdate::Refused);
        assert!(app.ui.shortcut_preferences_blocked);
        assert!(app.ui.shortcut_preferences_unreplaceable);
        let ordinary_label = status_label(&app.ui).expect("ordinary pre-callback unreplaceable label");
        assert!(ordinary_label.contains("cannot be replaced"), "unexpected label: {ordinary_label}");
        assert!(!ordinary_label.contains("Reset All replaces"), "unreplaceable label must not promise Reset All: {ordinary_label}");

        save_reset(&mut app);
        assert!(app.ui.shortcut_preferences_blocked);
        assert!(app.ui.shortcut_preferences_unreplaceable);
        let label = status_label(&app.ui).expect("persistent unreplaceable label");
        assert!(label.contains("cannot be replaced"), "unexpected label: {label}");
        assert!(!label.contains("Reset All replaces"), "unreplaceable label must not promise Reset All: {label}");
    }
}
