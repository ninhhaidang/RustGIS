//! Interaction tests for customizable shortcuts.
use egui_kittest::kittest::Queryable;
use rustgis_engine::{Project, Session};
use rustgis_ui_egui::{RustGisApp, Services};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

fn harness(prefs: Arc<Mutex<HashMap<String, String>>>) -> egui_kittest::Harness<'static, RustGisApp> {
    let reads = prefs.clone();
    let writes = prefs;
    let services = Services {
        load_pref: Some(Box::new(move |key| reads.lock().unwrap().get(key).cloned())),
        save_pref: Some(Box::new(move |key, value| {
            writes.lock().unwrap().insert(key.to_string(), value.to_string());
        })),
        ..Services::default()
    };
    let app = RustGisApp::new(Session::new(Project::default())).with_services(services);
    egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(
        |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    )
}

/// A two-point layer and the macOS menu policy, installed before saved shortcuts load.
fn native_select_all_app(changes: Option<&str>) -> RustGisApp {
    use rustgis_engine::data::{Coord, Dataset, Geometry, GeometryType};
    let mut session = Session::new(Project::default());
    let mut data = Dataset::new("Points", GeometryType::Point, vec![]);
    for x in [0.0, 1.0] {
        data.push(Some(Geometry::Point(Coord::new(x, 0.0))), vec![]);
    }
    let layer = session.map_mut().add_dataset(data);
    session.active_layer = Some(layer);
    let chord = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::A);
    let mut app = RustGisApp::new(session);
    app.ui.reserved_shortcuts = vec![chord];
    app.ui.forwarded_shortcuts = vec![(chord, "select.all")];
    let mut services = Services::default();
    if let Some(changes) = changes {
        let changes = changes.to_owned();
        services.load_pref = Some(Box::new(move |key| (key == "shortcut_changes").then(|| changes.clone())));
    }
    app.with_services(services)
}

/// The macOS shell reserves its menu keys before loading preferences. A forwarded Select All
/// must survive that startup and reach the real shortcut loop, while a text field keeps the key.
#[test]
fn native_select_all_survives_startup_and_respects_text_focus() {
    let app = native_select_all_app(None);
    let layer = app.session.active_layer.unwrap();
    let chord = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::A);
    assert_eq!(app.shortcut_command(chord).as_deref(), Some("select.all"));
    let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(
        |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.run_steps(3);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(3);
    assert_eq!(h.state().session.map().layer(layer).unwrap().selection, [0, 1]);
    h.state_mut().run("select.clear", Value::Null).unwrap();
    h.get_by(|node| node.placeholder() == Some("Filter layers")).focus();
    h.event(egui::Event::Text("Poi".into()));
    h.run_steps(3);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text("Points".into()));
    h.run_steps(3);
    assert_eq!(h.state().ui.layer_filter, "Points");
    assert!(h.state().session.map().layer(layer).unwrap().selection.is_empty());
}

/// Startup, direct assignment and file import share the native menu's command ownership. An
/// explicit removal/rebinding remains removed, and a skipped stored conflict is reported.
#[test]
fn native_forwarded_keys_preserve_preferences_and_refuse_other_commands() {
    use serde_json::json;
    let chord = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::A);
    let own = r#"[{"keys":"Mod+A","command":"select.all"}]"#;
    let other = r#"[{"keys":"Mod+A","command":"select.clear"}]"#;
    let mut app = native_select_all_app(Some(own));
    assert_eq!(app.shortcut_command(chord).as_deref(), Some("select.all"));
    assert!(app.session.notices_since(0).is_empty());
    assert!(app.run("ui.shortcuts.set", json!({"keys":"Mod+A","command":"select.clear"})).is_err());
    assert_eq!(app.shortcut_command(chord).as_deref(), Some("select.all"));
    let file = |bindings: &str| format!(r#"{{"rustgis_shortcuts":1,"bindings":{bindings}}}"#);
    // Export on a shell without native reservations: a rebind includes the default's removal
    // as well as its replacement, so importing must leave out both halves of a rejected rebind.
    let mut source = RustGisApp::new(Session::new(Project::default()));
    source.run("ui.shortcuts.set", json!({"keys":"Mod+A","command":"select.clear"})).unwrap();
    source.run("ui.shortcuts.set", json!({"keys":"Mod+J","command":"select.clear"})).unwrap();
    let mixed = source.run("ui.shortcuts.export", json!({"text":true})).unwrap()["text"].as_str().unwrap().to_owned();
    let mark = app.session.notice_mark();
    let summary = app.run("ui.shortcuts.import", json!({"text":mixed})).unwrap();
    assert_eq!(summary["bindings"], 1);
    assert_eq!(app.shortcut_command(egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::J)), None);
    assert!(app.session.notices_since(mark).is_empty(), "preview changes nothing");
    app.run("ui.shortcuts.import", json!({"text":mixed,"confirm":true})).unwrap();
    assert_eq!(app.shortcut_command(chord).as_deref(), Some("select.all"));
    assert_eq!(app.shortcut_command(egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::J)).as_deref(), Some("select.clear"));
    let notices = app.session.notices_since(mark);
    assert_eq!(notices.len(), 1);
    assert!(!notices[0].error);
    let key = if cfg!(target_os = "macos") { "⌘A" } else { "Ctrl+A" };
    let skipped = format!("1 shortcut binding was not loaded because its key is kept by the native menu: {key}");
    assert_eq!(notices[0].text, skipped);
    let malformed = r#"[{"keys":"Mod+L","command":"ui.theme"},{"keys":"not a key","command":"ui.theme"}]"#;
    assert_eq!(
        app.run("ui.shortcuts.import", json!({"text":file(malformed),"confirm":true})).unwrap_err(),
        "Shortcut file contains invalid or reserved bindings."
    );
    assert_eq!(app.shortcut_command(egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::L)), None);
    app.run("ui.shortcuts.set", json!({"keys":"Mod+A","command":"select.all","remove":true})).unwrap();
    assert_eq!(app.shortcut_command(chord), None);
    let mark = app.session.notice_mark();
    app.run("ui.shortcuts.import", json!({"text":file(own),"confirm":true})).unwrap();
    assert_eq!(app.shortcut_command(chord).as_deref(), Some("select.all"));
    assert!(app.session.notices_since(mark).is_empty(), "a clean import has no skipped bindings");
    let removal = r#"[{"keys":"Mod+A","command":"select.all","remove":true}]"#;
    app.run("ui.shortcuts.import", json!({"text":file(removal),"confirm":true})).unwrap();
    assert_eq!(app.shortcut_command(chord), None, "an explicit removal without a rejected replacement still applies");
    assert!(app.session.notices_since(mark).is_empty());
    let app = native_select_all_app(Some(other));
    assert_eq!(app.shortcut_command(chord).as_deref(), Some("select.all"));
    let notices = app.session.notices_since(0);
    assert_eq!(notices.len(), 1);
    assert!(!notices[0].error);
    assert_eq!(notices[0].text, skipped);
    let app =
        native_select_all_app(Some(r#"[{"keys":"Mod+A","command":"select.all","remove":true},{"keys":"Mod+J","command":"select.all"}]"#));
    assert_eq!(app.shortcut_command(chord), None);
    assert_eq!(app.shortcut_command(egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::J)).as_deref(), Some("select.all"));
}

/// Before confirmation, the real import modal names the native key it will leave out; Cancel
/// keeps every current binding and emits no completion notice.
#[test]
fn native_import_preview_names_skipped_bindings_before_confirmation() {
    use serde_json::json;
    let mut app = native_select_all_app(None);
    let text =
        r#"{"rustgis_shortcuts":1,"bindings":[{"keys":"Mod+A","command":"select.clear"},{"keys":"Mod+J","command":"select.clear"}]}"#;
    let summary = app.run("ui.shortcuts.import", json!({"text":text})).unwrap();
    let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(
        |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.run_steps(3);
    let key = if cfg!(target_os = "macos") { "⌘A" } else { "Ctrl+A" };
    let message = format!("Will skip 1 shortcut binding kept by the native menu: {key}");
    assert!(h.query_by_label(&message).is_some());
    assert_eq!(summary["skipped"], 1);
    assert_eq!(summary["bindings"], 1);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Cancel").click();
    h.run_steps(3);
    assert!(h.query_by_label("Import Keyboard Shortcuts").is_none());
    let chord = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::A);
    assert_eq!(h.state().shortcut_command(chord).as_deref(), Some("select.all"));
    assert_eq!(h.state().shortcut_command(egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::J)), None);
    assert!(h.state().session.notices_since(0).is_empty());
}

/// An accepted assignment makes a later removal explicit, even when an earlier assignment
/// on that chord was rejected by the native menu policy.
#[test]
fn native_import_keeps_a_removal_after_an_accepted_assignment() {
    use serde_json::json;
    let mut app = native_select_all_app(None);
    let text = r#"{"rustgis_shortcuts":1,"bindings":[{"keys":"Mod+A","command":"select.clear"},{"keys":"Mod+A","command":"select.all"},{"keys":"Mod+A","command":"select.all","remove":true}]}"#;
    let summary = app.run("ui.shortcuts.import", json!({"text":text,"confirm":true})).unwrap();
    let chord = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::A);
    assert_eq!(app.shortcut_command(chord), None);
    assert_eq!(summary["bindings"], 2);
    assert_eq!(summary["skipped"], 1);
    let notices = app.session.notices_since(0);
    assert_eq!(notices.len(), 1);
    assert!(!notices[0].error);
    let key = if cfg!(target_os = "macos") { "⌘A" } else { "Ctrl+A" };
    assert_eq!(notices[0].text, format!("1 shortcut binding was not loaded because its key is kept by the native menu: {key}"));
}

#[test]
fn assigns_a_key_confirms_conflicts_and_restores_saved_preferences() {
    let prefs = Arc::new(Mutex::new(HashMap::new()));
    let mut h = harness(prefs.clone());
    h.state_mut().run("ui.customizeShortcuts", Value::Null).unwrap();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search commands").focus();
    h.event(egui::Event::Text("Toggle Dark Mode".into()));
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Add…").click();
    h.step();
    h.key_press(egui::Key::T);
    h.run_steps(3);
    assert!(prefs.lock().unwrap().get("shortcut_changes").is_some_and(|p| p.contains("ui.theme")));

    h.get_by_role_and_label(egui::accesskit::Role::Button, "Add…").click();
    h.step();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::T);
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Cancel").click();
    h.run_steps(3);
    let before = prefs.lock().unwrap().get("shortcut_changes").cloned().unwrap();
    assert!(!before.contains("Mod+T"));

    let restored = harness(prefs);
    assert!(restored.state().ui.keymap.bindings.iter().any(|b| b.command == "ui.theme" && b.chord.key == egui::Key::T));
    assert!(
        restored.state().ui.keymap.bindings.iter().any(|b| b.command == "table.open" && b.chord.key == egui::Key::T && b.chord.command)
    );
}

#[test]
fn tab_and_arrow_keys_can_be_captured() {
    let mut h = harness(Arc::new(Mutex::new(HashMap::new())));
    h.state_mut().run("ui.customizeShortcuts", Value::Null).unwrap();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search commands").focus();
    h.event(egui::Event::Text("Toggle Dark Mode".into()));
    h.run_steps(3);
    for key in [egui::Key::Tab, egui::Key::ArrowLeft] {
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Add…").click();
        h.step();
        h.key_press(key);
        h.run_steps(3);
        assert!(h.state().ui.keymap.bindings.iter().any(|b| b.command == "ui.theme" && b.chord.key == key), "{key:?} was not captured");
    }
}

#[test]
fn escape_cancels_capture_but_can_be_assigned_explicitly_and_reset() {
    let prefs = Arc::new(Mutex::new(HashMap::new()));
    let mut h = harness(prefs.clone());
    h.state_mut().run("ui.customizeShortcuts", Value::Null).unwrap();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search commands").focus();
    h.event(egui::Event::Text("Toggle Dark Mode".into()));
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Add…").focus();
    h.run_steps(3);
    h.key_press(egui::Key::Enter);
    h.step();
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Assign Escape").is_none());
    assert!(prefs.lock().unwrap().get("shortcut_changes").is_none());
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Add…").click();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Assign Escape").click();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Replace").click();
    h.run_steps(3);
    assert!(h.state().ui.keymap.bindings.iter().any(|b| b.command == "ui.theme" && b.chord.key == egui::Key::Escape));
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Reset All").click();
    h.run_steps(3);
    assert!(h.state().ui.keymap.bindings.iter().any(|b| b.command == "tool.set" && b.chord.key == egui::Key::Escape));
    assert!(!h.state().ui.keymap.bindings.iter().any(|b| b.command == "ui.theme"));
    assert_eq!(prefs.lock().unwrap().get("shortcut_changes").unwrap(), "[]");
}

#[test]
fn command_search_context_menu_opens_matching_editor_row() {
    let mut h = harness(Arc::new(Mutex::new(HashMap::new())));
    h.state_mut().run("ui.commandSearch", Value::Null).unwrap();
    h.run_steps(3);
    h.event(egui::Event::Text("Toggle Dark Mode".into()));
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Toggle Dark Mode Settings › Theme").click_secondary();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Keyboard Shortcuts").click();
    h.run_steps(3);
    // The command-id prefix also matches Choose Theme and Reload Themes; filter the intended row.
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search commands").focus();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text("Toggle Dark Mode".into()));
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Add…").click();
    h.step();
    h.key_press(egui::Key::T);
    h.run_steps(3);
    assert!(h.state().ui.keymap.bindings.iter().any(|b| b.command == "ui.theme" && b.chord.key == egui::Key::T));
}

#[test]
fn unreadable_preferences_survive_edits_until_an_explicit_reset() {
    let too_many = serde_json::to_string(&vec![serde_json::json!({"keys":"D","command":"select.clear"}); 1_001]).unwrap();
    for original in ["not json".to_string(), " ".repeat(rustgis_ui_egui::SHORTCUT_FILE_MAX_BYTES + 1), too_many] {
        let prefs = Arc::new(Mutex::new(HashMap::from([("shortcut_changes".into(), original.clone())])));
        let mut h = harness(prefs.clone());
        h.state_mut().run("ui.customizeShortcuts", Value::Null).unwrap();
        h.run_steps(3);
        assert!(h.query_by_label("Saved shortcuts are unreadable or exceed the limit. Changes apply only to this session; Reset All replaces the saved shortcuts.").is_some());
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search commands").focus();
        h.event(egui::Event::Text("Toggle Dark Mode".into()));
        h.run_steps(3);
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Add…").click();
        h.step();
        h.key_press(egui::Key::T);
        h.run_steps(3);
        assert!(h.state().ui.keymap.bindings.iter().any(|b| b.command == "ui.theme"));
        assert_eq!(prefs.lock().unwrap().get("shortcut_changes").unwrap(), &original);
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Reset All").click();
        h.run_steps(3);
        assert_eq!(prefs.lock().unwrap().get("shortcut_changes").unwrap(), "[]");
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Add…").click();
        h.step();
        h.key_press(egui::Key::T);
        h.run_steps(3);
        let reloaded = harness(prefs);
        assert!(reloaded.state().ui.keymap.bindings.iter().any(|b| b.command == "ui.theme" && b.chord.key == egui::Key::T));
    }
}

/// Preview and confirmation drive the same widgets used after a desktop or browser file pick.
#[test]
fn import_preview_cancel_confirm_and_export_round_trip() {
    use serde_json::json;
    let prefs = Arc::new(Mutex::new(HashMap::new()));
    let mut h = harness(prefs.clone());
    let text = json!({"rustgis_shortcuts":1,"bindings":[
        {"keys":"Mod+T","command":"tool.set","params":{"tool":"select"}},
        {"keys":"F8","command":"plugin.not-installed","params":{"distance":12.5}},
        {"keys":"Home","command":"map.zoomFull","remove":true}
    ]})
    .to_string();
    let before = h.state().ui.keymap.clone();
    let summary = h.state_mut().run("ui.shortcuts.import", json!({"text":text})).unwrap();
    assert_eq!(summary, json!({"bindings":3,"conflicts":1,"unknown_commands":1,"skipped":0}));
    assert_eq!(h.state().ui.keymap, before);
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Cancel").click();
    h.run_steps(3);
    assert_eq!(h.state().ui.keymap, before);
    assert!(!prefs.lock().unwrap().contains_key("shortcut_changes"));
    h.state_mut().run("ui.shortcuts.import", json!({"text":text})).unwrap();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Import").click();
    h.run_steps(3);
    assert_ne!(h.state().ui.keymap, before);
    let exported = h.state_mut().run("ui.shortcuts.export", json!({"text":true})).unwrap();
    let document: Value = serde_json::from_str(exported["text"].as_str().unwrap()).unwrap();
    assert_eq!(document["rustgis_shortcuts"], 1);
    assert!(document["bindings"].as_array().unwrap().len() < before.bindings.len());
    assert!(exported["text"].as_str().unwrap().contains("Mod+T"));
    let restored = harness(prefs);
    assert_eq!(restored.state().ui.keymap, h.state().ui.keymap);
    let mut other = harness(Arc::new(Mutex::new(HashMap::new())));
    other.state_mut().run("ui.shortcuts.import", json!({"text":exported["text"],"confirm":true})).unwrap();
    assert_eq!(other.state().ui.keymap, h.state().ui.keymap);
}

#[test]
fn invalid_imports_are_atomic_and_shortcut_commands_reset_defaults() {
    use serde_json::json;
    let mut h = harness(Arc::new(Mutex::new(HashMap::new())));
    let before = h.state().ui.keymap.clone();
    for text in [
        "not json".to_string(),
        json!({"rustgis_shortcuts":2,"bindings":[]}).to_string(),
        json!({"rustgis_shortcuts":1,"bindings":[{"keys":"D","command":"select.clear"},{"keys":"Mod+C","command":"ui.theme"}]}).to_string(),
        json!({"rustgis_shortcuts":1,"bindings":[{"keys":"D","command":"select.clear"},{"keys":42}]}).to_string(),
        json!({"rustgis_shortcuts":1,"bindings":vec![json!({"keys":"D","command":"select.clear"});1001]}).to_string(),
        " ".repeat(rustgis_ui_egui::SHORTCUT_FILE_MAX_BYTES + 1),
    ] {
        assert!(h.state_mut().run("ui.shortcuts.import", json!({"text":text,"confirm":true})).is_err());
        assert_eq!(h.state().ui.keymap, before);
    }
    h.state_mut().run("ui.shortcuts.set", json!({"keys":"D","command":"tool.set","params":{"tool":"select"}})).unwrap();
    assert_ne!(h.state().ui.keymap, before);
    h.state_mut().run("ui.shortcuts.reset", json!({"keys":"D"})).unwrap();
    assert_eq!(h.state().ui.keymap, before);
    h.state_mut().run("ui.shortcuts.set", json!({"keys":"Mod+T","command":"select.clear"})).unwrap();
    h.state_mut().run("ui.shortcuts.reset", Value::Null).unwrap();
    assert_eq!(h.state().ui.keymap, before);
}

#[test]
fn browser_picker_payload_and_download_use_the_portable_document() {
    let picked = Arc::new(Mutex::new(String::new()));
    let downloaded = Arc::new(Mutex::new(Vec::new()));
    let pick = picked.clone();
    let download = downloaded.clone();
    let mut h = harness(Arc::new(Mutex::new(HashMap::new())));
    h.state_mut().services.open_async = Some(Box::new(move |purpose| *pick.lock().unwrap() = purpose.to_string()));
    h.state_mut().services.download = Some(Box::new(move |name, bytes| {
        download.lock().unwrap().push((name.to_owned(), bytes));
        Ok(())
    }));
    // A cancelled item picker leaves legacy routing state; the next picker must supersede it.
    h.state_mut().run("ui.openItem", serde_json::json!({"kind":"styles"})).unwrap();
    h.state_mut().run("ui.shortcuts.import", Value::Null).unwrap();
    assert_eq!(*picked.lock().unwrap(), "shortcuts");
    // Cancelling returns no payload. An unrelated drop must still use normal data routing.
    h.state_mut().open_bytes("drop.geojson", br#"{"type":"FeatureCollection","features":[]}"#).unwrap();
    let text = r#"{"rustgis_shortcuts":1,"bindings":[{"keys":"D","command":"select.clear"}]}"#;
    let marked = format!("{}class.json", rustgis_ui_egui::SHORTCUT_PICK);
    h.state_mut().open_picked(&marked, text.as_bytes()).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("Bindings: 1 · Conflicts: 0 · Unknown commands: 0").is_some());
    assert!(!h.state().ui.keymap.bindings.iter().any(|b| b.chord.key == egui::Key::D && !b.chord.command));
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Import").click();
    h.run_steps(3);
    assert!(h.state().ui.keymap.bindings.iter().any(|b| b.chord.key == egui::Key::D && b.command == "select.clear"));
    h.state_mut().run("ui.shortcuts.export", Value::Null).unwrap();
    let files = downloaded.lock().unwrap();
    assert_eq!(files[0].0, "rustgis-shortcuts.json");
    let document: Value = serde_json::from_slice(&files[0].1).unwrap();
    assert_eq!(document["bindings"][0]["command"], "select.clear");
}

#[test]
fn import_counts_final_conflicting_keys_and_recognizes_help() {
    use serde_json::json;
    let mut app = RustGisApp::new(Session::new(Project::default()));
    let text = json!({"rustgis_shortcuts":1,"bindings":[
        {"keys":"Mod+T","command":"select.clear"},
        {"keys":"Mod+T","command":"ui.shortcuts"},
        {"keys":"F8","command":"ui.theme"},
        {"keys":"F8","command":"select.clear"},
        {"keys":"F9","command":"ui.about"},
        {"keys":"F10","command":"ui.pane.contents"},
        {"keys":"F11","command":"plugin:absent/h","remove":true},
        {"keys":"F12","command":"plugin:overwritten/h"},
        {"keys":"F12","command":"ui.theme"}
    ]})
    .to_string();
    let summary = app.run("ui.shortcuts.import", json!({"text":text})).unwrap();
    assert_eq!(summary, json!({"bindings":9,"conflicts":1,"unknown_commands":0,"skipped":0}));
}

#[test]
fn desktop_file_round_trip_and_failed_download() {
    use serde_json::json;
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("keys.json");
    let mut app = RustGisApp::new(Session::new(Project::default()));
    app.run("ui.shortcuts.set", json!({"keys":"F8","command":"select.clear"})).unwrap();
    app.run("ui.shortcuts.export", json!({"path":path})).unwrap();
    app.run("ui.shortcuts.reset", Value::Null).unwrap();
    app.run("ui.shortcuts.import", json!({"path":path,"confirm":true})).unwrap();
    assert!(app.ui.keymap.bindings.iter().any(|b| b.chord.key == egui::Key::F8 && b.command == "select.clear"));
    app.services.download = Some(Box::new(|_, _| Err("download rejected".into())));
    assert_eq!(app.run("ui.shortcuts.export", Value::Null).unwrap_err(), "download rejected");
}

#[test]
fn imported_unknown_plugin_binding_runs_after_plugin_load() {
    use rustgis_engine::plugins as rp;
    use serde_json::json;
    let mut h = harness(Arc::new(Mutex::new(HashMap::new())));
    let text = json!({"rustgis_shortcuts":1,"bindings":[{"keys":"F8","command":"plugin:shortcut-late/f","params":{"op":"host.notify","params":{"text":"imported shortcut ran"}}}]}).to_string();
    let summary = h.state_mut().run("ui.shortcuts.import", json!({"text":text,"confirm":true})).unwrap();
    assert_eq!(summary["unknown_commands"], 1);
    rp::load(rp::Package::from_zip(&rp::testing::package("shortcut-late", &[])).unwrap(), "test").unwrap();
    h.key_press(egui::Key::F8);
    h.run_steps(3);
    // Only real keyboard dispatch through the newly loaded plugin emits this notification.
    assert!(h.state().session.notices.iter().any(|n| n.text.contains("imported shortcut ran")));
    assert!(rp::unload("shortcut-late"));
}

/// Saved preferences with unknown binding fields load valid bindings while preserving the stored
/// text untouched until Reset All, and imported typos are rejected atomically (#5025).
#[test]
fn preference_extra_fields_load_but_import_extra_fields_are_rejected() {
    use serde_json::json;
    let raw = r#"[{"keys":"D","command":"select.clear","future":true}]"#;
    let prefs = Arc::new(Mutex::new(HashMap::from([("shortcut_changes".into(), raw.into())])));
    let mut h = harness(prefs.clone());
    assert!(h.state().ui.keymap.bindings.iter().any(|b| b.chord.key == egui::Key::D && b.command == "select.clear"));
    // Unknown field in legacy array marks preferences blocked so edits apply to this session only
    // and never drop `"future": true` on disk until an explicit Reset All.
    h.state_mut().run("ui.shortcuts.set", json!({"keys":"F8","command":"ui.theme"})).unwrap();
    assert!(h.state().ui.keymap.bindings.iter().any(|b| b.chord.key == egui::Key::F8 && b.command == "ui.theme"));
    assert_eq!(prefs.lock().unwrap()["shortcut_changes"], raw, "unknown fields must be preserved until Reset All");
    // Reloading still sees the original stored binding; explicit Reset All replaces it and unlocks saving.
    let mut reloaded = harness(prefs.clone());
    assert!(reloaded.state().ui.keymap.bindings.iter().any(|b| b.chord.key == egui::Key::D && b.command == "select.clear"));
    reloaded.state_mut().run("ui.shortcuts.reset", Value::Null).unwrap();
    reloaded.state_mut().run("ui.shortcuts.set", json!({"keys":"F8","command":"ui.theme"})).unwrap();
    assert!(prefs.lock().unwrap()["shortcut_changes"].contains("F8"), "clean preferences save normally after Reset All");
    let before = h.state().ui.keymap.clone();
    let text = json!({"rustgis_shortcuts":1,"bindings":[{"keys":"D","command":"ui.theme","parms":{}}]}).to_string();
    assert!(h.state_mut().run("ui.shortcuts.import", json!({"text":text,"confirm":true})).is_err());
    assert_eq!(h.state().ui.keymap, before);
}

/// Concurrent newer shortcut preferences saved by another window or tab are never overwritten by
/// an older window's edits or confirmed imports, and busy locks retry cleanly (#5025).
#[test]
fn checked_shortcut_save_protects_concurrent_newer_envelope_and_retries_busy() {
    use rustgis_ui_egui::PrefUpdate;
    use serde_json::json;
    let stored = Arc::new(Mutex::new(HashMap::<String, String>::new()));
    let busy_once = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (s_load, s_save, s_upd, b_upd) = (stored.clone(), stored.clone(), stored.clone(), busy_once.clone());
    let mut app = RustGisApp::new(Session::new(Project::default())).with_services(Services {
        load_pref: Some(Box::new(move |k| s_load.lock().unwrap().get(k).cloned())),
        save_pref: Some(Box::new(move |k, v| {
            s_save.lock().unwrap().insert(k.into(), v.into());
        })),
        update_pref_checked: Some(Box::new(move |k, f| {
            if b_upd.swap(false, std::sync::atomic::Ordering::SeqCst) {
                return PrefUpdate::Busy;
            }
            let mut guard = s_upd.lock().unwrap();
            let held = guard.get(k).cloned();
            match f(held.as_deref()) {
                Err(()) => PrefUpdate::Refused,
                Ok(None) => PrefUpdate::Unchanged,
                Ok(Some(v)) => {
                    guard.insert(k.into(), v);
                    PrefUpdate::Saved
                }
            }
        })),
        ..Default::default()
    });
    // First edit sees Busy, marks retry; exit flush retries and saves cleanly.
    app.run("ui.shortcuts.set", json!({"keys":"F8","command":"select.clear"})).unwrap();
    assert!(stored.lock().unwrap().get("shortcut_changes").is_none(), "busy lock must not write");
    app.save_prefs_at_exit(std::time::Duration::from_millis(50));
    assert!(stored.lock().unwrap()["shortcut_changes"].contains("F8"), "busy retry must persist once lock clears");

    // Another window/tab saves a newer capability envelope while this window is still open and
    // unblocked. Confirmed import hits `save_checked == Refused`, restores the previous keymap,
    // and leaves the newer envelope untouched on disk.
    let newer = r#"{"requires":["future.shortcut-cap"],"bindings":[{"keys":"F7","command":"ui.theme"}]}"#;
    stored.lock().unwrap().insert("shortcut_changes".into(), newer.into());
    let before = app.ui.keymap.clone();
    let doc = json!({"rustgis_shortcuts":1,"bindings":[{"keys":"F6","command":"select.clear"}]}).to_string();
    assert!(app.run("ui.shortcuts.import", json!({"text":doc,"confirm":true})).is_err());
    assert_eq!(app.ui.keymap, before, "confirmed import must roll back on concurrent newer envelope");
    assert_eq!(stored.lock().unwrap()["shortcut_changes"], newer);
    assert!(app.session.notices.iter().any(|n| n.text.contains("Reset All")));

    // Ordinary edit while blocked applies in memory but refuses to overwrite the newer envelope.
    app.run("ui.shortcuts.set", json!({"keys":"F9","command":"ui.theme"})).unwrap();
    assert_eq!(stored.lock().unwrap()["shortcut_changes"], newer);

    // Explicit Reset All under a busy lock stays pending across a subsequent edit and replaces the
    // unreadable/newer value once the lock clears.
    busy_once.store(true, std::sync::atomic::Ordering::SeqCst);
    app.run("ui.shortcuts.reset", Value::Null).unwrap();
    assert_eq!(stored.lock().unwrap()["shortcut_changes"], newer, "busy Reset All must wait for lock");
    app.run("ui.shortcuts.set", json!({"keys":"F9","command":"ui.theme"})).unwrap();
    assert!(stored.lock().unwrap()["shortcut_changes"].contains("F9"), "post-reset edit must supersede newer envelope");

    // Confirmed import seeing a busy lock rolls back rather than leaving unvalidated bindings.
    busy_once.store(true, std::sync::atomic::Ordering::SeqCst);
    let before_busy_import = app.ui.keymap.clone();
    assert!(app.run("ui.shortcuts.import", json!({"text":doc,"confirm":true})).is_err());
    assert_eq!(app.ui.keymap, before_busy_import, "confirmed import must roll back when lock is busy");

    // Clean Reset All writes the exact empty array `[]`.
    app.run("ui.shortcuts.reset", Value::Null).unwrap();
    assert_eq!(stored.lock().unwrap()["shortcut_changes"], "[]");

    // Another copy saving a readable shortcut change while this window is open must not be
    // silently overwritten by an ordinary edit or confirmed import, and the notice is said once.
    let other_copy = r#"[{"keys":"F5","command":"ui.theme"}]"#;
    stored.lock().unwrap().insert("shortcut_changes".into(), other_copy.into());
    let overtaken_mark = app.session.notice_mark();
    app.run("ui.shortcuts.set", json!({"keys":"F10","command":"select.clear"})).unwrap();
    app.run("ui.shortcuts.set", json!({"keys":"F11","command":"ui.theme"})).unwrap();
    assert_eq!(stored.lock().unwrap()["shortcut_changes"], other_copy, "concurrent readable save must not be overwritten");
    let overtaken_notices: Vec<_> =
        app.session.notices_since(overtaken_mark).iter().filter(|n| n.text.contains("Another copy of RustGIS")).collect();
    assert_eq!(overtaken_notices.len(), 1, "overtaken notice must not repeat on every edit");
    let before_overtaken_import = app.ui.keymap.clone();
    assert!(app.run("ui.shortcuts.import", json!({"text":doc,"confirm":true})).is_err());
    assert_eq!(app.ui.keymap, before_overtaken_import);
    assert_eq!(stored.lock().unwrap()["shortcut_changes"], other_copy);

    // A missing/reset-aside file (`held == None`) after load is writable rather than treated as
    // another copy's edit, and a post-replacement sync failure advances `base` so the next edit
    // succeeds instead of mistaking this window's own write for another copy's.
    app.run("ui.shortcuts.reset", Value::Null).unwrap();
    app.run("ui.shortcuts.set", json!({"keys":"F8","command":"select.clear"})).unwrap();
    stored.lock().unwrap().remove("shortcut_changes");
    app.run("ui.shortcuts.set", json!({"keys":"F9","command":"ui.theme"})).unwrap();
    assert!(stored.lock().unwrap()["shortcut_changes"].contains("F9"), "missing/set-aside file must remain writable");

    let stored_sync = Arc::new(Mutex::new(HashMap::<String, String>::new()));
    let sync_fail_once = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (ss_load, ss_upd, sf_sync) = (stored_sync.clone(), stored_sync.clone(), sync_fail_once.clone());
    let mut app_sync = RustGisApp::new(Session::new(Project::default())).with_services(Services {
        load_pref: Some(Box::new(move |k| ss_load.lock().unwrap().get(k).cloned())),
        update_pref_checked: Some(Box::new(move |k, f| {
            let mut guard = ss_upd.lock().unwrap();
            let held = guard.get(k).cloned();
            match f(held.as_deref()) {
                Err(()) => PrefUpdate::Refused,
                Ok(None) => PrefUpdate::Unchanged,
                Ok(Some(v)) => {
                    guard.insert(k.into(), v);
                    if sf_sync.swap(false, std::sync::atomic::Ordering::SeqCst) { PrefUpdate::Failed } else { PrefUpdate::Saved }
                }
            }
        })),
        ..Default::default()
    });
    app_sync.run("ui.shortcuts.set", json!({"keys":"F8","command":"select.clear"})).unwrap();
    app_sync.run("ui.shortcuts.set", json!({"keys":"F9","command":"ui.theme"})).unwrap();
    assert!(stored_sync.lock().unwrap()["shortcut_changes"].contains("F9"), "post-replace sync failure must advance base");

    // A failed Reset All (e.g. post-replacement directory-sync failure) consumes reset authorization
    // so a subsequent ordinary edit cannot bypass readability protection for a newer envelope.
    let stored_fail = Arc::new(Mutex::new(HashMap::<String, String>::from([("shortcut_changes".into(), newer.into())])));
    let fail_once = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (sf_load, sf_upd, ff_upd) = (stored_fail.clone(), stored_fail.clone(), fail_once.clone());
    let mut app_fail = RustGisApp::new(Session::new(Project::default())).with_services(Services {
        load_pref: Some(Box::new(move |k| sf_load.lock().unwrap().get(k).cloned())),
        update_pref_checked: Some(Box::new(move |k, f| {
            if ff_upd.swap(false, std::sync::atomic::Ordering::SeqCst) {
                return PrefUpdate::Failed;
            }
            let mut guard = sf_upd.lock().unwrap();
            let held = guard.get(k).cloned();
            match f(held.as_deref()) {
                Err(()) => PrefUpdate::Refused,
                Ok(None) => PrefUpdate::Unchanged,
                Ok(Some(v)) => {
                    guard.insert(k.into(), v);
                    PrefUpdate::Saved
                }
            }
        })),
        ..Default::default()
    });
    app_fail.run("ui.shortcuts.reset", Value::Null).unwrap();
    app_fail.run("ui.shortcuts.set", json!({"keys":"F9","command":"ui.theme"})).unwrap();
    assert_eq!(stored_fail.lock().unwrap()["shortcut_changes"], newer, "failed Reset All must not authorize later overwrites");
}

/// Export/import must work even when valid saved preferences reach the exact payload limit.
#[test]
fn full_size_saved_preferences_export_compactly_and_import_again() {
    use serde_json::json;
    let prefs = Arc::new(Mutex::new(HashMap::new()));
    let mut h = harness(prefs.clone());
    h.state_mut().run("ui.shortcuts.set", json!({"keys":"F8","command":"ui.theme","params":{"value":""}})).unwrap();
    let overhead = prefs.lock().unwrap()["shortcut_changes"].len();
    let value = "x".repeat(100_000 - overhead);
    h.state_mut().run("ui.shortcuts.set", json!({"keys":"F8","command":"ui.theme","params":{"value":value}})).unwrap();
    assert_eq!(prefs.lock().unwrap()["shortcut_changes"].len(), 100_000);
    let exported = h.state_mut().run("ui.shortcuts.export", json!({"text":true})).unwrap();
    let text = exported["text"].as_str().unwrap();
    assert!(text.len() > 100_000, "the document envelope needs its own allowance");
    assert!(text.len() <= rustgis_ui_egui::SHORTCUT_FILE_MAX_BYTES);
    let mut other = harness(Arc::new(Mutex::new(HashMap::new())));
    other.state_mut().run("ui.shortcuts.import", json!({"text":text,"confirm":true})).unwrap();
    assert_eq!(other.state().ui.keymap, h.state().ui.keymap);
}

/// A script changing keys while a preview is open must invalidate the displayed conflict count.
#[test]
fn shortcut_commands_invalidate_an_open_import_preview() {
    use serde_json::json;
    let mut h = harness(Arc::new(Mutex::new(HashMap::new())));
    let text = json!({"rustgis_shortcuts":1,"bindings":[{"keys":"F8","command":"ui.theme"}]}).to_string();
    for (id, params) in [
        ("ui.shortcuts.set", json!({"keys":"F8","command":"select.clear"})),
        ("ui.shortcuts.reset", json!({"keys":"F8"})),
        ("ui.shortcuts.reset", Value::Null),
    ] {
        h.state_mut().run("ui.shortcuts.import", json!({"text":text})).unwrap();
        h.run_steps(3);
        assert!(h.query_by_label("Import Keyboard Shortcuts").is_some());
        h.state_mut().run(id, params).unwrap();
        h.run_steps(3);
        assert!(h.query_by_label("Import Keyboard Shortcuts").is_none(), "{id} left a stale preview");
    }
}

/// Browser inbox callers discard returned errors, so picker failures must also notify the user.
#[test]
fn browser_shortcut_errors_are_visible_and_future_versions_are_identified() {
    use serde_json::json;
    let mut h = harness(Arc::new(Mutex::new(HashMap::new())));
    for bytes in [b"invalid".as_slice(), &[255], &vec![b' '; rustgis_ui_egui::SHORTCUT_FILE_MAX_BYTES + 1]] {
        let before = h.state().session.notices.len();
        assert!(h.state_mut().open_picked(&format!("{}bad.json", rustgis_ui_egui::SHORTCUT_PICK), bytes).is_err());
        assert!(h.state().session.notices.len() > before);
    }
    let text = json!({"rustgis_shortcuts":2,"bindings":[{"new_field":true}]}).to_string();
    let error = h.state_mut().run("ui.shortcuts.import", json!({"text":text})).unwrap_err();
    assert_eq!(error, "Unsupported shortcut file version.");
}
