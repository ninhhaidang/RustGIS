//! Runs frames of the whole UI (no GPU) through every tab, pane, dialog and theme.
#![expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]

use egui_kittest::kittest::Queryable;
use rustgis_ui_egui::RustGisApp;
use serde_json::json;

#[cfg(not(target_arch = "wasm32"))]
mod remembered_database;

mod remembered_s3;
mod remembered_service;
mod service_logins;
/// Builds a headless World Atlas UI for interaction tests.
fn harness() -> egui_kittest::Harness<'static, RustGisApp> {
    harness_with_size(egui::vec2(1400.0, 860.0))
}

fn harness_with_size(size: egui::Vec2) -> egui_kittest::Harness<'static, RustGisApp> {
    egui_kittest::Harness::builder().with_size(size).with_max_steps(64).build_ui_state(
        |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        RustGisApp::with_sample(),
    )
}

fn ime_and_key(h: &mut egui_kittest::Harness<'_, RustGisApp>, ime: egui::ImeEvent, key: egui::Key) {
    event_and_key(h, egui::Event::Ime(ime), key);
}

fn event_and_key(h: &mut egui_kittest::Harness<'_, RustGisApp>, event: egui::Event, key: egui::Key) {
    // Queue both events before stepping the harness.
    h.input_mut().events.push(event);
    h.input_mut().events.extend([true, false].map(|pressed| egui::Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }));
}

#[test]
fn layer_filter_keeps_ime_anchor_during_preedit() {
    use egui::{Event, ImeEvent};

    let mut h = harness();
    // This tests IME state, not whether the host has a CJK font.
    h.ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
    h.run_steps(3);
    h.get_by(|node| node.placeholder() == Some("Filter layers")).focus();
    h.run_steps(3);
    let ime = h.output().platform_output.ime.unwrap();
    h.event(Event::Ime(ImeEvent::Preedit { text: "huanchong".into(), active_range_chars: None }));
    h.run_steps(3);
    assert_eq!(h.state().ui.layer_filter, "huanchong");
    let composing = h.output().platform_output.ime.unwrap();
    assert_eq!(composing.rect.top(), ime.rect.top());
    assert_eq!(composing.cursor_rect.top(), ime.cursor_rect.top());
    h.event(Event::Ime(ImeEvent::Commit("缓冲".into())));
    h.run_steps(3);
    assert_eq!(h.state().ui.layer_filter, "缓冲");
    h.event(Event::Ime(ImeEvent::Preedit { text: "qu".into(), active_range_chars: None }));
    h.run_steps(3);
    h.event(Event::Ime(ImeEvent::Preedit { text: String::new(), active_range_chars: None }));
    h.run_steps(3);
    assert_eq!(h.state().ui.layer_filter, "缓冲");
    assert_eq!(h.output().platform_output.ime.unwrap().rect.top(), ime.rect.top());
}

#[test]
fn command_search_keeps_ime_anchor_and_accepts_committed_text() {
    use egui::{Event, ImeEvent, Key, Modifiers};

    for width in [960.0, 320.0] {
        let mut h = harness_with_size(egui::vec2(width, 480.0));
        // This tests IME state, not whether the host has a CJK font.
        h.ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
        h.state_mut().run("ui.commandSearch", serde_json::Value::Null).unwrap();
        h.run_steps(4);
        let ime = h.output().platform_output.ime.unwrap();
        assert!(ime.rect.left() >= 0.0 && ime.rect.right() <= width);

        let preedit = |text: &str| ImeEvent::Preedit { text: text.into(), active_range_chars: None };
        h.event(Event::Ime(preedit("huanchong")));
        h.run_steps(4);
        assert_eq!(h.state().ui.command_search.as_deref(), Some("huanchong"));
        let composing = h.output().platform_output.ime.unwrap();
        assert_eq!(composing.rect.top(), ime.rect.top());
        assert_eq!(composing.cursor_rect.top(), ime.cursor_rect.top());
        assert!(!composing.should_interrupt_composition);

        ime_and_key(&mut h, ImeEvent::Commit("缓冲".into()), Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().ui.command_search.as_deref(), Some("缓冲"));

        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.key_press(Key::Backspace);
        h.run_steps(4);
        assert_eq!(h.state().ui.command_search.as_deref(), Some(""));
        assert_eq!(h.output().platform_output.ime.unwrap().rect.top(), ime.rect.top());

        // An Enter delivered alongside preedit must not run the matching Buffer tool.
        ime_and_key(&mut h, preedit("buffer"), Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().ui.command_search.as_deref(), Some("buffer"));
        ime_and_key(&mut h, preedit(""), Key::Escape);
        h.run_steps(3);
        assert_eq!(h.state().ui.command_search.as_deref(), Some(""));
        assert!(h.output().platform_output.ime.is_some());

        h.key_press(Key::Escape);
        h.run_steps(3);
        assert!(h.state().ui.command_search.is_none());
        h.state_mut().run("ui.commandSearch", serde_json::Value::Null).unwrap();
        h.run_steps(3);
        h.event(Event::Text("buffer".into()));
        h.run_steps(3);
        assert_eq!(h.state().ui.command_search.as_deref(), Some("buffer"));
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert!(h.state().ui.command_search.is_none());
    }
}

#[test]
fn command_search_escape_works_after_paste_replaces_preedit() {
    use egui::{Event, ImeEvent, Key};

    let mut h = harness();
    h.state_mut().run("ui.commandSearch", serde_json::Value::Null).unwrap();
    h.run_steps(4);
    h.event(Event::Ime(ImeEvent::Preedit { text: "huanchong".into(), active_range_chars: None }));
    h.run_steps(2);
    h.event(Event::Paste("buffer".into()));
    h.run_steps(2);
    assert_eq!(h.state().ui.command_search.as_deref(), Some("buffer"));
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert!(h.state().ui.command_search.is_none());
}

#[test]
fn command_search_handles_keys_after_replacing_preedit_in_the_same_frame() {
    use egui::{Event, ImeEvent, Key};

    for (key, same_frame_preedit) in [(Key::Enter, false), (Key::Escape, false), (Key::Enter, true), (Key::Escape, true)] {
        for replacement in [Event::Paste("buffer".into()), Event::Text("buffer".into())] {
            let mut h = harness();
            h.state_mut().run("ui.commandSearch", serde_json::Value::Null).unwrap();
            h.run_steps(4);
            let preedit = Event::Ime(ImeEvent::Preedit { text: "huanchong".into(), active_range_chars: None });
            if same_frame_preedit {
                h.input_mut().events.push(preedit);
            } else {
                h.event(preedit);
                h.run_steps(2);
                assert_eq!(h.state().ui.command_search.as_deref(), Some("huanchong"));
            }

            event_and_key(&mut h, replacement, key);
            h.run_steps(2);
            assert!(h.state().ui.command_search.is_none(), "{key:?} should act on the replacement query");
        }
    }
}

#[test]
fn command_search_ignores_enter_held_after_ime_commit() {
    use egui::{Event, ImeEvent, Key, Modifiers};

    let mut h = harness();
    h.state_mut().run("ui.commandSearch", serde_json::Value::Null).unwrap();
    h.run_steps(4);
    h.event(Event::Ime(ImeEvent::Preedit { text: "buffer".into(), active_range_chars: None }));
    h.step();

    let enter = |pressed| Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([Event::Ime(ImeEvent::Commit("buffer".into())), enter(true)]);
    h.step();
    assert_eq!(h.state().ui.command_search.as_deref(), Some("buffer"));

    h.event(enter(true)); // egui marks it as a repeat while the key is still down.
    h.step();
    assert_eq!(h.state().ui.command_search.as_deref(), Some("buffer"));

    h.event(enter(false));
    h.step();
    h.key_press(Key::Enter);
    h.step();
    assert!(h.state().ui.command_search.is_none());
}

#[test]
fn command_search_handles_escape_after_deleting_preedit_in_same_frame() {
    use egui::{Event, ImeEvent, Key, Modifiers};

    for delete_first in [false, true] {
        let mut h = harness();
        h.state_mut().run("ui.commandSearch", serde_json::Value::Null).unwrap();
        h.run_steps(4);
        h.event(Event::Ime(ImeEvent::Preedit { text: "buffer".into(), active_range_chars: None }));
        h.step();
        assert_eq!(h.state().ui.command_search.as_deref(), Some("buffer"));

        let mut keys = [Key::Escape, Key::Backspace];
        if delete_first {
            keys.reverse();
        }
        for key in keys {
            h.input_mut().events.extend([true, false].map(|pressed| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            }));
        }
        h.step();
        assert_eq!(h.state().ui.command_search.as_deref(), if delete_first { None } else { Some("") });
    }
}

#[test]
fn command_search_handles_keys_after_an_ime_reports_cleared_preedit() {
    use egui::{Event, ImeEvent, Key};

    for (notification, key) in [
        (ImeEvent::Preedit { text: String::new(), active_range_chars: None }, Key::Enter),
        (ImeEvent::Preedit { text: String::new(), active_range_chars: None }, Key::Escape),
        (ImeEvent::Commit(String::new()), Key::Enter),
    ] {
        for clear_first in [true, false] {
            let mut h = harness();
            h.state_mut().run("ui.commandSearch", serde_json::Value::Null).unwrap();
            h.run_steps(4);
            h.event(Event::Text("buffer".into()));
            h.step();
            h.event(Event::Ime(ImeEvent::Preedit { text: "x".into(), active_range_chars: None }));
            h.step();
            assert_eq!(h.state().ui.command_search.as_deref(), Some("bufferx"));

            let key_events = |key| {
                [true, false].map(|pressed| Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                })
            };
            let events = &mut h.input_mut().events;
            events.extend(key_events(Key::Backspace));
            if clear_first {
                events.push(Event::Ime(notification.clone()));
                events.extend(key_events(key));
            } else {
                events.extend(key_events(key));
                events.push(Event::Ime(notification.clone()));
            }
            h.step();
            assert_eq!(
                h.state().ui.command_search.as_deref(),
                if clear_first { None } else { Some("buffer") },
                "{key:?}, clear_first={clear_first}"
            );
            assert_eq!(h.state().gp.tool, (clear_first && key == Key::Enter).then_some("buffer"));
        }
    }
}

#[test]
fn command_search_keeps_ime_key_ownership_when_the_caret_moves() {
    use egui::{Event, ImeEvent, Key};

    let mut h = harness();
    h.state_mut().run("ui.commandSearch", serde_json::Value::Null).unwrap();
    h.run_steps(4);
    h.event(Event::Ime(ImeEvent::Preedit { text: "buffer".into(), active_range_chars: None }));
    h.step();
    h.key_press(Key::ArrowLeft);
    h.step();
    h.key_press(Key::Enter);
    h.step();
    assert_eq!(h.state().ui.command_search.as_deref(), Some("buffer"));
    assert!(h.state().gp.tool.is_none());

    h.event(Event::Ime(ImeEvent::Commit(String::new())));
    h.step();
    h.key_press(Key::Escape);
    h.step();
    assert!(h.state().ui.command_search.is_none());
}

#[test]
fn command_search_keys_work_after_clicking_during_preedit() {
    use egui::{Event, ImeEvent, Key, Modifiers, PointerButton};

    for key in [Key::Enter, Key::Escape] {
        let mut h = harness();
        h.state_mut().run("ui.commandSearch", serde_json::Value::Null).unwrap();
        h.run_steps(4);
        h.event(Event::Ime(ImeEvent::Preedit { text: "buffer".into(), active_range_chars: None }));
        h.step();

        let pos = h.output().platform_output.ime.unwrap().rect.center();
        h.event(Event::PointerMoved(pos));
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            h.step();
        }
        h.key_press(key);
        h.step();
        assert!(h.state().ui.command_search.is_none(), "{key:?} should act after the click");
        assert_eq!(h.state().gp.tool, (key == Key::Enter).then_some("buffer"));
    }
}

#[test]
fn command_search_handles_cut_during_preedit() {
    use egui::{Event, ImeEvent, Key};
    for key in [Key::Enter, Key::Escape] {
        let mut h = harness();
        h.state_mut().run("ui.commandSearch", serde_json::Value::Null).unwrap();
        h.run_steps(4);
        h.event(Event::Ime(ImeEvent::Preedit { text: "buffer".into(), active_range_chars: None }));
        h.step();
        h.event(Event::Cut);
        h.step();
        assert_eq!(h.state().ui.command_search.as_deref(), Some(""));
        h.key_press(key);
        h.step();
        assert!(h.state().ui.command_search.is_none(), "{key:?} should work after cut");
    }
    let mut h = harness();
    h.state_mut().run("ui.commandSearch", serde_json::Value::Null).unwrap();
    h.run_steps(4);
    h.event(Event::Ime(ImeEvent::Preedit { text: "buffer".into(), active_range_chars: None }));
    h.step();
    h.key_press(Key::ArrowLeft);
    h.step();
    h.event(Event::Cut);
    h.step();
    assert_eq!(h.state().ui.command_search.as_deref(), Some("buffer"));
    h.key_press(Key::Enter);
    h.step();
    assert_eq!(h.state().ui.command_search.as_deref(), Some("buffer"));
}

#[test]
fn command_search_handles_click_and_preedit_in_same_frame() {
    use egui::{Event, ImeEvent, Key, Modifiers, PointerButton};
    for key in [Key::Enter, Key::Escape] {
        let mut h = harness();
        h.state_mut().run("ui.commandSearch", serde_json::Value::Null).unwrap();
        h.run_steps(4);
        let pos = h.output().platform_output.ime.unwrap().rect.center();
        h.input_mut().events.extend([
            Event::Ime(ImeEvent::Preedit { text: "buffer".into(), active_range_chars: None }),
            Event::PointerMoved(pos),
            Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
            Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE },
        ]);
        h.step();
        h.key_press(key);
        h.step();
        assert!(h.state().ui.command_search.is_none(), "{key:?} should work after click");
    }
}

#[test]
fn command_search_runs_after_standalone_ime_commit_and_enter() {
    use egui::{ImeEvent, Key};

    let mut h = harness();
    h.state_mut().run("ui.commandSearch", serde_json::Value::Null).unwrap();
    h.run_steps(4);
    ime_and_key(&mut h, ImeEvent::Commit("buffer".into()), Key::Enter);
    h.run_steps(2);
    assert!(h.state().ui.command_search.is_none());
}

#[test]
fn command_search_accepts_typing_after_clicking_empty_results() {
    use egui::{Event, Modifiers, PointerButton};

    let mut h = harness();
    h.state_mut().run("ui.commandSearch", serde_json::Value::Null).unwrap();
    h.run_steps(4);
    let query = "zzzxq-no-matching-command";
    h.event(Event::Text(query.into()));
    h.run_steps(3);
    assert_eq!(h.state().ui.command_search.as_deref(), Some(query));

    let edit = h.output().platform_output.ime.unwrap().rect;
    let pos = egui::pos2(edit.center().x, edit.bottom() + 60.0);
    h.event(Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(2);
    }
    h.event(Event::Text("a".into()));
    h.run_steps(3);
    assert_eq!(h.state().ui.command_search.as_deref(), Some(format!("{query}a").as_str()));
}

/// Runs a layer command through Command Search and checks that the search closes.
fn search_layer_command(h: &mut egui_kittest::Harness<'_, RustGisApp>, command: &str) {
    h.state_mut().ui.command_search = Some(command.into());
    for _ in 0..3 {
        h.step();
    }
    h.key_press(egui::Key::Enter);
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().ui.command_search.is_none());
}

/// French legitimately gives Analysis and Analyze the same label. Their Browser headers must
/// toggle separately, and keep their open states when the interface language changes.
#[test]
fn browser_toolboxes_with_identical_translations_toggle_independently() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    use rustgis_ui_egui::i18n::{self, Lang};

    let fr = Lang::from_code("fr").unwrap();
    assert_eq!(i18n::tr(fr, "Analysis"), i18n::tr(fr, "Analyze"));
    let label = i18n::tr(fr, "Analysis");
    let mut h = harness();
    // Keep the second header visible while the first toolbox's groups are expanded.
    h.set_size(egui::vec2(1400.0, 2000.0));
    h.state_mut().run("ui.pane.catalog", json!(null)).unwrap();
    h.state_mut().run("ui.language", json!({"code": "fr"})).unwrap();
    h.run();

    let headers = |h: &egui_kittest::Harness<'_, RustGisApp>| {
        h.query_all_by_role_and_label(Role::DisclosureTriangle, label)
            .map(|n| (n.accesskit_node().id(), n.accesskit_node().data().is_expanded()))
            .collect::<Vec<_>>()
    };
    let initial = headers(&h);
    assert_eq!(initial.len(), 2, "both toolbox headers must be accessible");
    assert_ne!(initial[0].0, initial[1].0);
    assert_eq!((initial[0].1, initial[1].1), (Some(false), Some(false)));

    for (index, expected) in [(0, [true, false]), (1, [true, true]), (0, [false, true])] {
        h.query_all_by_role_and_label(Role::DisclosureTriangle, label).nth(index).unwrap().click();
        h.run();
        let actual = headers(&h);
        assert_eq!(actual.len(), 2);
        for i in 0..2 {
            assert_eq!(actual[i], (initial[i].0, Some(expected[i])), "click {index}, header {i}");
        }
    }

    h.state_mut().run("ui.language", json!({"code": "en"})).unwrap();
    h.run();
    for (index, name, expanded) in [(0, "Analysis", false), (1, "Analyze", true)] {
        let header = h.get_by_role_and_label(Role::DisclosureTriangle, name).accesskit_node();
        assert_eq!((header.id(), header.data().is_expanded()), (initial[index].0, Some(expanded)));
    }
}

/// Duplicate names must not redirect a source write or discard to the first matching layer.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_edit_dialogs_target_numeric_ids_with_duplicate_names() {
    use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value, raster::Crs, source::gpkg};

    let dir = tempfile::tempdir().unwrap();
    let mut h = harness();
    for table in ["alpha", "beta"] {
        let path = dir.path().join(format!("{table}.gpkg"));
        let mut data = Dataset::new(table, GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        for x in [0.0, 1.0] {
            data.push(Some(Geometry::Point(Coord::new(x, 0.0))), vec![Value::Text("original".into())]);
        }
        gpkg::write_in(&data, &path, Crs::LonLat).unwrap();
        let loaded = h.state_mut().run("gpkg.addLayer", json!({"path": path, "table": table})).unwrap();
        h.state_mut().run("layer.rename", json!({"layer": loaded["layer"], "name": "Duplicate"})).unwrap();
    }
    let ids: Vec<_> = h.state().session.map().layers.iter().filter(|l| l.gpkg.is_some()).map(|l| l.id).collect();
    let (upper, lower) = (ids[0], ids[1]);
    let source = |h: &egui_kittest::Harness<'_, RustGisApp>, id| {
        let edit = h.state().session.map().layer(id).unwrap().gpkg.as_ref().unwrap();
        (std::path::PathBuf::from(&edit.path), edit.table.clone())
    };
    let (upper_path, upper_table) = source(&h, upper);
    let (lower_path, lower_table) = source(&h, lower);
    let stored = |path: &std::path::Path, table: &str| {
        gpkg::edit::EditTable::open(path, table).unwrap().read_editable(100).unwrap().features[0].attrs[0].clone()
    };
    let pending = |h: &mut egui_kittest::Harness<'_, RustGisApp>, id| {
        h.state_mut().run("gpkg.pendingEdits", json!({"layer": id})).unwrap()["updates"].as_u64().unwrap()
    };
    let choose = |h: &mut egui_kittest::Harness<'_, RustGisApp>, from, to| {
        let from_label = format!("Duplicate (#{from})");
        h.query_all_by_role(egui::accesskit::Role::ComboBox).find(|n| n.value().as_deref() == Some(from_label.as_str())).unwrap().click();
        h.run_steps(2);
        h.get_by_label(&format!("Duplicate (#{to})")).click();
        h.run_steps(2);
        assert_eq!(h.state().dialogs.source_layer, Some(to));
    };
    let shown_count = |h: &egui_kittest::Harness<'_, RustGisApp>, count: &str| {
        let label = h.get_by_label("Changed rows").rect();
        assert!(
            h.query_all_by_label(count).any(|n| n.rect().left() > label.right() && (n.rect().center().y - label.center().y).abs() < 3.0),
            "the Changed rows value must display {count}"
        );
    };
    h.state_mut().run("edit.enable", json!({"on": true})).unwrap();
    h.state_mut().run("edit.setValue", json!({"layer": upper, "row": 0, "field": "name", "value": "upper pending"})).unwrap();
    for row in [0, 1] {
        h.state_mut().run("edit.setValue", json!({"layer": lower, "row": row, "field": "name", "value": "lower saved"})).unwrap();
    }
    h.state_mut().run("layer.select", json!({"layer": lower})).unwrap();
    h.state_mut().run("ui.dialog", json!({"name": "gpkgSave"})).unwrap();
    h.run_steps(3);
    assert_eq!(h.state().dialogs.source_layer, Some(lower), "the lower duplicate is active");
    h.get_by_label(&lower_table);
    assert_eq!(h.state().dialogs.list[2], "2");
    shown_count(&h, "2");
    choose(&mut h, lower, upper);
    h.get_by_label(&upper_table);
    assert_eq!(h.state().dialogs.list[2], "1", "same display name must still invalidate counts");
    shown_count(&h, "1");
    choose(&mut h, upper, lower);
    h.get_by_label(&lower_table);
    assert_eq!(h.state().dialogs.list[2], "2");
    shown_count(&h, "2");
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Save").click();
    h.run_steps(3);
    assert_eq!(h.state().dialogs.open, None, "{:?}", h.state().dialogs.error);
    assert_eq!(pending(&mut h, lower), 0);
    assert_eq!(pending(&mut h, upper), 1);
    assert_eq!(stored(&lower_path, &lower_table), Value::Text("lower saved".into()));
    assert_eq!(stored(&upper_path, &upper_table), Value::Text("original".into()));

    h.state_mut().run("edit.setValue", json!({"layer": lower, "row": 0, "field": "name", "value": "lower discarded"})).unwrap();
    h.state_mut().run("ui.dialog", json!({"name": "gpkgDiscard"})).unwrap();
    h.run_steps(3);
    assert_eq!(h.state().dialogs.source_layer, Some(lower));
    h.get_by_label(&lower_table);
    choose(&mut h, lower, upper);
    h.get_by_label(&upper_table);
    choose(&mut h, upper, lower);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Discard").click();
    h.run_steps(3);
    assert_eq!(h.state().dialogs.open, None, "{:?}", h.state().dialogs.error);
    assert_eq!(pending(&mut h, lower), 0);
    assert_eq!(pending(&mut h, upper), 1);
    assert_eq!(h.state().session.map().layer(lower).unwrap().dataset.features[0].attrs[0], Value::Text("lower saved".into()));
    assert_eq!(h.state().session.map().layer(upper).unwrap().dataset.features[0].attrs[0], Value::Text("upper pending".into()));
    assert_eq!(stored(&lower_path, &lower_table), Value::Text("lower saved".into()));
    assert_eq!(stored(&upper_path, &upper_table), Value::Text("original".into()));

    // Losing the target must never fall back to the active layer or a same-name layer.
    for (dialog, button) in [("gpkgSave", "Save"), ("gpkgDiscard", "Discard")] {
        for target in [None, Some(u32::MAX)] {
            h.state_mut().run("ui.dialog", json!({"name": dialog})).unwrap();
            h.state_mut().dialogs.source_layer = target;
            h.run_steps(3);
            assert!(h.state().dialogs.list.is_empty());
            h.get_by_role_and_label(egui::accesskit::Role::Button, button).click();
            h.run_steps(3);
            assert_eq!(h.state().dialogs.open, Some(dialog));
            assert!(h.state().dialogs.error.is_some());
            assert_eq!(pending(&mut h, upper), 1);
            assert_eq!(pending(&mut h, lower), 0);
            assert_eq!(stored(&upper_path, &upper_table), Value::Text("original".into()));
        }
    }
    h.state_mut().run("layer.select", json!({"layer": "Countries"})).unwrap();
    h.state_mut().run("ui.dialog", json!({"name": "gpkgSave"})).unwrap();
    assert_eq!(h.state().dialogs.source_layer, Some(upper), "a non-editable active layer falls back to the first editable ID");
}

#[cfg(not(target_arch = "wasm32"))]
fn write_dialog_gpkg(path: &std::path::Path) {
    use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value, raster::Crs, source::gpkg};
    let mut data = Dataset::new("roads", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    for x in [0.0, 1.0, 2.0] {
        data.push(Some(Geometry::Point(Coord::new(x, 20.0))), vec![Value::Text("original".into())]);
    }
    gpkg::write_in(&data, path, Crs::LonLat).unwrap();
}

/// Undo rewinds map-local IDs, not a dialog's ownership of a particular live layer.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_edit_dialogs_refuse_reused_layer_ids() {
    use rustgis_engine::data::{Value, source::gpkg::edit::EditTable};

    for same_source in [false, true] {
        for intervening_frame in [false, true] {
            for (dialog, button) in [("gpkgSave", "Save"), ("gpkgDiscard", "Discard")] {
                let dir = tempfile::tempdir().unwrap();
                let a = dir.path().join("alias-a.gpkg");
                let b = dir.path().join("alias-b.gpkg");
                write_dialog_gpkg(&a);
                write_dialog_gpkg(&b);
                let mut h = harness();
                h.state_mut().run("project.new", json!({})).unwrap();
                h.state_mut().run("edit.enable", json!({"on": true})).unwrap();
                let id = h.state_mut().run("gpkg.addLayer", json!({"path": a, "table": "roads", "name": "R"})).unwrap()["layer"]
                    .as_u64()
                    .unwrap() as u32;
                assert_eq!(id, 1);
                let instance = h.state().session.map().layer(id).unwrap().instance_id();
                h.state_mut().run("ui.dialog", json!({"name": dialog})).unwrap();
                h.run_steps(3);
                assert_eq!(h.state().dialogs.list[4], a.to_string_lossy());
                assert_eq!(h.state().dialogs.source_instance, Some(instance));

                h.state_mut().run("edit.undo", json!({})).unwrap();
                assert!(h.state().session.map().layer(id).is_none());
                let replacement = if same_source { &a } else { &b };
                let other_id =
                    h.state_mut().run("gpkg.addLayer", json!({"path": replacement, "table": "roads", "name": "R"})).unwrap()["layer"]
                        .as_u64()
                        .unwrap() as u32;
                assert_eq!(other_id, id);
                let other_instance = h.state().session.map().layer(id).unwrap().instance_id();
                assert_ne!(other_instance, instance);
                h.state_mut().run("edit.setValue", json!({"layer": id, "row": 0, "field": "name", "value": "wrong source saved"})).unwrap();
                if intervening_frame {
                    h.run_steps(3);
                    assert!(h.state().dialogs.list.is_empty(), "a replacement must not inherit the old source preview");
                }
                // With no intervening frame this clicks the original rendered confirmation.
                h.get_by_role_and_label(egui::accesskit::Role::Button, button).click();
                h.run_steps(3);
                assert_eq!(h.state().dialogs.open, Some(dialog));
                assert!(h.state().dialogs.error.is_some());
                assert_eq!(h.state().dialogs.source_instance, Some(instance), "rendering must never adopt the replacement");
                assert!(h.state().dialogs.list.is_empty());
                assert_eq!(
                    h.state().session.map().layer(id).unwrap().dataset.features[0].attrs[0],
                    Value::Text("wrong source saved".into()),
                    "Discard must leave the replacement's pending edit intact"
                );
                assert_eq!(h.state_mut().run("gpkg.pendingEdits", json!({"layer": id})).unwrap()["updates"], 1);
                for path in [&a, &b] {
                    let stored = EditTable::open(path, "roads").unwrap().read_editable(10).unwrap();
                    assert_eq!(
                        stored.features[0].attrs[0],
                        Value::Text("original".into()),
                        "{button}: same_source={same_source}, intervening_frame={intervening_frame}, {path:?}"
                    );
                }
                h.state_mut().run("ui.dialog", json!({"name": dialog})).unwrap();
                h.run_steps(3);
                assert_eq!(h.state().dialogs.source_instance, Some(other_instance));
                assert_eq!(h.state().dialogs.list[4], replacement.to_string_lossy());
                assert_eq!(h.state().dialogs.list[2], "1");
                assert!(h.state().dialogs.error.is_none());
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_edit_dialog_counts_follow_edits_and_surviving_undo_snapshots() {
    use rustgis_engine::data::{Value, source::gpkg::edit::EditTable};

    for (dialog, button) in [("gpkgSave", "Save"), ("gpkgDiscard", "Discard")] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live-counts.gpkg");
        write_dialog_gpkg(&path);
        let mut h = harness();
        h.state_mut().run("project.new", json!({})).unwrap();
        h.state_mut().run("edit.enable", json!({"on": true})).unwrap();
        let id = h.state_mut().run("gpkg.addLayer", json!({"path": path, "table": "roads"})).unwrap()["layer"].as_u64().unwrap() as u32;
        let instance = h.state().session.map().layer(id).unwrap().instance_id();
        h.state_mut().run("ui.dialog", json!({"name": dialog})).unwrap();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.list[2], "0");
        for row in [0, 1] {
            h.state_mut().run("edit.setValue", json!({"layer": id, "row": row, "field": "name", "value": "pending"})).unwrap();
            h.run_steps(3);
            assert_eq!(h.state().dialogs.list[2], (row + 1).to_string(), "open counts follow subsequent edits");
        }
        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.list[2], "1");
        assert_eq!(h.state().session.map().layer(id).unwrap().instance_id(), instance);
        assert!(h.state().dialogs.error.is_none());
        h.state_mut().run("edit.redo", json!({})).unwrap();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.list[2], "2");
        assert_eq!(h.state().session.map().layer(id).unwrap().instance_id(), instance);
        assert!(h.state().dialogs.error.is_none());
        let revision = h.state().session.revision;
        h.run_steps(3);
        assert_eq!(h.state().session.revision, revision, "pendingEdits must not invalidate its own count cache");
        // Undoing the layer's addition makes the target unavailable; Redo restores the same
        // instance, and the stale refusal must go with it rather than sit beside valid counts.
        for _ in 0..3 {
            h.state_mut().run("edit.undo", json!({})).unwrap();
        }
        h.run_steps(3);
        assert!(h.state().dialogs.error.as_deref().is_some_and(|e| e.contains("no longer available")), "{:?}", h.state().dialogs.error);
        for _ in 0..3 {
            h.state_mut().run("edit.redo", json!({})).unwrap();
        }
        h.run_steps(3);
        assert_eq!(h.state().session.map().layer(id).unwrap().instance_id(), instance);
        assert_eq!(h.state().dialogs.error, None, "the restored target's stale refusal must clear");
        assert_eq!(h.state().dialogs.list[2], "2");

        h.get_by_role_and_label(egui::accesskit::Role::Button, "Cancel").click();
        h.run_steps(3);
        h.state_mut().run("ui.dialog", json!({"name": dialog})).unwrap();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.list[2], "2", "reopening counts the current state");
        h.get_by_role_and_label(egui::accesskit::Role::Button, button).click();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.open, None, "{:?}", h.state().dialogs.error);
        let expected = Value::Text(if button == "Save" { "pending" } else { "original" }.into());
        let stored = EditTable::open(&path, "roads").unwrap().read_editable(10).unwrap();
        for row in [0, 1] {
            assert_eq!(stored.features[row].attrs[0], expected);
            assert_eq!(h.state().session.map().layer(id).unwrap().dataset.features[row].attrs[0], expected);
        }
        assert_eq!(h.state_mut().run("gpkg.pendingEdits", json!({"layer": id})).unwrap()["updates"], 0);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_edit_dialogs_refuse_map_and_project_identity_changes() {
    use rustgis_engine::data::{Value, source::gpkg::edit::EditTable};
    for project_switch in [false, true] {
        for (dialog, button) in [("gpkgSave", "Save"), ("gpkgDiscard", "Discard")] {
            let dir = tempfile::tempdir().unwrap();
            let a = dir.path().join("a.gpkg");
            let b = dir.path().join("b.gpkg");
            write_dialog_gpkg(&a);
            write_dialog_gpkg(&b);
            let mut h = harness();
            h.state_mut().run("map.new", json!({"name": "Editable A"})).unwrap();
            let id = h.state_mut().run("gpkg.addLayer", json!({"path": a, "table": "roads", "name": "R"})).unwrap()["layer"]
                .as_u64()
                .unwrap() as u32;
            h.state_mut().run("edit.enable", json!({"on": true})).unwrap();
            h.state_mut().run("edit.setValue", json!({"layer": id, "row": 0, "field": "name", "value": "A pending"})).unwrap();
            let project = dir.path().join("other.rgis");
            if project_switch {
                // Same map index, map name and layer ID: only the opened-project generation differs.
                let mut other = h.state().session.project.clone();
                let index = other.active_map;
                let layer = other.maps[index].layer_mut(id).unwrap();
                layer.gpkg.as_mut().unwrap().path = b.to_string_lossy().into_owned();
                layer.dataset.features.set_value(0, 0, Value::Text("B pending".into()));
                let mut session = rustgis_engine::Session::new(other);
                session.run("project.saveAs", &json!({"path": project})).unwrap();
            } else {
                h.state_mut().run("map.new", json!({"name": "Editable B"})).unwrap();
                let other_id = h.state_mut().run("gpkg.addLayer", json!({"path": b, "table": "roads", "name": "R"})).unwrap()["layer"]
                    .as_u64()
                    .unwrap() as u32;
                assert_eq!(id, other_id, "layer IDs collide across maps");
                h.state_mut().run("edit.enable", json!({"on": true})).unwrap();
                h.state_mut().run("edit.setValue", json!({"layer": id, "row": 0, "field": "name", "value": "B pending"})).unwrap();
                h.state_mut().run("map.activate", json!({"name": "Editable A"})).unwrap();
            }
            h.state_mut().run("ui.dialog", json!({"name": dialog})).unwrap();
            h.run_steps(3);
            assert_eq!(h.state().dialogs.list[4], a.to_string_lossy());
            if project_switch {
                h.state_mut().run("project.open", json!({"path": project})).unwrap();
            } else {
                h.state_mut().run("map.activate", json!({"name": "Editable B"})).unwrap();
            }
            h.run_steps(3);
            assert!(h.state().dialogs.list.is_empty(), "the old source preview must disappear");
            h.get_by_role_and_label(egui::accesskit::Role::Button, button).click();
            h.run_steps(3);
            assert_eq!(h.state().dialogs.open, Some(dialog));
            assert!(h.state().dialogs.error.is_some());
            assert_eq!(h.state().session.map().layer(id).unwrap().dataset.features[0].attrs[0], Value::Text("B pending".into()));
            assert_eq!(h.state_mut().run("gpkg.pendingEdits", json!({"layer": id})).unwrap()["updates"], 1);
            for path in [&a, &b] {
                let stored = EditTable::open(path, "roads").unwrap().read_editable(10).unwrap();
                assert_eq!(stored.features[0].attrs[0], Value::Text("original".into()), "{project_switch}: {button}: {path:?}");
            }
            h.state_mut().run("ui.dialog", json!({"name": dialog})).unwrap();
            h.run_steps(3);
            assert_eq!(h.state().dialogs.list[4], b.to_string_lossy(), "reopening targets the current owner");
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_load_dialog_rejects_fractional_row_limits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rows.gpkg");
    write_dialog_gpkg(&path);
    let mut h = harness();
    h.state_mut().run("ui.dialog", json!({"name": "gpkgAddLayer"})).unwrap();
    h.state_mut().dialogs.a = path.to_string_lossy().into_owned();
    h.state_mut().dialogs.c = "roads".into();
    for input in ["1.5", "0.5", "-1", "1,5", "1,,000", "12,34"] {
        h.state_mut().dialogs.e = input.into();
        h.run_steps(3);
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Load").click();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.open, Some("gpkgAddLayer"));
        assert!(h.state().dialogs.error.is_some());
        assert!(h.state().session.map().layers.iter().all(|l| l.gpkg.is_none()));
    }
    h.state_mut().dialogs.e = "1".into();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Load").click();
    h.run_steps(3);
    assert_eq!(h.state().dialogs.open, None, "{:?}", h.state().dialogs.error);
    let layer = h.state().session.map().layers.iter().find(|l| l.gpkg.is_some()).unwrap();
    assert_eq!(layer.dataset.features.len(), 1);
    assert_eq!(
        layer.dataset.features[0].geometry,
        Some(rustgis_engine::data::Geometry::Point(rustgis_engine::data::Coord::new(0.0, 20.0)))
    );
    h.state_mut().run("ui.dialog", json!({"name": "gpkgAddLayer"})).unwrap();
    h.state_mut().dialogs.a = path.to_string_lossy().into_owned();
    h.state_mut().dialogs.c = "roads".into();
    h.state_mut().dialogs.e = "1,000".into();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Load").click();
    h.run_steps(3);
    assert_eq!(h.state().dialogs.open, None, "{:?}", h.state().dialogs.error);
    let layer = h.state().session.map().layers.iter().find(|l| l.gpkg.is_some()).unwrap();
    assert_eq!(layer.dataset.features.len(), 3, "valid thousands grouping must still load all available rows");
}

/// Both No Fill controls preserve unique-value styling and undo, and stay hidden for points.
#[test]
fn polygon_no_fill_is_reachable_from_the_pane_and_the_ribbon() {
    for pane in [true, false] {
        let mut h = harness();
        h.state_mut().run("layer.select", json!({"layer": "Countries"})).unwrap();
        h.state_mut().run("layer.symbology", json!({"type": "unique", "field": "continent"})).unwrap();
        h.state_mut().run("layer.outline", json!({"color": "#2E6B4F", "width": 2})).unwrap();
        let symbol =
            |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer_by_name("Countries").unwrap().renderer.base_symbol();
        let before = symbol(&h);
        if pane {
            h.state_mut().run("ui.pane.symbology", json!(null)).unwrap();
        } else {
            h.state_mut().ui.tab = "Style".into();
        }
        h.run_steps(6);
        h.get_by_label("No Fill").click();
        h.run_steps(3);
        let after = symbol(&h);
        assert_eq!(after.fill.a(), 0);
        assert_eq!(after.stroke, before.stroke);
        assert_eq!(after.stroke_width, before.stroke_width);
        assert_eq!(h.state().session.map().layer_by_name("Countries").unwrap().renderer.kind_label(), "Unique Values");
        h.state_mut().run("edit.undo", json!(null)).unwrap();
        assert_eq!(symbol(&h), before);
        h.state_mut().run("layer.select", json!({"layer": "Cities"})).unwrap();
        h.run_steps(3);
        assert!(h.query_by_label("No Fill").is_none(), "points must keep their fill");
    }
}

#[test]
fn command_search_adds_tiles_only_after_valid_dialog_submission() {
    let mut h = harness();
    search_layer_command(&mut h, "map.addTiles");
    assert_eq!(h.state().dialogs.open, Some("addTiles"));
    assert!(h.state().session.map().tiles.is_empty());
    assert!(h.state().dialogs.error.is_none(), "opening the dialog must not submit it");
    h.get_by_label("Add").click();
    h.step();
    assert_eq!(h.state().dialogs.open, Some("addTiles"));
    assert!(h.state().dialogs.error.is_some());
    assert!(h.state().session.map().tiles.is_empty());
    h.state_mut().dialogs.text = "https://example.com/{z}/{x}/{y}.png".into();
    h.state_mut().dialogs.a = "My tiles".into();
    h.step();
    h.get_by_label("Add").click();
    h.step();
    let tiles = &h.state().session.map().tiles;
    assert_eq!(tiles.len(), 1);
    assert_eq!(tiles[0].name, "My tiles");
    assert_eq!(tiles[0].url, "https://example.com/{z}/{x}/{y}.png");
    assert_eq!(h.state().dialogs.open, None);
}

#[test]
fn command_search_basemap_gallery_selects_and_can_open_tile_dialog() {
    let mut h = harness();
    search_layer_command(&mut h, "map.basemap");
    h.get_by_label("Midnight").click();
    h.step();
    assert_eq!(h.state().session.map().basemap.code(), "midnight");
    assert_eq!(h.state().dialogs.open, None);
    search_layer_command(&mut h, "map.basemap");
    let pos = h.get_by_label("Web Basemaps").rect().center();
    h.event(egui::Event::PointerMoved(pos));
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -800.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Wheel,
    });
    for _ in 0..6 {
        h.step();
    }
    h.get_by_label("Add Tile Layer…").click();
    h.step();
    assert_eq!(h.state().dialogs.open, Some("addTiles"), "the gallery must not close the new dialog");
    for _ in 0..3 {
        h.step();
    }
    h.get_by_label("Cancel").click();
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(h.state().dialogs.open, None);
    assert_eq!(h.state().session.map().basemap.code(), "midnight");
    assert!(h.state().session.map().tiles.is_empty());
}

#[test]
fn command_search_celestial_body_opens_body_picker() {
    let mut h = harness();
    search_layer_command(&mut h, "map.body");
    assert_eq!(h.state().dialogs.open, Some("body"));
    assert!(h.state().session.map().body().is_earth(), "opening the picker must not change the body");
    h.get_by_label("Moon").click();
    h.step();
    assert_eq!(h.state().session.map().body().id, "moon");
    assert_eq!(h.state().dialogs.open, None);
}

#[test]
fn command_search_adds_sample_template_and_encoded_polyline_layers() {
    let mut h = harness();
    h.state_mut().run("project.new", json!(null)).unwrap();
    search_layer_command(&mut h, "layer.addSample");
    h.get_by_label("Major Lakes").click();
    h.step();
    assert!(h.state().session.map().layer_by_name("Lakes").is_some());
    assert_eq!(h.state().dialogs.open, None);
    search_layer_command(&mut h, "layer.template");
    h.get_by_label("Points").click();
    h.step();
    let points = h.state().session.active_layer.and_then(|id| h.state().session.map().layer(id)).unwrap();
    assert_eq!(points.geometry_type(), rustgis_ui_egui::rustgis_engine::data::GeometryType::Point);
    assert_eq!(h.state().dialogs.open, None);
    search_layer_command(&mut h, "layer.addEncodedPolyline");
    h.state_mut().dialogs.text = "_p~iF~ps|U_ulLnnqC_mqNvxq`@".into();
    h.state_mut().dialogs.a = "Route".into();
    h.step();
    h.get_by_label("Add").click();
    h.step();
    let route = h.state().session.map().layer_by_name("Route").unwrap();
    let min_x = route.dataset.features[0].geometry.as_ref().unwrap().extent().min_x;
    assert!((min_x - -126.453).abs() < 1e-9, "{min_x}");
    assert_eq!(h.state().dialogs.open, None);
}

#[test]
fn command_search_collects_rename_and_field_inputs_before_changing_layer() {
    let mut h = harness();
    let id = h.state().session.active_layer.unwrap();
    let old_name = h.state().session.map().layer(id).unwrap().name.clone();
    search_layer_command(&mut h, "layer.rename");
    assert_eq!(h.state().session.map().layer(id).unwrap().name, old_name);
    h.state_mut().dialogs.text = "Renamed countries".into();
    h.step();
    h.get_by_label("Cancel").click();
    h.step();
    assert_eq!(h.state().session.map().layer(id).unwrap().name, old_name);
    search_layer_command(&mut h, "layer.rename");
    h.state_mut().dialogs.text = "Renamed countries".into();
    h.step();
    h.get_by_label("Rename").click();
    h.step();
    assert_eq!(h.state().session.map().layer(id).unwrap().name, "Renamed countries");
    search_layer_command(&mut h, "edit.addField");
    assert!(!h.state().session.map().layer(id).unwrap().dataset.fields.iter().any(|f| f.name == "score"));
    h.state_mut().dialogs.a = "score".into();
    h.step();
    h.get_by_label("Add").click();
    h.step();
    assert!(h.state().session.map().layer(id).unwrap().dataset.fields.iter().any(|f| f.name == "score"));
    assert_eq!(h.state().dialogs.open, None);
}

#[test]
fn command_search_required_inputs_without_routes_do_not_execute() {
    let mut h = harness();
    for command in ["map.goToLink", "group.move"] {
        let mark = h.state().session.notice_mark();
        h.state_mut().ui.command_search = Some(command.into());
        for _ in 0..3 {
            h.step();
        }
        h.key_press(egui::Key::Enter);
        h.step();
        assert!(h.state().ui.command_search.is_some(), "{command} must not run without input");
        assert!(h.state().session.notices_since(mark).is_empty(), "{command} must not fail into a toast");
        h.key_press(egui::Key::Escape);
        h.step();
    }
}

#[test]
fn command_search_workflow_collects_inputs_before_georeferencing() {
    let mut h = harness();
    let grid = "bmNvbHMgMgpucm93cyAyCnhsbGNvcm5lciAwCnlsbGNvcm5lciAwCmNlbGxzaXplIDEKTk9EQVRBX3ZhbHVlIC05OTk5CjEgMgozIDQK";
    let result = h.state_mut().run("layer.addDataBytes", json!({"fileName":"grid.asc", "data":grid})).unwrap();
    let id = result["layer"].as_u64().unwrap() as u32;
    let before = h.state().session.map().layer(id).unwrap().extent();
    search_layer_command(&mut h, "raster.georeference");
    assert_eq!(h.state().ui.right, Some(rustgis_ui_egui::RightPane::Workflows));
    assert_eq!(h.state().session.map().layer(id).unwrap().extent(), before);
    h.get_by_label("Fit To Map View").click();
    h.step();
    assert!(h.state().workflow.error.is_none(), "{:?}", h.state().workflow.error);
    assert_ne!(h.state().session.map().layer(id).unwrap().extent(), before);
    // Opening the same workflow again must keep it visible, not toggle its pane closed.
    search_layer_command(&mut h, "raster.georeference");
    assert_eq!(h.state().ui.right, Some(rustgis_ui_egui::RightPane::Workflows));
    search_layer_command(&mut h, "Classification Wizard");
    assert_eq!(h.state().workflow.section, "classify");
    assert_eq!(h.state().ui.right, Some(rustgis_ui_egui::RightPane::Workflows));
    // A section id matches no command row, so the workflow's own hit must stay listed.
    search_layer_command(&mut h, "deeplearning");
    assert_eq!(h.state().workflow.section, "deepLearning");
    assert_eq!(h.state().ui.right, Some(rustgis_ui_egui::RightPane::Workflows));
}

/// The Georeference table's rows for control points typed one per line: column row x y.
fn rows(text: &str) -> Vec<(bool, [String; 4])> {
    text.lines()
        .map(|l| {
            let mut c = l.split_whitespace().map(String::from);
            (true, std::array::from_fn(|_| c.next().unwrap_or_default()))
        })
        .collect()
}

/// Steps until the Georeference pane shows the fit it made by itself of the points as they are, by `transform`'s name (the
/// settle time passes with the frames; with the reads made on a thread the answer lands in a later one).
fn fit_shown(h: &mut egui_kittest::Harness<'_, RustGisApp>, transform: &str) {
    let text = format!("{transform}: RMSE");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while h.query_by_label_contains(&text).is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "the pane never showed {text}: {:?} {:?}",
            h.state().workflow.error,
            h.state().workflow.result
        );
        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: the worker lands in a later frame, bounded by the deadline above
        // The clock is moved by hand: a test that set it leaves it where it was.
        h.input_mut().time = Some(h.ctx.input(|i| i.time) + 0.25);
        h.step();
    }
    // The frame after the one it landed in draws the table's column with it.
    h.step();
}

/// #4714: with the read made on a thread, as the desktop app does (the harness reads here and now otherwise),
/// the pane's own fit and Apply land as the thread finishes: the pane shows the fit, and the new layer is added once.
#[test]
fn georeference_lands_from_a_thread_of_its_own() {
    let mut h = harness();
    let grid = "bmNvbHMgMgpucm93cyAyCnhsbGNvcm5lciAwCnlsbGNvcm5lciAwCmNlbGxzaXplIDEKTk9EQVRBX3ZhbHVlIC05OTk5CjEgMgozIDQK";
    h.state_mut().run("layer.addDataBytes", json!({"fileName":"grid.asc", "data":grid})).unwrap();
    search_layer_command(&mut h, "raster.georeference");
    // The layer is added; from here the reads are made on a thread, as the desktop app makes them.
    h.state_mut().reads_off_frame = true;
    h.state_mut().workflow.georef =
        [("0", "0", "10", "50"), ("2", "0", "10.02", "50"), ("0", "2", "10", "49.98"), ("2", "2", "10.021", "49.979")]
            .map(|(c, r, x, y)| (true, [c, r, x, y].map(String::from)))
            .to_vec();
    h.state_mut().workflow.transform = "Affine".into();
    h.step();
    // Steps until `done`, with a deadline: the thread lands in a later frame, however long the runner takes.
    let wait = |h: &mut egui_kittest::Harness<'_, RustGisApp>, done: &dyn Fn(&RustGisApp) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !done(h.state()) {
            assert!(std::time::Instant::now() < deadline, "nothing landed: {:?} {:?}", h.state().workflow.result, h.state().workflow.error);
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: polling for the worker's landing, bounded by the deadline above
            h.step();
        }
    };
    fit_shown(&mut h, "affine");
    assert!(h.state().workflow.error.is_none(), "{:?}", h.state().workflow.error);
    let layers = h.state().session.map().layers.len();
    h.get_by_label("Apply Control Points").click();
    h.step();
    wait(&mut h, &|app| app.session.map().layers.len() > layers);
    assert!(h.state().workflow.error.is_none(), "{:?}", h.state().workflow.error);
    assert_eq!(h.state().session.map().layers.len(), layers + 1, "one layer is added");
    assert!(h.state().session.map().layer_by_name("grid georeferenced").is_some());
}

/// Apply on a scan with no coordinates fits its own layer and keeps its file and the fit, as a thread of its
/// own lands it: no layer is added, and the layer keeps the control points it was fitted to.
#[test]
fn georeference_on_a_scan_fits_its_own_layer_and_keeps_the_fit() {
    let mut h = harness();
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAIAAAAmkwkpAAAAKUlEQVR4nA3HMQEAAAzCMN56QliFIXDLlyQ0GBaS0mJZP1JR5md0ODYO7WQL0VzUdpAAAAAASUVORK5CYII=";
    h.state_mut().run("layer.addDataBytes", json!({"fileName":"plate.png", "data":png})).unwrap();
    search_layer_command(&mut h, "raster.georeference");
    h.state_mut().reads_off_frame = true;
    h.state_mut().workflow.georef =
        [("0", "0", "10", "50"), ("4", "0", "10.04", "50"), ("0", "4", "10", "49.96"), ("4", "4", "10.04", "49.96")]
            .map(|(c, r, x, y)| (true, [c, r, x, y].map(String::from)))
            .to_vec();
    h.state_mut().workflow.transform = "Affine".into();
    h.step();
    fit_shown(&mut h, "affine");
    let layers = h.state().session.map().layers.len();
    h.get_by_label("Apply Control Points").click();
    h.step();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let fitted =
        |app: &RustGisApp| app.session.map().layer_by_name("plate").and_then(|l| l.raster.as_ref()).is_some_and(|r| r.georef.is_some());
    while !fitted(h.state()) {
        assert!(std::time::Instant::now() < deadline, "nothing landed: {:?} {:?}", h.state().workflow.result, h.state().workflow.error);
        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: polling for the worker's landing, bounded by the deadline above
        h.step();
    }
    assert!(h.state().workflow.error.is_none(), "{:?}", h.state().workflow.error);
    assert_eq!(h.state().session.map().layers.len(), layers, "no layer is added");
    assert!(h.state().session.map().layer_by_name("plate georeferenced").is_none());
    let raster = h.state().session.map().layer_by_name("plate").unwrap().raster.clone().unwrap();
    assert!(raster.preview_ok("test fixture").is_some_and(|d| d.georeferenced), "the layer draws the fit");
}

/// #5468: after Apply on a scan the pane holds the fit's residuals, and Generate Result makes the definitive layer
/// from the file while the scan layer stays fitted.
#[test]
fn generate_result_makes_the_definitive_layer_and_leaves_the_fitted_scan() {
    let mut h = harness();
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAIAAAAmkwkpAAAAKUlEQVR4nA3HMQEAAAzCMN56QliFIXDLlyQ0GBaS0mJZP1JR5md0ODYO7WQL0VzUdpAAAAAASUVORK5CYII=";
    h.state_mut().run("layer.addDataBytes", json!({"fileName":"plate.png", "data":png})).unwrap();
    search_layer_command(&mut h, "raster.georeference");
    h.state_mut().reads_off_frame = true;
    h.state_mut().workflow.georef =
        [("0", "0", "10", "50"), ("4", "0", "10.04", "50"), ("0", "4", "10", "49.96"), ("4", "4", "10.04", "49.96")]
            .map(|(c, r, x, y)| (true, [c, r, x, y].map(String::from)))
            .to_vec();
    h.state_mut().workflow.transform = "Affine".into();
    h.step();
    // The pane's own fit comes first: its answer moves the buttons.
    fit_shown(&mut h, "affine");
    let wait = |h: &mut egui_kittest::Harness<'_, RustGisApp>, done: &dyn Fn(&RustGisApp) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !done(h.state()) {
            assert!(std::time::Instant::now() < deadline, "nothing landed: {:?} {:?}", h.state().workflow.result, h.state().workflow.error);
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: polling for the worker's landing, bounded by the deadline above
            h.step();
        }
    };
    h.get_by_label("Apply Control Points").click();
    h.step();
    wait(&mut h, &|app| app.session.map().layer_by_name("plate").and_then(|l| l.raster.as_ref()).is_some_and(|r| r.georef.is_some()));
    assert!(
        h.state().workflow.result.as_ref().is_some_and(|r| r["residuals"].as_array().is_some_and(|a| a.len() == 4)),
        "Apply answers the residuals: {:?}",
        h.state().workflow.result
    );
    let layers = h.state().session.map().layers.len();
    h.get_by_label("Generate Result").click();
    h.step();
    wait(&mut h, &|app| app.session.map().layer_by_name("plate georeferenced").is_some());
    assert_eq!(h.state().session.map().layers.len(), layers + 1, "one layer is added");
    let scan = h.state().session.map().layer_by_name("plate").unwrap().raster.clone().unwrap();
    assert!(scan.georef.is_some(), "the scan stays fitted");
    assert!(
        h.state().workflow.result.as_ref().is_some_and(|r| r["residuals"].as_array().is_some_and(|a| a.len() == 4)),
        "the residuals stay beside the points after Generate Result: {:?}",
        h.state().workflow.result
    );
}

/// #4714: the residuals of a fit of the 1000 points the engine takes are laid out as the rows in view are, not a
/// row of three labels each for every point on every frame the result is shown.
#[test]
fn a_fit_of_a_thousand_points_lays_out_only_the_residual_rows_in_view() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut h = harness();
    let grid = "bmNvbHMgMgpucm93cyAyCnhsbGNvcm5lciAwCnlsbGNvcm5lciAwCmNlbGxzaXplIDEKTk9EQVRBX3ZhbHVlIC05OTk5CjEgMgozIDQK";
    h.state_mut().run("layer.addDataBytes", json!({"fileName":"grid.asc", "data":grid})).unwrap();
    search_layer_command(&mut h, "raster.georeference");
    h.step();
    let before = h.query_all_by_role(Role::Label).count();
    let residual = json!({"pixels": [0.1, 0.2], "map": [0.0001, 0.0002], "leaveOneOut": null});
    h.state_mut().workflow.result =
        Some(json!({"transform": "affine", "rmse": {"pixels": 0.2, "map": 0.0002}, "residuals": vec![residual; 1000]}));
    h.step();
    h.step();
    let labels = h.query_all_by_role(Role::Label).count() - before;
    assert!(labels < 3 * 40, "{labels} labels for 1000 residuals: only the rows in view are laid out");
}

/// #4714: a table of the 1000 points the engine takes lays out the rows in view, not every row: a frame that
/// laid out every box (four cells, a switch and a button a row) cost over 20 times a table of none.
#[test]
fn a_thousand_control_points_lay_out_only_the_rows_in_view() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut h = harness();
    let grid = "bmNvbHMgMgpucm93cyAyCnhsbGNvcm5lciAwCnlsbGNvcm5lciAwCmNlbGxzaXplIDEKTk9EQVRBX3ZhbHVlIC05OTk5CjEgMgozIDQK";
    h.state_mut().run("layer.addDataBytes", json!({"fileName":"grid.asc", "data":grid})).unwrap();
    search_layer_command(&mut h, "raster.georeference");
    h.step();
    let before = h.query_all_by_role(Role::TextInput).count();
    h.state_mut().workflow.georef = (0..1000).map(|i| (true, [i.to_string(), "1".into(), "10.5".into(), "50.25".into()])).collect();
    h.step();
    h.step();
    let boxes = h.query_all_by_role(Role::TextInput).count() - before;
    assert!((4..=4 * 12).contains(&boxes), "{boxes} cell boxes for 1000 points: only the rows in view are laid out");
    assert_eq!(h.state().workflow.georef.len(), 1000);
}

/// #4714: control points are entered in a table: a row is added, its cells typed, and it is taken away.
#[test]
fn georeference_points_are_typed_in_a_table() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut h = harness();
    let grid = "bmNvbHMgMgpucm93cyAyCnhsbGNvcm5lciAwCnlsbGNvcm5lciAwCmNlbGxzaXplIDEKTk9EQVRBX3ZhbHVlIC05OTk5CjEgMgozIDQK";
    h.state_mut().run("layer.addDataBytes", json!({"fileName":"grid.asc", "data":grid})).unwrap();
    search_layer_command(&mut h, "raster.georeference");
    h.step();
    assert!(h.state().workflow.georef.is_empty());
    assert!(h.query_by_label("No control points yet.").is_some());
    for _ in 0..2 {
        h.get_by_label("Add Row").click();
        h.step();
        h.step();
    }
    assert_eq!(h.state().workflow.georef.len(), 2);
    assert!(h.state().workflow.georef.iter().all(|r| r.0), "a new point is in use");
    for n in 1..=2 {
        assert_eq!(
            h.query_all_by_label(&format!("Use point {n}")).count(),
            1,
            "point {n}'s box is named for a screen reader, with its number"
        );
        assert_eq!(h.query_all_by_label(&format!("Remove point {n}")).count(), 1, "point {n}'s button is named, with its number");
    }
    // Each cell is named by the heading over it: two rows, two cells under each.
    for head in ["Column", "Row", "Lon", "Lat"] {
        assert_eq!(h.query_all_by_role_and_label(Role::TextInput, head).count(), 2, "the cells under {head} are named by it");
    }
    // None of the table's text boxes lacks a name.
    let unnamed = h.unnamed_widgets();
    assert!(unnamed.is_empty(), "each coordinate cell is named for a screen reader: {unnamed:?}");
    // The table's cells are the text boxes under its "Column" heading, in the dock under the map: wherever the other
    // boxes (search, filters) are, and however many rows there are.
    // (The headings are those of the points in degrees, the system this test types them in.)
    let cells = |h: &egui_kittest::Harness<'_, RustGisApp>| {
        ["Column", "Row", "Lon", "Lat"].into_iter().map(|head| h.query_all_by_role_and_label(Role::TextInput, head).count()).sum::<usize>()
    };
    assert_eq!(cells(&h), 8, "two rows of four");
    for (i, text) in ["0", "0", "10", "50", "2", "2", "10.02", "49.98"].into_iter().enumerate() {
        // Row by row, left to right: the cells named by a heading, in the order they are drawn.
        let mut named: Vec<_> =
            ["Column", "Row", "Lon", "Lat"].into_iter().flat_map(|head| h.query_all_by_role_and_label(Role::TextInput, head)).collect();
        named.sort_by(|a, b| (a.rect().top().round(), a.rect().left()).partial_cmp(&(b.rect().top().round(), b.rect().left())).unwrap());
        let cell = named.into_iter().nth(i).unwrap();
        cell.click();
        cell.type_text(text);
        h.step();
    }
    assert_eq!(h.state().workflow.georef[1].1, ["2", "2", "10.02", "49.98"].map(String::from));
    // Typed points are what Apply sends: shift and scale, which takes two.
    h.get_by_label("Apply Control Points").click();
    h.step();
    h.step();
    assert!(h.state().workflow.error.is_none(), "{:?}", h.state().workflow.error);
    // The first point is taken away: the one left is used.
    h.get_by_label("Remove point 1").click();
    h.step();
    h.step();
    assert_eq!(h.state().workflow.georef.len(), 1);
    assert_eq!(h.state().workflow.georef[0].1[0], "2");
}

/// #4800: a control point is picked on the image and then on the map, and the pane's own fit's residuals
/// show beside the points until the table changes.
#[test]
fn georeference_points_are_picked_on_the_image_and_the_map() {
    use rustgis_engine::geom::Coord;
    let mut h = harness();
    // Cells of one degree from (0, 0): longitude is the column, latitude 2 minus the row.
    let grid = "bmNvbHMgMgpucm93cyAyCnhsbGNvcm5lciAwCnlsbGNvcm5lciAwCmNlbGxzaXplIDEKTk9EQVRBX3ZhbHVlIC05OTk5CjEgMgozIDQK";
    h.state_mut().run("layer.addDataBytes", json!({"fileName":"grid.asc", "data":grid})).unwrap();
    search_layer_command(&mut h, "raster.georeference");
    h.step();
    let click = |h: &mut egui_kittest::Harness<'_, RustGisApp>, lon: f64, lat: f64| {
        h.state_mut().workflow.pick.as_mut().unwrap().points.push(Coord::new(lon, lat));
        h.step();
        h.step();
    };
    let pending = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().workflow.pick.as_ref().unwrap().points.len();
    h.get_by_label("Pick on Map").click();
    h.step();
    h.step();
    // Off the image, the first click is refused and the pick waits for another.
    click(&mut h, 5.0, 5.0);
    assert!(h.state().workflow.error.is_some());
    assert_eq!(pending(&h), 0);
    // A layer whose read failed says why.
    fn raster<'a>(h: &'a mut egui_kittest::Harness<'_, RustGisApp>) -> &'a mut rustgis_engine::map::raster::RasterLayer {
        h.state_mut().session.map_mut().layers.iter_mut().find_map(|l| l.raster.as_mut()).unwrap()
    }
    let pixels = raster(&mut h).data.take();
    raster(&mut h).error = Some("the file is gone".into());
    click(&mut h, 0.5, 1.75);
    assert_eq!(h.state().workflow.error.as_deref(), Some("the file is gone"));
    (raster(&mut h).data, raster(&mut h).error) = (pixels, None);
    // A layer read at every second pixel: the column and row are the file's.
    let held = raster(&mut h).preview_ok("test fixture").cloned().unwrap();
    raster(&mut h).data =
        Some(rustgis_engine::data::raster::LayerPixels::new(std::sync::Arc::new((*held).clone().read_at_step(2, (4, 4)))));
    click(&mut h, 0.5, 1.75);
    click(&mut h, 10.0, 50.0);
    assert_eq!(h.state_mut().workflow.georef.pop().unwrap().1, ["1", "0.5", "10.0000000", "50.0000000"].map(String::from));
    click(&mut h, 0.5, 1.75);
    assert_eq!(pending(&h), 1);
    // A reload between the two clicks drops the image point, also onto the same grid (#5164).
    let copy = (*raster(&mut h).preview_ok("test fixture").cloned().unwrap()).clone();
    raster(&mut h).data = Some(rustgis_engine::data::raster::LayerPixels::new(std::sync::Arc::new(copy)));
    h.step();
    h.step();
    assert_eq!(pending(&h), 0);
    // And onto another grid.
    click(&mut h, 0.5, 1.75);
    assert_eq!(pending(&h), 1);
    raster(&mut h).data = Some(rustgis_engine::data::raster::LayerPixels::new(held));
    h.step();
    h.step();
    assert_eq!(pending(&h), 0);
    // On it, then anywhere on the map: a row.
    click(&mut h, 0.5, 1.75);
    assert!(h.state().workflow.error.is_none());
    assert!(h.state().workflow.georef.is_empty());
    click(&mut h, 10.0, 50.0);
    assert_eq!(h.state().workflow.georef, vec![(true, ["0.5", "0.25", "10.0000000", "50.0000000"].map(String::from))]);
    assert_eq!(pending(&h), 0, "picking goes on");
    // Another layer drops the image point that was waiting. (With points typed the combo asks first, and the
    // points keep their layer; here none are, so the pick is the layer.)
    click(&mut h, 0.5, 1.75);
    h.state_mut().workflow.georef.clear();
    h.state_mut().run("layer.addDataBytes", json!({"fileName":"other.asc", "data":grid})).unwrap();
    h.state_mut().workflow.layer = "other".into();
    h.step();
    h.step();
    assert_eq!(pending(&h), 0);
    assert!(h.state().workflow.error.as_deref().is_some_and(|e| e.contains("dropped")));
    // So does another map, even with a layer of the same name.
    click(&mut h, 0.5, 1.75);
    assert_eq!(pending(&h), 1);
    h.state_mut().run("map.new", json!({"name": "Other Map"})).unwrap();
    h.state_mut().run("layer.addDataBytes", json!({"fileName":"other.asc", "data":grid})).unwrap();
    h.step();
    h.step();
    assert_eq!(h.state().workflow.layer, "other");
    assert_eq!(pending(&h), 0);
    // A click on the new map then starts over on its image, rather than finishing the old one.
    click(&mut h, 0.5, 1.75);
    assert!(h.state().workflow.georef.is_empty(), "no row from the old image point");
    // Turned off, nothing is left waiting.
    assert_eq!(pending(&h), 1);
    h.get_by_label("Pick on Map").click();
    h.step();
    h.step();
    assert!(h.state().workflow.pick.is_none());
    assert!(h.state().workflow.georef.is_empty());
    // The residuals of the pane's own fit are a column of the table while it holds the points that were fitted.
    let residual_labels = |h: &egui_kittest::Harness<'_, RustGisApp>| h.query_all_by_label("Residual").count();
    let before = residual_labels(&h);
    h.state_mut().workflow.georef = rows("0 0 10 50\n2 0 10.02 50\n0 2 10 49.98\n2 2 10.02 49.98\n");
    h.state_mut().workflow.transform = "Affine".into();
    fit_shown(&mut h, "affine");
    // The fit's own table is headed Residual too: the column is the second.
    assert_eq!(residual_labels(&h), before + 2, "the table has the residuals' column: {:?}", h.state().workflow.result);
    // Another pane in view ends the pick, so map clicks are the map's again.
    h.get_by_label("Pick on Map").click();
    h.step();
    h.state_mut().run("ui.pane.symbology", json!({})).unwrap();
    h.step();
    h.step();
    assert!(h.state().workflow.pick.is_none());
    // Apply without a transform keeps the file's grid of a reduced raster, so the same rows place it
    // the same again.
    search_layer_command(&mut h, "raster.georeference");
    h.step();
    let held = raster(&mut h).preview_ok("test fixture").cloned().unwrap();
    raster(&mut h).data =
        Some(rustgis_engine::data::raster::LayerPixels::new(std::sync::Arc::new((*held).clone().read_at_step(2, (4, 4)))));
    h.state_mut().workflow.georef = rows("0 0 10 50\n4 4 10.02 49.98\n");
    h.state_mut().workflow.transform = String::new();
    h.step();
    h.get_by_label("Apply Control Points").click();
    h.step();
    h.step();
    let placed = raster(&mut h).preview_ok("test fixture").cloned().unwrap();
    assert_eq!(placed.file_pixels(), (2.0, 2.0));
    assert_eq!(h.state().workflow.georef, rows("0 0 10 50\n4 4 10.02 49.98\n"));
    h.get_by_label("Apply Control Points").click();
    h.step();
    h.step();
    assert_eq!(raster(&mut h).preview_ok("test fixture").cloned().unwrap().transform, placed.transform);
}

/// #4714: Compare All says why a transformation's "Left out" cell is empty, as a single fit does.
#[test]
fn compare_all_says_why_a_left_out_cell_is_empty() {
    let mut h = harness();
    search_layer_command(&mut h, "raster.georeference");
    let note = "the leave-one-out error is left out above 250 points";
    let rmse = json!({"pixels": 0.1, "map": 0.001});
    h.state_mut().workflow.result = Some(json!({
        "recommended": "affine",
        "transforms": [
            {"transform": "affine", "rmse": rmse, "leaveOneOut": null, "leaveOneOutNote": note},
            {"transform": "spline", "rmse": rmse, "leaveOneOut": null, "leaveOneOutNote": note},
        ],
    }));
    h.step();
    h.step();
    assert_eq!(h.query_all_by_label(note).count(), 1, "the reason is said once under the table");
}

/// #4714: a transformation that can't be fitted says why inside the pane, not in a table wider than it.
#[test]
fn compare_all_keeps_a_long_error_inside_the_pane() {
    let mut h = harness();
    search_layer_command(&mut h, "raster.georeference");
    let error = "a polynomial3 fit needs at least 10 points switched on, and fewer are given here";
    h.state_mut().workflow.result = Some(json!({
        "recommended": "affine",
        "transforms": [
            {"transform": "affine", "rmse": {"pixels": 0.0337, "map": 0.000354}, "leaveOneOut": {"pixels": 0.129, "map": 0.00141}},
            {"transform": "projective", "rmse": {"pixels": 1.1e-11, "map": 1.2e-13}, "leaveOneOut": null},
            {"transform": "polynomial3", "error": error},
        ],
    }));
    h.step();
    h.step();
    // The pane's own text wraps at its width: the error stays within it, a few points aside.
    let pane_right = h.get_by_label_contains("Stretch it over the map view").rect().right();
    let said = h.query_all_by_label_contains(error).next().expect("the error is said");
    // The table is no wider than the pane either: its last column is in view.
    let left_out = h.get_by_label("Left out").rect().right();
    assert!(left_out <= pane_right + 12.0, "the table runs past the pane: {left_out} > {pane_right}");
    assert!(said.rect().right() <= pane_right + 12.0, "the error runs past the pane: {} > {pane_right}", said.rect().right());
}

/// #4714: the Georeference pane sends the chosen transformation, and fits the points by itself (#6267).
#[test]
fn georeference_pane_sends_the_chosen_transform_and_fits_the_points() {
    let mut h = harness();
    let grid = "bmNvbHMgMgpucm93cyAyCnhsbGNvcm5lciAwCnlsbGNvcm5lciAwCmNlbGxzaXplIDEKTk9EQVRBX3ZhbHVlIC05OTk5CjEgMgozIDQK";
    let grid_id =
        h.state_mut().run("layer.addDataBytes", json!({"fileName":"grid.asc", "data":grid})).unwrap()["layer"].as_u64().unwrap() as u32;
    search_layer_command(&mut h, "raster.georeference");
    // Ten points on a grid of columns and rows, an exact affine map to degrees.
    let ten: String = (0..10)
        .map(|i| {
            format!(
                "{} {} {} {}\n",
                i % 4,
                i / 4,
                10.0 + 0.01 * (i % 4 + i / 4) as f64,
                50.0 - 0.01 * (i % 4) as f64 + 0.01 * (i / 4) as f64
            )
        })
        .collect();
    h.state_mut().workflow.georef = rows(&ten);
    // The pane starts as it always did: shift and scale, no transform.
    h.step();
    assert_eq!(h.state().workflow.transform, "Shift and scale only");
    let click = |h: &mut egui_kittest::Harness<'_, RustGisApp>, format: &str, button: &str| {
        h.state_mut().workflow.transform = format.into();
        // The pane's own fit may land and move the buttons: click once the one asked for stays where it is.
        h.step();
        for _ in 0..20 {
            let at = h.get_by_label(button).rect();
            h.step();
            if h.get_by_label(button).rect() == at {
                break;
            }
        }
        h.get_by_label(button).click();
        h.step();
        h.step();
    };
    h.state_mut().workflow.transform = "Affine".into();
    fit_shown(&mut h, "affine");
    // The table is drawn: its header line, and each point's row.
    assert!(h.query_by_label_contains("RMSE").is_some());
    click(&mut h, "Affine", "Compare All");
    assert!(h.state().workflow.result.as_ref().unwrap()["transforms"].is_array());
    assert!(h.query_by_label_contains("★").is_some(), "the recommended transformation is marked");
    // Shift and scale fits nothing, so there is no fit to see.
    h.state_mut().workflow.transform = "Shift and scale only".into();
    h.step();
    h.step();
    assert!(h.query_by_label_contains("affine: RMSE").is_none());
    // A cell that isn't a number is reported, with its point and field, not skipped: by the fit of its own and by every button.
    h.state_mut().workflow.georef = rows("0 0 10 50\n");
    h.state_mut().workflow.georef[0].1[3] = "".into();
    h.state_mut().workflow.transform = "Affine".into();
    for _ in 0..6 {
        h.input_mut().time = Some(h.ctx.input(|i| i.time) + 0.25);
        h.step();
    }
    assert!(h.query_by_label("Point 1: Lat isn't a number").is_some(), "the cell that isn't a number is said");
    click(&mut h, "Affine", "Compare All");
    let error = h.state().workflow.error.clone().unwrap_or_default();
    assert!(error.contains("Point 1") && error.contains("Lat"), "{error}");
    assert!(h.state().workflow.result.is_none(), "a refused attempt doesn't keep the answer before it under its error");
    // A point left out isn't used: with two in use, Automatic is a similarity, not an affine.
    h.state_mut().workflow.georef = rows(&ten);
    for r in h.state_mut().workflow.georef.iter_mut().skip(2) {
        r.0 = false;
    }
    h.state_mut().workflow.transform = "Automatic".into();
    fit_shown(&mut h, "similarity");
    h.state_mut().workflow.georef = rows(&ten);
    let (id, before) = (grid_id, h.state().session.map().layer(grid_id).unwrap().extent());
    let layers = h.state().session.map().layers.len();
    // The pane's own fit lands first: its answer moves the buttons.
    h.state_mut().workflow.transform = "Affine".into();
    fit_shown(&mut h, "affine");
    click(&mut h, "Affine", "Apply Control Points");
    assert!(h.state().workflow.error.is_none(), "{:?}", h.state().workflow.error);
    let result = h.state().workflow.result.clone().unwrap();
    assert_eq!(result["transform"], "affine");
    // The warp is a new layer and the source stays, so applying again starts from the source.
    let warped = result["layer"].as_u64().unwrap() as u32;
    assert_ne!(warped, id);
    assert_eq!(h.state().session.map().layers.len(), layers + 1);
    assert_eq!(h.state().session.map().layer(id).unwrap().extent(), before);
    let placed = h.state().session.map().layer(warped).unwrap().extent();
    assert_ne!(placed, before);
    click(&mut h, "Affine", "Apply Control Points");
    let again = h.state().workflow.result.as_ref().unwrap()["layer"].as_u64().unwrap() as u32;
    assert_eq!(h.state().session.map().layer(again).unwrap().extent(), placed, "a second Apply moved the raster");
    // One Undo step takes the last warp away.
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(h.state().session.map().layers.len(), layers + 1);
    // Automatic is affine from three points, and shift and scale sends no transform.
    // The Undo's notice sits over the button when the pane's fit makes it lower: it is let go first.
    h.input_mut().time = Some(h.ctx.input(|i| i.time) + 10.0);
    h.run_steps(5);
    click(&mut h, "Automatic", "Apply Control Points");
    assert_eq!(h.state().workflow.result.as_ref().unwrap()["transform"], "affine");
    // (Shift and scale takes points that keep north up: the ten are turned.)
    h.state_mut().workflow.georef = rows("0 0 10 50\n2 2 10.02 49.98\n");
    click(&mut h, "Shift and scale only", "Apply Control Points");
    assert!(h.state().workflow.error.is_none(), "{:?}", h.state().workflow.error);
    assert!(h.state().workflow.result.as_ref().unwrap().get("transform").is_none());
    h.state_mut().workflow.georef = rows(&ten);
    // Automatic is what `raster.gcpFit` picks with no transform, at 10 and at 2 points.
    for text in [ten.clone(), "0 0 10 50\n3 0 10.03 50\n".to_string()] {
        let points: Vec<Vec<f64>> = text.lines().map(|l| l.split_whitespace().map(|x| x.parse().unwrap()).collect()).collect();
        let engine = h.state_mut().run("raster.gcpFit", json!({"points": points})).unwrap()["transform"].clone();
        h.state_mut().workflow.georef = rows(&text);
        h.state_mut().workflow.transform = "Automatic".into();
        fit_shown(&mut h, engine.as_str().unwrap());
    }
    assert!(h.query_by_label_contains("similarity: RMSE").is_some());
    // A value another section left in `format` (a Change method) isn't one of Convert's formats.
    h.state_mut().workflow.format = "difference".into();
    h.state_mut().run("ui.pane.workflows", json!({"section": "interop"})).unwrap();
    h.step();
    h.step();
    assert_eq!(h.state().workflow.format, "kml");
}

/// #5159: on a Web Mercator map the points are given in metres: Pick on Map writes them so, with the headings that say
/// it, and Apply sends `pointsCrs`, so the warp lands where the metres are.
#[test]
fn georeference_points_are_given_in_the_maps_system() {
    use egui::accesskit::Role;
    use rustgis_engine::geom::Coord;
    let mut h = harness();
    let grid = "bmNvbHMgMgpucm93cyAyCnhsbGNvcm5lciAwCnlsbGNvcm5lciAwCmNlbGxzaXplIDEKTk9EQVRBX3ZhbHVlIC05OTk5CjEgMgozIDQK";
    h.state_mut().run("layer.addDataBytes", json!({"fileName":"grid.asc", "data":grid})).unwrap();
    search_layer_command(&mut h, "raster.georeference");
    h.state_mut().workflow.transform = "Affine".into();
    h.step();
    h.get_by_label("Pick on Map").click();
    h.step();
    h.step();
    for at in [Coord::new(0.5, 1.75), Coord::new(10.0, 50.0)] {
        h.state_mut().workflow.pick.as_mut().unwrap().points.push(at);
        h.step();
        h.step();
    }
    assert_eq!(h.state().workflow.georef.len(), 1, "{:?}", h.state().workflow.error);
    assert_eq!(h.state().workflow.georef[0].1[2..], ["1113194.908", "6446275.841"].map(String::from));
    assert!(h.query_by_role_and_label(Role::Label, "X").is_some() && h.query_by_role_and_label(Role::Label, "Lon").is_none());
    // A place Web Mercator can't hold isn't a row, and the image point waits for another click.
    for at in [Coord::new(0.5, 1.75), Coord::new(10.0, 89.9)] {
        h.state_mut().workflow.pick.as_mut().unwrap().points.push(at);
        h.step();
        h.step();
    }
    assert_eq!(h.state().workflow.georef.len(), 1);
    assert!(h.state().workflow.error.as_deref().is_some_and(|e| e.contains("EPSG:3857")), "{:?}", h.state().workflow.error);
    assert_eq!(h.state().workflow.pick.as_ref().unwrap().points.len(), 1, "the image point waits");
    // A place it can hold takes the waiting image point, and the refusal is no longer shown.
    h.state_mut().workflow.pick.as_mut().unwrap().points.push(Coord::new(10.01, 49.99));
    h.step();
    h.step();
    assert_eq!(h.state().workflow.georef.len(), 2);
    assert!(h.state().workflow.error.is_none(), "{:?}", h.state().workflow.error);
    // Three points in metres: Compare All and the pane's own fit note the points' system, and Apply puts the raster there, in
    // the system they were given in.
    h.get_by_label("Pick on Map").click();
    h.step();
    h.state_mut().workflow.georef = rows("0 0 1113194.908 6446275.841\n2 0 1115421.298 6446275.841\n0 2 1113194.908 6442812.914\n");
    h.step();
    // The pane's own fit comes first, as it moves the buttons.
    fit_shown(&mut h, "affine");
    h.get_by_label("Compare All").click();
    h.step();
    h.step();
    assert!(h.state().workflow.result.as_ref().unwrap()["transforms"].is_array());
    assert!(h.query_by_role_and_label(Role::Label, "Residuals in map units are in EPSG:3857").is_some());
    h.state_mut().workflow.result = None;
    fit_shown(&mut h, "affine");
    assert!(h.query_by_role_and_label(Role::Label, "Residuals in map units are in EPSG:3857").is_some());
    h.get_by_label("Apply Control Points").click();
    h.step();
    h.step();
    assert!(h.state().workflow.error.is_none(), "{:?}", h.state().workflow.error);
    assert_eq!(h.state().workflow.result.as_ref().unwrap()["crs"], "EPSG:3857");
}

/// #5159: a number typed in a blank row is read in the system the table was in when it was typed, also when the map's
/// system changes before the next frame.
#[test]
fn georeference_typed_numbers_keep_the_system_they_were_typed_in() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    let mut h = harness();
    let grid = "bmNvbHMgMgpucm93cyAyCnhsbGNvcm5lciAwCnlsbGNvcm5lciAwCmNlbGxzaXplIDEKTk9EQVRBX3ZhbHVlIC05OTk5CjEgMgozIDQK";
    h.state_mut().run("layer.addDataBytes", json!({"fileName":"grid.asc", "data":grid})).unwrap();
    search_layer_command(&mut h, "raster.georeference");
    h.state_mut().workflow.transform = "Affine".into();
    h.step();
    h.get_by_label("Add Row").click();
    h.step();
    h.step();
    assert!(h.query_by_role_and_label(Role::Label, "X").is_some(), "Web Mercator: metres");
    let cell = h.get_all_by_role_and_label(Role::TextInput, "X").next().unwrap();
    cell.focus();
    cell.type_text("5");
    // One frame takes the edit; the map's system changes before the next one.
    h.step();
    h.state_mut().session.map_mut().projection = rustgis_engine::map::Projection::Globe;
    h.step();
    h.step();
    assert!(h.query_by_role_and_label(Role::Label, "X").is_some() && h.query_by_role_and_label(Role::Label, "Lon").is_none());
}

/// Clipping follows a selection until the user explicitly opts out, even after changing it.
#[test]
fn polygon_clip_defaults_to_selection_and_honors_opt_out() {
    let mut h = harness();
    h.state_mut().workflow.layer2 = "Countries".into();
    h.state_mut().run("ui.pane.workflows", json!(null)).unwrap();
    h.state_mut().workflow.section = "process";
    h.state_mut().session.map_mut().layers.iter_mut().find(|l| l.name == "Countries").unwrap().selection.push(0);
    h.run_steps(4);
    assert_eq!(h.state().workflow.selected_only, None);
    let total = h.state().session.map().layer_by_name("Countries").unwrap().dataset.features.len();
    assert!(h.query_by_label(&format!("(1 of {total})")).is_some());
    h.get_by_label("Selected only").click();
    h.run_steps(3);
    assert_eq!(h.state().workflow.selected_only, Some(false));
    h.state_mut().session.map_mut().layers.iter_mut().find(|l| l.name == "Countries").unwrap().selection.push(1);
    h.run_steps(3);
    assert_eq!(h.state().workflow.selected_only, Some(false));
    assert!(h.query_by_label(&format!("(2 of {total})")).is_some());
    h.get_by_label("Selected only").click();
    h.run_steps(3);
    assert_eq!(h.state().workflow.selected_only, Some(true));
}

/// Process (clip and resample) is on the Analyze tab and in the Workflows pane whether or not the
/// Imagery extension is on (#2823), and not on its tab.
#[test]
fn process_is_on_the_analyze_tab_with_imagery_off_and_on() {
    for (on, command) in [(false, "extension.disable"), (true, "extension.enable")] {
        let mut h = harness();
        h.set_size(egui::vec2(2400.0, 860.0));
        h.state_mut().run(command, json!({"id": "imagery"})).unwrap();
        h.state_mut().run("ui.tab", json!({"tab": "Analyze"})).unwrap();
        h.run_steps(4);
        h.get_by_label("Process").click();
        h.run_steps(4);
        assert_eq!((h.state().workflow.section, h.state().ui.right), ("process", Some(rustgis_ui_egui::RightPane::Workflows)));
        // The pane's list of sections.
        let rows = |h: &egui_kittest::Harness<'_, RustGisApp>, label| h.query_all_by_label(label).count();
        let (process, indices) = (rows(&h, "Process"), rows(&h, "Indices"));
        h.query_all_by_role(egui::accesskit::Role::ComboBox).find(|n| n.value().as_deref() == Some("Process")).unwrap().click();
        h.run_steps(4);
        assert_eq!(rows(&h, "Process"), process + 1, "Imagery {on}");
        assert_eq!(rows(&h, "Indices"), indices + usize::from(on), "Imagery {on}");
        if on {
            h.key_press(egui::Key::Escape);
            h.run_steps(2);
            h.state_mut().ui.right = None;
            h.state_mut().run("ui.tab", json!({"tab": "extension:imagery"})).unwrap();
            h.run_steps(4);
            assert!(h.query_by_label("Pixel Editor").is_some());
            assert!(h.query_by_label("Process").is_none(), "the button is on Analyze alone");
        }
    }
}

/// The AI Assistant extension's buttons and Command Search rows are there only while it is on
/// (#1752), and turning it off closes its pane.
#[test]
fn the_assistant_leaves_the_ribbon_and_command_search_while_its_extension_is_off() {
    let mut h = harness();
    h.set_size(egui::vec2(2400.0, 860.0));
    for (on, command) in [(true, "extension.enable"), (false, "extension.disable"), (true, "extension.enable")] {
        h.state_mut().run(command, json!({"id": "assistant"})).unwrap();
        for tab in ["Analyze", "View"] {
            h.state_mut().run("ui.tab", json!({"tab": tab})).unwrap();
            h.run_steps(4);
            assert_eq!(h.query_all_by_label("AI Assistant").count(), usize::from(on), "{tab}, on: {on}");
        }
        // On the Home tab, only Command Search could name it.
        h.state_mut().run("ui.tab", json!({"tab": "Home"})).unwrap();
        h.state_mut().ui.command_search = Some("ui.pane.assistant".into());
        h.run_steps(4);
        assert_eq!(h.query_all_by_label_contains("AI Assistant").count() > 0, on, "Command Search, on: {on}");
        h.state_mut().ui.command_search = None;
        h.run_steps(2);
    }
    h.state_mut().run("ui.pane.assistant", json!(null)).unwrap();
    h.run_steps(3);
    h.state_mut().run("extension.disable", json!({"id": "assistant"})).unwrap();
    h.run_steps(3);
    assert_eq!(h.state().ui.right, None);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn mcp_relay_early_start_wakes_queued_request_and_updates_ui() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::{SocketAddr, TcpStream};
    use std::time::{Duration, Instant};

    let mut app = RustGisApp::with_sample();
    app.run("ui.mcpRelay", json!({"port": 0})).expect("start relay before first UI context");
    let port = app.relay.as_ref().expect("relay started").port();
    assert!(app.run("ui.mcpRelay", json!({"port": port})).is_ok());
    assert!(app.run("ui.mcpRelay", json!({})).is_ok());
    let different = if port == 1 { 2 } else { 1 };
    let err = app.run("ui.mcpRelay", json!({"port": different})).expect_err("different port must be refused");
    assert!(err.contains("stop it first"), "{err}");

    let token = rustgis_ui_egui::rustgis_assistant::relay::read_token(port).expect("relay token");
    let mut client = TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], port))).expect("connect to relay");
    client.set_read_timeout(Some(Duration::from_millis(100))).expect("bounded reply poll");
    writeln!(client, "{}", json!({"jsonrpc":"2.0","method":"rustgis/attach","params":{"access":false,"token":token}})).expect("attach");
    writeln!(client, "{}", json!({"jsonrpc":"2.0","id":1,"method":"ping"})).expect("queue ping");
    client.flush().expect("flush request");

    let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 860.0)).with_max_steps(64).build_ui_state(
        |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    let mut input = BufReader::new(client.try_clone().expect("clone stream"));
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut reply = String::new();
    loop {
        h.step();
        match input.read_line(&mut reply) {
            Ok(0) => panic!("relay closed before replying"),
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {
                assert!(Instant::now() < deadline, "queued request was not executed");
                reply.clear();
            }
            Err(e) => panic!("reading relay reply: {e}"),
        }
    }
    let value: serde_json::Value = serde_json::from_str(&reply).expect("JSON-RPC reply");
    assert_eq!(value["id"], 1);
    assert_eq!(value["result"], json!({}));

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        h.step();
        let attached = h.state().relay.as_ref().map(|r| r.attached_clients());
        if attached == Some(1) && h.query_by_label("MCP relay · 1 attached").is_some() {
            break;
        }
        assert!(Instant::now() < deadline, "attached state {attached:?} was not rendered as 1 attached");
        std::thread::yield_now();
    }
    assert_eq!(h.state().relay.as_ref().map(|r| r.attached_clients()), Some(1));
    assert!(h.query_by_label("MCP relay · 1 attached").is_some(), "authenticated-client indicator rendered");

    client.shutdown(std::net::Shutdown::Both).expect("disconnect attached client");
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        h.step();
        let attached = h.state().relay.as_ref().map(|r| r.attached_clients());
        if attached == Some(0) && h.query_by_label("MCP relay · 0 attached").is_some() {
            break;
        }
        assert!(Instant::now() < deadline, "disconnected state {attached:?} was not rendered as 0 attached");
        std::thread::yield_now();
    }
    assert_eq!(h.state().relay.as_ref().map(|r| r.attached_clients()), Some(0));
    assert!(h.query_by_label("MCP relay · 0 attached").is_some(), "disconnect repaints the count");
    h.get_by_label("MCP relay · 0 attached").click();
    h.step();
    assert!(h.state().relay.is_none(), "clicking indicator stops relay");
    h.step();
    assert!(h.query_by_label("MCP relay · 0 attached").is_none());
}

/// Check the actual displayed rows, not just the data that feeds the contents pane.
fn assert_child_order(h: &mut egui_kittest::Harness<'_, RustGisApp>, labels: &[&str]) {
    for _ in 0..3 {
        h.step();
    }
    for pair in labels.windows(2) {
        let before = h.get_by_label(pair[0]).rect();
        let after = h.get_by_label(pair[1]).rect();
        assert!(before.max.y <= after.min.y, "{} must precede {}", pair[0], pair[1]);
    }
}

#[test]
fn nested_children_from_kml_kmz_and_categorized_files_are_sorted() {
    let mut kml = String::from(r#"<kml xmlns="http://www.opengis.net/kml/2.2"><Document>"#);
    for (i, (style, color, name)) in
        [("Zulu", "ff0000ff", "Last"), ("alpha", "ff00ff00", "First"), ("Bravo", "ffff0000", "Middle")].iter().enumerate()
    {
        kml.push_str(&format!("<Style id=\"{style}\"><IconStyle><color>{color}</color></IconStyle></Style>"));
        kml.push_str(&format!(
            "<Placemark><name>{name}</name><styleUrl>#{style}</styleUrl><Point><coordinates>{},50</coordinates></Point></Placemark>",
            10 + i
        ));
    }
    kml.push_str("</Document></kml>");
    let kml = kml.into_bytes();
    let kmz = rustgis_engine::data::zip::write(&[("doc.kml".into(), kml.to_vec())]).unwrap();
    let csv = b"lon,lat,category\n10,50,Zulu\n11,50,alpha\n12,50,Bravo\n";
    let geojson = serde_json::to_vec(&json!({"type":"FeatureCollection", "features":
        (["Zulu", "alpha", "Bravo"].map(|name| json!({"type":"Feature", "properties":{"category":name},
            "geometry":{"type":"Point","coordinates":[10,50]}})))}))
    .unwrap();
    for (file, bytes, categorize) in [
        ("children.kml", kml.as_slice(), false),
        ("children.kmz", kmz.as_slice(), false),
        ("children.csv", csv.as_slice(), true),
        ("children.geojson", geojson.as_slice(), true),
    ] {
        let mut h = harness();
        h.state_mut().run("project.new", json!(null)).unwrap();
        h.state_mut().open_picked(file, bytes).unwrap();
        assert_eq!(h.state().session.map().layers.len(), 1, "{file}");
        let id = h.state().session.map().layers[0].id;
        if categorize {
            h.state_mut().run("layer.symbology", json!({"layer":id,"type":"unique","field":"category"})).unwrap();
        }
        // Every feature has a class, so the unused "<all other values>" row is left out (#207).
        assert_child_order(&mut h, &["alpha", "Bravo", "Zulu"]);
        assert!(h.query_by_label("<all other values>").is_none(), "{file}");
        // Collapsing and reopening uses the same ordering.
        h.state_mut().run("layer.expand", json!({"layer":id,"on":false})).unwrap();
        h.step();
        h.state_mut().run("layer.expand", json!({"layer":id,"on":true})).unwrap();
        assert_child_order(&mut h, &["alpha", "Bravo", "Zulu"]);
    }
}

#[test]
fn nested_ogc_children_sort_on_import_rename_refresh_and_reopen() {
    use ogc_server::{fixture_features, fixture_group_collections, fixture_lines};
    let mut h = harness();
    h.state_mut().run("project.new", json!(null)).unwrap();
    // Use supplied fixture documents/responses: no live service or network needed.
    let params = |app: &mut RustGisApp, names: &[&str]| {
        let fixture: serde_json::Value = serde_json::from_str(fixture_group_collections()).unwrap();
        let collections: Vec<_> = names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let mut collection = fixture["collections"][i % 2].clone();
                collection["id"] = json!(format!("child-{i}"));
                collection["title"] = json!(name);
                collection["links"][0]["href"] = json!(format!("collections/child-{i}/items"));
                collection
            })
            .collect();
        let mut p = json!({"url":"https://example.org/collections", "text":json!({"collections":collections}).to_string()});
        let plan = app.run("service.groupPlan", p.clone()).unwrap();
        p["responses"] = json!(
            plan["layers"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .map(|(i, l)| { json!({"url":l["offer"]["url"],"text":if i % 2 == 0 { fixture_features() } else { fixture_lines() }}) })
                .collect::<Vec<_>>()
        );
        p
    };
    let mut p = params(h.state_mut(), &["Zulu", "alpha", "Bravo", "ALPHA"]);
    h.state_mut().run("service.import", p.clone()).unwrap();
    let group = h.state().session.map().service_groups[0].id;
    let child = h.state().session.map().layer_by_name("Zulu").unwrap().id;
    let draw_order: Vec<_> = h.state().session.map().layers.iter().map(|l| l.id).collect();
    assert_child_order(&mut h, &["My OGC Layer", "alpha", "ALPHA (2)", "Bravo", "Zulu"]);
    assert_eq!(h.state().session.map().layers.iter().map(|l| l.id).collect::<Vec<_>>(), draw_order);
    h.state_mut().run("layer.rename", json!({"layer":child,"name":"aardvark"})).unwrap();
    assert_child_order(&mut h, &["aardvark", "alpha", "ALPHA (2)", "Bravo"]);
    p["layer"] = json!(child);
    h.state_mut().run("service.refresh", p).unwrap();
    assert_child_order(&mut h, &["aardvark", "alpha", "ALPHA (2)", "Bravo"]);
    let mut p = params(h.state_mut(), &["Zulu", "alpha", "Bravo", "ALPHA", "beta"]);
    p["group"] = json!(group);
    h.state_mut().run("service.refresh", p).unwrap();
    assert_child_order(&mut h, &["aardvark", "alpha", "ALPHA (2)", "beta", "Bravo"]);
    let bytes = serde_json::to_vec(&h.state().session.project).unwrap();
    h.state_mut().run("project.new", json!(null)).unwrap();
    h.state_mut().open_picked("children.rgis", &bytes).unwrap();
    assert_child_order(&mut h, &["My OGC Layer", "aardvark", "alpha", "ALPHA (2)", "beta", "Bravo"]);
}

#[test]
fn every_tab_pane_and_dialog_renders() {
    let mut h = harness();
    // Every language is shown: no face in the monospace chain has some of their letters (ə).
    h.ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
    for _ in 0..4 {
        h.step();
    }
    for tab in ["Home", "Data", "Style", "Labeling", "Edit", "Analyze", "View", "Publish", "Plugins", "Settings", "Help"] {
        h.state_mut().ui.tab = tab.into();
        h.run();
    }
    for (id, p) in [
        ("ui.pane.symbology", json!(null)),
        ("ui.pane.labeling", json!({"layer": "Cities"})),
        ("ui.pane.layerProperties", json!({"layer": "Cities"})),
        ("ui.pane.layerProperties", json!({"layer": "Cities", "tab": "query"})),
        ("ui.pane.layerProperties", json!({"layer": "Cities", "tab": "time"})),
        ("ui.pane.geoprocessing", json!(null)),
        ("ui.gp.open", json!({"tool": "buffer"})),
        ("ui.pane.history", json!(null)),
        ("ui.pane.details", json!(null)),
        ("ui.pane.catalog", json!(null)),
        ("table.open", json!(null)),
        ("ui.dialog", json!({"name": "selectByAttributes"})),
        ("ui.dialog", json!({"name": "goToXY"})),
        ("ui.dialog", json!({"name": "calculateField"})),
        ("ui.connection", json!({"kind": "s3"})),
        ("ui.commandSearch", json!(null)),
        ("ui.about", json!(null)),
        ("ui.shortcuts", json!(null)),
        ("ui.theme", json!({"dark": true})),
        ("ui.backstage", json!({"open": true})),
    ] {
        h.state_mut().run(id, p).unwrap_or_else(|e| panic!("{id}: {e}"));
        h.run();
    }
    h.state_mut().ui.backstage = false;
    // Every language, the collapsed and peeked ribbon.
    for l in rustgis_ui_egui::i18n::Lang::all() {
        h.state_mut().run("ui.language", json!({"code": l.code()})).unwrap();
        h.run();
    }
    h.state_mut().run("ui.language", json!({"code": "auto"})).unwrap();
    assert!(h.state_mut().run("ui.language", json!({"code": "xx"})).is_err());
    h.state_mut().run("ui.ribbon", json!({"minimized": true})).unwrap();
    h.state_mut().ui.ribbon_peek = true;
    h.step();
    h.state_mut().run("ui.ribbon", json!({"minimized": false})).unwrap();
    h.step();
    for kind in ["unique", "graduated", "single"] {
        h.state_mut().run("layer.symbology", json!({"layer": "Countries", "type": kind, "field": "continent"})).ok();
        h.step();
    }
    h.state_mut().run("layer.select", json!({"layer": "Cities"})).unwrap();
    h.state_mut().run("layer.symbology", json!({"type": "proportional", "field": "pop_max"})).unwrap();
    h.state_mut().run("project.new", json!(null)).unwrap();
    for _ in 0..4 {
        h.step();
    }
    assert!(h.state().session.map().layers.is_empty());
}

/// Plugins are loaded for the whole process, so the tests that look at them take turns.
static PLUGINS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Scrolling one tab leaves the others at their first group, and keeps its own place (#5941).
#[test]
fn each_ribbon_tab_keeps_its_own_scroll_position() {
    let _turn = PLUGINS.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = harness();
    h.set_size(egui::vec2(900.0, 600.0));
    let open = |h: &mut egui_kittest::Harness<'_, RustGisApp>, tab: &str| {
        h.state_mut().ui.tab = tab.into();
        for _ in 0..4 {
            h.step();
        }
    };
    open(&mut h, "View");
    h.get_by_label("Scroll the ribbon right").click();
    for _ in 0..4 {
        h.step();
    }
    let _ = h.get_by_label("Scroll the ribbon left");
    open(&mut h, "Analyze");
    let _ = h.get_by_label("Scroll the ribbon right");
    assert!(h.query_by_label("Scroll the ribbon left").is_none(), "Analyze was never scrolled");
    // A tab that fits doesn't lose the place of one that doesn't.
    open(&mut h, "Help");
    open(&mut h, "View");
    let _ = h.get_by_label("Scroll the ribbon left");
}

#[test]
fn a_ribbon_wider_than_the_window_scrolls_with_arrow_buttons() {
    // A plugin's tab, added or removed by a test running alongside, would change the tab strip.
    let _turn = PLUGINS.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = harness();
    h.set_size(egui::vec2(900.0, 600.0));
    h.state_mut().ui.tab = "View".into();
    for _ in 0..4 {
        h.step();
    }
    assert!(h.query_by_label("Scroll the ribbon left").is_none());
    h.get_by_label("Scroll the ribbon right").click();
    for _ in 0..4 {
        h.step();
    }
    let _ = h.get_by_label("Scroll the ribbon left");
    // A window wide enough for every group shows no arrows.
    h.set_size(egui::vec2(3000.0, 600.0));
    h.state_mut().ui.tab = "Help".into();
    for _ in 0..4 {
        h.step();
    }
    assert!(h.query_by_label("Scroll the ribbon right").is_none());
    assert!(h.query_by_label("Scroll the tabs right").is_none());
}

#[test]
fn a_tab_strip_wider_than_the_window_scrolls_with_arrow_buttons() {
    // Plugins' tabs follow Help, so one removed by a test running alongside while the strip is
    // scrolled to its end shifts the tabs right, and a click on Help lands on Settings.
    let _turn = PLUGINS.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = harness();
    // Narrower than the tabs' text alone, whatever the system font: at 560 points the tabs just
    // fit on macOS once its semibold is drawn heavier (#591), so they didn't need to scroll.
    h.set_size(egui::vec2(440.0, 500.0));
    for _ in 0..4 {
        h.step();
    }
    assert!(h.query_by_label("Scroll the tabs left").is_none());
    h.get_by_label("Scroll the tabs right").click();
    h.step();
    h.step();
    let _ = h.get_by_label("Scroll the tabs left");
    // Scrolling to the end reaches the last tab.
    for _ in 0..20 {
        let Some(right) = h.query_by_label("Scroll the tabs right") else { break };
        right.click();
        h.step();
        h.step();
    }
    assert!(h.query_by_label("Scroll the tabs right").is_none());
    h.get_by_label("Help").click();
    h.step();
    h.step();
    assert_eq!(h.state().ui.tab, "Help");
    // A tab opened off screen scrolls into view, so the left arrow goes away.
    h.state_mut().ui.tab = "Home".into();
    for _ in 0..4 {
        h.step();
    }
    assert!(h.query_by_label("Scroll the tabs left").is_none());
}

#[test]
fn tabs_tightened_to_fit_fill_the_tab_strip() {
    // A plugin's tab, added or removed by a test running alongside, would change the tab strip.
    let _turn = PLUGINS.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = harness();
    // With room to spare the tabs take their usual 22-point padding. From them, the window width at
    // which they need 15 points each: inside 8–22 whatever the system font's widths.
    h.set_size(egui::vec2(3000.0, 600.0));
    settle(&mut h);
    let (start, end, n) = ribbon_tab_row(&h);
    // With no tool active (no tool indicator), the strip ends 8 points before the collapse button.
    let strip_end = |h: &egui_kittest::Harness<'_, RustGisApp>| h.get_by_label_contains("Collapse the ribbon").rect().left() - 8.0;
    let right_margin = 3000.0 - strip_end(&h);
    let width = end - 7.0 * n as f32 + right_margin;
    h.set_size(egui::vec2(width, 600.0));
    // Only the active tab is drawn in semibold: whichever it is, the tabs fill the strip.
    for tab in ["Home", "Labeling"] {
        h.state_mut().ui.tab = tab.into();
        settle(&mut h);
        let (now_start, end, _) = ribbon_tab_row(&h);
        assert_eq!(now_start, start, "{tab} active");
        let strip_end = strip_end(&h);
        assert!((end - strip_end).abs() < 0.5, "{tab} active: the tabs end at {end}, the strip at {strip_end}");
        assert!(h.query_by_label("Scroll the tabs right").is_none(), "{tab} active");
    }
}

/// The ribbon's tab row: where its first tab starts, where its last ends, and how many buttons it has
/// (the tabs, and the scroll arrows when they show).
fn ribbon_tab_row(h: &egui_kittest::Harness<'_, RustGisApp>) -> (f32, f32, usize) {
    let row = h.get_by_label("Home").rect();
    let tabs: Vec<egui::Rect> =
        h.query_all_by_role(egui::accesskit::Role::Button).map(|n| n.rect()).filter(|r| (r.top() - row.top()).abs() < 0.5).collect();
    let start = tabs.iter().fold(f32::MAX, |start, r| start.min(r.left()));
    let end = tabs.iter().fold(f32::MIN, |end, r| end.max(r.right()));
    (start, end, tabs.len())
}

fn settle(h: &mut egui_kittest::Harness<'_, RustGisApp>) {
    for _ in 0..4 {
        h.step();
    }
}

/// A 900-point window with the sample's map, nine more maps and three layouts: more view tabs
/// than fit above the map. The last one created (a layout) is active.
fn crowded_view_tabs() -> egui_kittest::Harness<'static, RustGisApp> {
    let mut h = harness();
    h.set_size(egui::vec2(900.0, 600.0));
    for i in 1..=9 {
        h.state_mut().run("map.new", json!({"name": format!("Tab Map {i}")})).unwrap();
    }
    for i in 1..=3 {
        h.state_mut().run("layout.new", json!({"name": format!("Tab Layout {i}")})).unwrap();
    }
    settle(&mut h);
    h
}

/// Back to the first map, as a click on its tab does.
fn activate_world(h: &mut egui_kittest::Harness<'_, RustGisApp>) {
    h.state_mut().run("layout.close", json!(null)).unwrap();
    h.state_mut().run("map.activate", json!({"name": "World"})).unwrap();
    settle(h);
}

/// The view tab named `name` (the Browser and other panes can show the same name elsewhere):
/// the node on the strip's row, which the map tabs' scroll arrows span.
fn view_tab(h: &egui_kittest::Harness<'_, RustGisApp>, name: &str) -> egui::Rect {
    let arrow = h.query_by_label("Scroll the map tabs right").or_else(|| h.query_by_label("Scroll the map tabs left"));
    let row = arrow.expect("the strip overflows, so it has an arrow").rect().center().y;
    h.query_all_by_label(name).map(|n| n.rect()).find(|r| (r.center().y - row).abs() < 8.0).unwrap_or_else(|| panic!("no view tab {name}"))
}

/// Whether the view tab `name` is wholly in sight: inside the window and clear of the arrows.
fn view_tab_in_sight(h: &egui_kittest::Harness<'_, RustGisApp>, name: &str) -> bool {
    let tab = view_tab(h, name);
    let left = h.query_by_label("Scroll the map tabs left").map_or(0.0, |n| n.rect().right());
    let right = h.query_by_label("Scroll the map tabs right").map_or(h.ctx.content_rect().right(), |n| n.rect().left());
    tab.left() >= left - 0.5 && tab.right() <= right + 0.5
}

/// The name of the map or layout in view.
fn active_view(h: &egui_kittest::Harness<'_, RustGisApp>) -> String {
    let s = &h.state().session;
    s.active_layout.map_or_else(|| s.map().name.clone(), |i| s.project.layouts[i].name.clone())
}

#[test]
fn map_and_layout_tabs_wider_than_the_window_scroll_with_arrow_buttons() {
    let mut h = harness();
    h.set_size(egui::vec2(900.0, 600.0));
    settle(&mut h);
    // The sample's one map fits: no arrows.
    assert!(h.query_by_label("Scroll the map tabs right").is_none());
    assert!(h.query_by_label("Scroll the map tabs left").is_none());
    let mut h = crowded_view_tabs();
    activate_world(&mut h);
    // The first tab active: only the right arrow.
    assert!(h.query_by_label("Scroll the map tabs left").is_none());
    assert!(view_tab_in_sight(&h, "World"));
    assert!(!view_tab_in_sight(&h, "Tab Layout 3"));
    h.get_by_label("Scroll the map tabs right").click();
    settle(&mut h);
    let _ = h.get_by_label("Scroll the map tabs left");
    // A click on an arrow scrolls; it doesn't open the tab under it.
    assert_eq!(active_view(&h), "World");
    for _ in 0..20 {
        let Some(right) = h.query_by_label("Scroll the map tabs right") else { break };
        right.click();
        settle(&mut h);
    }
    assert!(h.query_by_label("Scroll the map tabs right").is_none());
    assert!(view_tab_in_sight(&h, "Tab Layout 3"));
    assert_eq!(active_view(&h), "World");
    // The New Map button stays in the window, past the last tab.
    let new_map = view_tab(&h, "New Map");
    assert!(new_map.right() <= 900.0, "New Map at {new_map:?}");
    assert!(new_map.left() >= view_tab(&h, "Tab Layout 3").right(), "New Map at {new_map:?}");
}

#[test]
fn the_active_view_tab_scrolls_into_view_however_it_is_activated() {
    let mut h = crowded_view_tabs();
    // A new layout (the last tab) is active on its creation.
    assert_eq!(active_view(&h), "Tab Layout 3");
    assert!(view_tab_in_sight(&h, "Tab Layout 3"));
    // Activated by a command, as the Browser and scripts do.
    activate_world(&mut h);
    assert!(view_tab_in_sight(&h, "World"));
    h.state_mut().run("map.activate", json!({"name": "Tab Map 9"})).unwrap();
    settle(&mut h);
    assert!(view_tab_in_sight(&h, "Tab Map 9"));
    activate_world(&mut h);
    h.state_mut().run("layout.activate", json!({"name": "Tab Layout 2"})).unwrap();
    settle(&mut h);
    assert!(view_tab_in_sight(&h, "Tab Layout 2"));
    // Model Designer's tab, after the layouts.
    activate_world(&mut h);
    h.state_mut().run("ui.modelDesigner", json!(null)).unwrap();
    settle(&mut h);
    let model = h.state().mb.name.trim().to_string();
    assert!(!model.is_empty() && view_tab_in_sight(&h, &model), "Model Designer's tab {model:?}");
    h.state_mut().run("ui.modelDesigner", json!({"close": true})).unwrap();
    // A new map, and a copy of one, come into view.
    activate_world(&mut h);
    h.state_mut().run("map.new", json!({"name": "Tab Map 10"})).unwrap();
    settle(&mut h);
    assert!(view_tab_in_sight(&h, "Tab Map 10"));
    activate_world(&mut h);
    h.state_mut().run("map.duplicate", json!({"map": "Tab Map 9"})).unwrap();
    settle(&mut h);
    let copy = active_view(&h);
    assert_ne!(copy, "World");
    assert!(view_tab_in_sight(&h, &copy));
    // A narrower window keeps the active tab in sight.
    h.state_mut().run("map.activate", json!({"name": "Tab Map 10"})).unwrap();
    settle(&mut h);
    h.set_size(egui::vec2(700.0, 600.0));
    settle(&mut h);
    assert!(view_tab_in_sight(&h, "Tab Map 10"));
    h.set_size(egui::vec2(900.0, 600.0));
    settle(&mut h);
    // Renamed to a longer name, the active tab grows and stays in sight.
    let long = "Tab Map 10 with a much longer name than before";
    h.state_mut().run("map.rename", json!({"name": long})).unwrap();
    settle(&mut h);
    assert!(view_tab_in_sight(&h, long));
}

#[test]
fn the_active_view_tab_stays_in_sight_when_tabs_before_it_change_width_but_not_the_total() {
    let mut h = crowded_view_tabs();
    let long = "Tab Map 9, with a much longer name than the others";
    h.state_mut().run("map.rename", json!({"map": "Tab Map 9", "name": long})).unwrap();
    activate_world(&mut h);
    h.state_mut().run("map.activate", json!({"name": "Tab Map 5"})).unwrap();
    settle(&mut h);
    assert!(view_tab_in_sight(&h, "Tab Map 5"));
    // A script swaps the names of a map before the active one and a map after it, in one go: the
    // tabs' total width is the same, but the active tab moves right by the difference.
    for (map, name) in [("Tab Map 1", "Swap"), (long, "Tab Map 1"), ("Swap", long)] {
        h.state_mut().run("map.rename", json!({"map": map, "name": name})).unwrap();
    }
    assert_eq!(h.state().session.map().name, "Tab Map 5");
    settle(&mut h);
    assert!(view_tab_in_sight(&h, "Tab Map 5"));
}

#[test]
fn view_tabs_lose_their_arrows_when_they_fit_and_the_wheel_moves_them_freely() {
    let mut h = crowded_view_tabs();
    activate_world(&mut h);
    // The wheel scrolls the strip away from the active tab, which doesn't pull it back.
    let row = view_tab(&h, "World").center().y;
    for _ in 0..6 {
        h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(450.0, row)));
        h.input_mut().events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(-200.0, 0.0),
            phase: egui::TouchPhase::Move,
            modifiers: Default::default(),
            source: egui::MouseWheelSource::Wheel,
        });
        h.step();
    }
    settle(&mut h);
    let _ = h.get_by_label("Scroll the map tabs left");
    assert!(!view_tab_in_sight(&h, "World"));
    // Deleted until they fit: no arrows.
    for i in 1..=3 {
        h.state_mut().run("layout.remove", json!({"name": format!("Tab Layout {i}")})).unwrap();
    }
    for i in 1..=9 {
        h.state_mut().run("map.remove", json!({"name": format!("Tab Map {i}")})).unwrap();
    }
    settle(&mut h);
    assert!(h.query_by_label("Scroll the map tabs right").is_none());
    assert!(h.query_by_label("Scroll the map tabs left").is_none());
    // Undone, they overflow again, with the tab in view in sight.
    for _ in 0..12 {
        h.state_mut().run("edit.undo", json!(null)).unwrap();
    }
    settle(&mut h);
    assert_eq!(h.state().session.project.maps.len(), 10);
    assert!(view_tab_in_sight(&h, &active_view(&h)));
}

/// The row of the view tabs: the strip's New Map button, the narrow "+" (the ribbon has its own).
fn strip_row(h: &egui_kittest::Harness<'_, RustGisApp>) -> f32 {
    h.query_all_by_label("New Map").map(|n| n.rect()).find(|r| r.width() < 30.0).expect("the strip's New Map").center().y
}

/// The view tab named `name` on the strip (the Browser can list the same name), while the tabs fit.
fn strip_tab<'a>(h: &'a egui_kittest::Harness<'_, RustGisApp>, name: &'a str) -> egui_kittest::Node<'a> {
    let row = strip_row(h);
    h.query_all_by_label(name).find(|n| (n.rect().center().y - row).abs() < 8.0).unwrap_or_else(|| panic!("no view tab {name}"))
}

/// Presses at `from`, moves to `to` over a few frames, holds there `hold` frames and lets go.
fn drag(h: &mut egui_kittest::Harness<'_, RustGisApp>, from: egui::Pos2, to: egui::Pos2, hold: usize) {
    let button =
        |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    h.event(egui::Event::PointerMoved(from));
    h.event(button(from, true));
    h.step();
    for i in 1..=6 {
        h.event(egui::Event::PointerMoved(from + (to - from) * (i as f32 / 6.0)));
        h.step();
    }
    for _ in 0..hold {
        h.event(egui::Event::PointerMoved(to));
        h.step();
    }
    h.event(button(to, false));
    settle(h);
}

fn map_names(h: &egui_kittest::Harness<'_, RustGisApp>) -> Vec<String> {
    h.state().session.project.maps.iter().map(|m| m.name.clone()).collect()
}

fn layout_names(h: &egui_kittest::Harness<'_, RustGisApp>) -> Vec<String> {
    h.state().session.project.layouts.iter().map(|l| l.name.clone()).collect()
}

/// Dragging a map or layout tab to another place changes the project's order in one undo step;
/// maps stay among maps and layouts among layouts, Model Designer's tab doesn't move, and a click
/// still opens a tab (#2802).
#[test]
fn dragging_a_view_tab_reorders_maps_or_layouts_in_one_undo_step() {
    let mut h = harness();
    for n in ["M2", "M3"] {
        h.state_mut().run("map.new", json!({"name": n})).unwrap();
    }
    for n in ["L1", "L2"] {
        h.state_mut().run("layout.new", json!({"name": n})).unwrap();
    }
    activate_world(&mut h);
    let depth = h.state().session.undo_depth();
    // M3 onto the left half of World: first.
    let (from, onto) = (strip_tab(&h, "M3").rect().center(), strip_tab(&h, "World").rect());
    drag(&mut h, from, egui::pos2(onto.min.x + 6.0, onto.center().y), 0);
    assert_eq!(map_names(&h), ["M3", "World", "M2"]);
    assert_eq!(h.state().session.undo_depth(), depth + 1);
    assert_eq!(active_view(&h), "World", "the map in view stays in view");
    // Let go where it started, or away from the strip: nothing.
    let at = strip_tab(&h, "M2").rect().center();
    drag(&mut h, at, at + egui::vec2(3.0, 0.0), 0);
    drag(&mut h, at, at + egui::vec2(0.0, 300.0), 0);
    assert_eq!((map_names(&h), h.state().session.undo_depth()), (vec!["M3".to_string(), "World".into(), "M2".into()], depth + 1));
    // A map dragged over the layouts goes last among the maps; a layout over the maps, first
    // among the layouts.
    let (from, onto) = (strip_tab(&h, "World").rect().center(), strip_tab(&h, "L2").rect().center());
    drag(&mut h, from, onto, 0);
    assert_eq!(
        (map_names(&h), layout_names(&h)),
        (vec!["M3".to_string(), "M2".into(), "World".into()], vec!["L1".to_string(), "L2".into()])
    );
    let (from, onto) = (strip_tab(&h, "L2").rect().center(), strip_tab(&h, "M3").rect().center());
    drag(&mut h, from, onto, 0);
    assert_eq!(
        (map_names(&h), layout_names(&h)),
        (vec!["M3".to_string(), "M2".into(), "World".into()], vec!["L2".to_string(), "L1".into()])
    );
    assert_eq!(h.state().session.undo_depth(), depth + 3);
    h.state_mut().run("edit.undo", json!(null)).unwrap();
    settle(&mut h);
    assert_eq!(layout_names(&h), ["L1", "L2"]);
    // A click still opens a tab.
    strip_tab(&h, "M2").click();
    settle(&mut h);
    assert_eq!(active_view(&h), "M2");
    // Model Designer's tab doesn't move.
    h.state_mut().run("ui.modelDesigner", json!(null)).unwrap();
    settle(&mut h);
    let model = h.state().mb.name.clone();
    let depth = h.state().session.undo_depth();
    let (from, onto) = (strip_tab(&h, &model).rect().center(), strip_tab(&h, "M3").rect().center());
    drag(&mut h, from, onto, 0);
    assert_eq!(
        (map_names(&h), layout_names(&h)),
        (vec!["M3".to_string(), "M2".into(), "World".into()], vec!["L1".to_string(), "L2".into()])
    );
    assert_eq!(h.state().session.undo_depth(), depth);
}

/// Held near the strip's edge, a dragged tab scrolls the tabs past it, and the tab in view,
/// dropped there, is in sight (#2802).
#[test]
fn a_tab_dragged_to_the_edge_of_a_crowded_strip_scrolls_it() {
    let mut h = crowded_view_tabs();
    activate_world(&mut h);
    assert!(h.query_by_label("Scroll the map tabs left").is_none());
    let right = h.get_by_label("Scroll the map tabs right").rect();
    let from = view_tab(&h, "World").center();
    // Held at the right end until the strip has scrolled all the way, then let go there, over
    // the layouts: last among the maps.
    drag(&mut h, from, right.center(), 400);
    assert!(h.query_by_label("Scroll the map tabs left").is_some(), "the strip scrolled");
    assert!(h.query_by_label("Scroll the map tabs right").is_none(), "to the end");
    let mut maps: Vec<String> = (1..=9).map(|i| format!("Tab Map {i}")).collect();
    maps.push("World".into());
    assert_eq!(map_names(&h), maps);
    assert_eq!(active_view(&h), "World");
    assert!(view_tab_in_sight(&h, "World"));
}

/// The tab dropped is the one dragged, by name, even when the list changes during the drag (an
/// undo, a script); a right-click during the drag cancels it, as egui ends a drag on any
/// button's release, so letting go afterwards moves nothing (#2802).
#[test]
fn a_dragged_tab_drops_by_name_and_a_right_click_cancels_it() {
    let mut h = harness();
    for n in ["M2", "M3"] {
        h.state_mut().run("map.new", json!({"name": n})).unwrap();
    }
    activate_world(&mut h);
    let button = |pos, button, pressed| egui::Event::PointerButton { pos, button, pressed, modifiers: egui::Modifiers::NONE };
    let primary = egui::PointerButton::Primary;
    // M3 picked up; a script moves it to the front meanwhile.
    let from = strip_tab(&h, "M3").rect().center();
    h.event(egui::Event::PointerMoved(from));
    h.event(button(from, primary, true));
    h.step();
    h.event(egui::Event::PointerMoved(from - egui::vec2(20.0, 0.0)));
    h.step();
    h.state_mut().run("map.move", json!({"name": "M3", "to": 0})).unwrap();
    settle(&mut h);
    assert_eq!(map_names(&h), ["M3", "World", "M2"]);
    // Let go on the left half of M2: M3, not the tab now where M3 was, lands before M2.
    let onto = strip_tab(&h, "M2").rect();
    let at = egui::pos2(onto.min.x + 6.0, onto.center().y);
    h.event(egui::Event::PointerMoved(at));
    h.step();
    h.event(button(at, primary, false));
    settle(&mut h);
    assert_eq!(map_names(&h), ["World", "M3", "M2"]);
    // A right-click over World's left half during the drag: no drop there, and the drag ends, so
    // letting go there afterwards moves nothing either.
    let from = strip_tab(&h, "M2").rect().center();
    let onto = strip_tab(&h, "World").rect();
    let at = egui::pos2(onto.min.x + 6.0, onto.center().y);
    h.event(egui::Event::PointerMoved(from));
    h.event(button(from, primary, true));
    h.step();
    for i in 1..=6 {
        h.event(egui::Event::PointerMoved(from + (at - from) * (i as f32 / 6.0)));
        h.step();
    }
    h.event(button(at, egui::PointerButton::Secondary, true));
    h.step();
    h.event(button(at, egui::PointerButton::Secondary, false));
    h.step();
    assert_eq!(map_names(&h), ["World", "M3", "M2"], "not on the right button");
    h.event(button(at, primary, false));
    settle(&mut h);
    assert_eq!(map_names(&h), ["World", "M3", "M2"], "the drag ended");
}

/// Move Up and Move Down in a map's or layout's menu, on its tab or in the Browser, move it one
/// place; the first can't go up nor the last down (#2802).
#[test]
fn move_up_and_down_in_the_map_and_layout_menus_reorder_them() {
    let mut h = harness();
    h.state_mut().run("map.new", json!({"name": "M2"})).unwrap();
    for n in ["L1", "L2"] {
        h.state_mut().run("layout.new", json!({"name": n})).unwrap();
    }
    activate_world(&mut h);
    // On a tab.
    strip_tab(&h, "World").click_secondary();
    settle(&mut h);
    h.get_by_label("Move Up").click();
    settle(&mut h);
    assert_eq!(map_names(&h), ["World", "M2"], "the first can't go up");
    h.key_press(egui::Key::Escape);
    settle(&mut h);
    strip_tab(&h, "World").click_secondary();
    settle(&mut h);
    h.get_by_label("Move Down").click();
    settle(&mut h);
    assert_eq!(map_names(&h), ["M2", "World"]);
    assert_eq!(active_view(&h), "World");
    // In the Browser.
    h.state_mut().run("ui.pane.catalog", json!(null)).unwrap();
    settle(&mut h);
    let row = strip_row(&h);
    h.query_all_by_label("L2").find(|n| (n.rect().center().y - row).abs() > 8.0).expect("L2 in the Browser").click_secondary();
    settle(&mut h);
    h.get_by_label("Move Up").click();
    settle(&mut h);
    assert_eq!(layout_names(&h), ["L2", "L1"]);
    h.state_mut().run("edit.undo", json!(null)).unwrap();
    assert_eq!(layout_names(&h), ["L1", "L2"]);
}

/// The Browser's row for the map or layout `name` (the strip has a tab with the same name).
fn browser_row(h: &egui_kittest::Harness<'_, RustGisApp>, name: &str) -> egui::Rect {
    let row = strip_row(h);
    h.query_all_by_label(name)
        .map(|n| n.rect())
        .find(|r| (r.center().y - row).abs() > 8.0)
        .unwrap_or_else(|| panic!("no Browser row {name}"))
}

/// Dragging a map or layout row in the Browser to another place among its kind changes the
/// project's order in one undo step, as its tab does; let go where it was, over the other kind or
/// with another button, it moves nothing, and a click still opens it (#2829).
#[test]
fn dragging_browser_rows_reorders_maps_or_layouts_in_one_undo_step() {
    let mut h = harness();
    h.state_mut().run("ui.pane.catalog", json!(null)).unwrap();
    activate_world(&mut h);
    let depth = h.state().session.undo_depth();
    // The only map: nowhere to go.
    let at = browser_row(&h, "World").center();
    drag(&mut h, at, at + egui::vec2(0.0, 40.0), 0);
    assert_eq!((map_names(&h), h.state().session.undo_depth()), (vec!["World".to_string()], depth));
    for n in ["M2", "M3"] {
        h.state_mut().run("map.new", json!({"name": n})).unwrap();
    }
    for n in ["L1", "L2"] {
        h.state_mut().run("layout.new", json!({"name": n})).unwrap();
    }
    activate_world(&mut h);
    let depth = h.state().session.undo_depth();
    // M3 onto the upper half of World's row: first.
    let (from, onto) = (browser_row(&h, "M3").center(), browser_row(&h, "World"));
    drag(&mut h, from, egui::pos2(onto.center().x, onto.min.y + 3.0), 0);
    assert_eq!(map_names(&h), ["M3", "World", "M2"]);
    assert_eq!(h.state().session.undo_depth(), depth + 1);
    assert_eq!(active_view(&h), "World", "the map in view stays in view");
    // Let go within its own row (a drag, past egui's click distance), over the layouts, or dragged
    // with the secondary button: nothing.
    let at = browser_row(&h, "M2").center();
    drag(&mut h, at, at + egui::vec2(0.0, 8.0), 0);
    assert_eq!(active_view(&h), "World", "a drag, not a click");
    let layout = browser_row(&h, "L1").center();
    drag(&mut h, at, layout, 0);
    let secondary = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let top = browser_row(&h, "M3");
    let to = egui::pos2(top.center().x, top.min.y + 3.0);
    h.event(egui::Event::PointerMoved(at));
    h.event(secondary(at, true));
    h.step();
    for i in 1..=6 {
        h.event(egui::Event::PointerMoved(at + (to - at) * (i as f32 / 6.0)));
        h.step();
    }
    h.event(secondary(to, false));
    settle(&mut h);
    h.key_press(egui::Key::Escape);
    settle(&mut h);
    assert_eq!((map_names(&h), h.state().session.undo_depth()), (vec!["M3".to_string(), "World".into(), "M2".into()], depth + 1));
    // L1 onto the lower half of L2's row: last.
    let (from, onto) = (browser_row(&h, "L1").center(), browser_row(&h, "L2"));
    drag(&mut h, from, egui::pos2(onto.center().x, onto.max.y - 3.0), 0);
    assert_eq!((layout_names(&h), h.state().session.undo_depth()), (vec!["L2".to_string(), "L1".into()], depth + 2));
    h.state_mut().run("edit.undo", json!(null)).unwrap();
    settle(&mut h);
    assert_eq!(layout_names(&h), ["L1", "L2"]);
    // A click still opens it.
    let row = strip_row(&h);
    h.query_all_by_label("M2").find(|n| (n.rect().center().y - row).abs() > 8.0).expect("M2 in the Browser").click();
    settle(&mut h);
    assert_eq!(active_view(&h), "M2");
}

/// Every shape the last frame drew, nested ones flattened.
fn drawn_shapes(h: &egui_kittest::Harness<'_, RustGisApp>) -> Vec<egui::Shape> {
    fn flatten(s: &egui::Shape, out: &mut Vec<egui::Shape>) {
        match s {
            egui::Shape::Vec(v) => v.iter().for_each(|s| flatten(s, out)),
            s => out.push(s.clone()),
        }
    }
    let mut out = Vec::new();
    h.output().shapes.iter().for_each(|c| flatten(&c.shape, &mut out));
    out
}

/// While a Browser row is dragged it is filled, as a tab and a layer are, and the line where it
/// would land spans the list, not just the name of the last row; let go, the fill goes (#2956).
#[test]
fn a_browser_row_being_dragged_is_filled_and_its_drop_line_spans_the_list() {
    let mut h = harness();
    h.state_mut().run("ui.pane.catalog", json!(null)).unwrap();
    activate_world(&mut h);
    for n in ["M2", "M3"] {
        h.state_mut().run("map.new", json!({"name": n})).unwrap();
    }
    for n in ["L1", "L2"] {
        h.state_mut().run("layout.new", json!({"name": n})).unwrap();
    }
    activate_world(&mut h);
    settle(&mut h);
    let t = rustgis_ui_egui::theme::Tokens::get(&h.ctx);
    // Rects of at least this width are a row's fill or a line across the list: a name is narrower.
    let wide = 120.0;
    let fills = |h: &egui_kittest::Harness<'_, RustGisApp>, y: f32| {
        drawn_shapes(h)
            .iter()
            .filter(|s| matches!(s, egui::Shape::Rect(r) if r.fill == t.hover && r.rect.width() >= wide && r.rect.y_range().contains(y)))
            .count()
    };
    let lines = |h: &egui_kittest::Harness<'_, RustGisApp>| {
        let across = |s: &egui::Shape| match s {
            egui::Shape::LineSegment { points, stroke } => {
                stroke.color == t.accent && stroke.width == 2.0 && points[0].y == points[1].y && (points[0].x - points[1].x).abs() >= wide
            }
            _ => false,
        };
        drawn_shapes(h).iter().filter(|s| across(s)).count()
    };
    let button =
        |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    // `dragged` held over the upper half of `onto`'s row: `dragged` filled, one line across the list.
    // Then let go (the pointer leaves) and nothing stays marked.
    let hold_and_drop = |h: &mut egui_kittest::Harness<'_, RustGisApp>, dragged: &str, onto: &str| {
        let (row, target) = (browser_row(h, dragged), browser_row(h, onto));
        assert_eq!((fills(h, row.center().y), lines(h)), (0, 0), "nothing marked before a drag");
        let (from, to) = (row.center(), egui::pos2(target.center().x, target.min.y + 3.0));
        h.event(egui::Event::PointerMoved(from));
        h.event(button(from, true));
        h.step();
        for i in 1..=6 {
            h.event(egui::Event::PointerMoved(from + (to - from) * (i as f32 / 6.0)));
            h.step();
        }
        h.event(egui::Event::PointerMoved(to));
        h.step();
        assert_eq!(fills(h, row.center().y), 1, "{dragged} being dragged is filled");
        assert_eq!(lines(h), 1, "the drop line spans the list");
        h.event(button(to, false));
        settle(h);
        h.event(egui::Event::PointerMoved(egui::pos2(5.0, 5.0)));
        settle(h);
        let moved = browser_row(h, dragged);
        assert_eq!((fills(h, moved.center().y), lines(h)), (0, 0), "nothing marked once let go");
    };
    hold_and_drop(&mut h, "M3", "World");
    assert_eq!(map_names(&h), ["M3", "World", "M2"]);
    // The map in view is dragged like any other.
    hold_and_drop(&mut h, "World", "M3");
    assert_eq!(map_names(&h), ["World", "M3", "M2"]);
    hold_and_drop(&mut h, "L2", "L1");
    assert_eq!(layout_names(&h), ["L2", "L1"]);
}

/// The bottom edge of the side pane's list around `from`, where its scroll bar ends (the map is
/// right of the pane, past 250 points).
fn list_bottom(h: &egui_kittest::Harness<'_, RustGisApp>, from: egui::Pos2) -> f32 {
    h.query_all_by_role(egui::accesskit::Role::ScrollBar)
        .map(|n| n.rect())
        .find(|r| r.max.x < from.x + 250.0)
        .expect("the pane's scroll bar")
        .max
        .y
}

/// Held near the Browser's bottom edge, a dragged map row scrolls the list down past the rows in
/// view, and lands there when let go (#2829).
#[test]
fn a_row_dragged_to_the_edge_of_a_long_browser_scrolls_it() {
    let mut h = harness();
    h.set_size(egui::vec2(900.0, 600.0));
    for i in 1..=40 {
        h.state_mut().run("map.new", json!({"name": format!("Row Map {i}")})).unwrap();
    }
    h.state_mut().run("ui.pane.catalog", json!(null)).unwrap();
    activate_world(&mut h);
    let from = browser_row(&h, "World").center();
    let bottom = list_bottom(&h, from);
    let in_view = map_names(&h).iter().position(|n| browser_row(&h, n).max.y > bottom).expect("more maps than fit");
    // A few frames: each scrolls up to 60 points here (the harness steps a quarter second), and
    // held longer the list reaches its end and the pointer is past the maps, over Toolboxes.
    drag(&mut h, from, egui::pos2(from.x, bottom - 6.0), 5);
    let landed = map_names(&h).iter().position(|n| n == "World").unwrap();
    assert!(landed > in_view, "World landed at {landed}, past the {in_view} rows first in view");
}

/// Held near the Layers pane's bottom edge, a dragged layer scrolls the list down: the rows move
/// up (#2957).
#[test]
fn a_layer_dragged_to_the_edge_of_a_long_layers_pane_scrolls_it() {
    use rustgis_ui_egui::rustgis_engine::data::{Dataset, GeometryType};
    let mut h = harness();
    h.set_size(egui::vec2(900.0, 600.0));
    for i in 1..=40 {
        h.state_mut().session.map_mut().add_dataset(Dataset::new(format!("Row Layer {i}"), GeometryType::Point, vec![]));
    }
    settle(&mut h);
    let row = |h: &egui_kittest::Harness<'_, RustGisApp>, name: &str| h.get_by_label(name).rect();
    let from = row(&h, "Row Layer 40").center();
    let bottom = list_bottom(&h, from);
    let before = row(&h, "Row Layer 30").min.y;
    // A few frames, held near the bottom: each scrolls up to 60 points here (the harness steps a
    // quarter second).
    drag(&mut h, from, egui::pos2(from.x, bottom - 6.0), 5);
    let after = row(&h, "Row Layer 30").min.y;
    assert!(after < before - 20.0, "the rows moved up from {before} to {after}");
}

#[test]
fn plugins_install_from_a_file_after_a_prompt() {
    let _turn = PLUGINS.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("rustgis-ui-plugins-{}", std::process::id()));
    rustgis_ui_egui::rustgis_engine::plugins::store::set_dir(Some(dir.join("installed")));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("ui-test.rgplugin");
    std::fs::write(&file, rustgis_ui_egui::rustgis_engine::plugins::testing::package("ui-test", &["edit"])).unwrap();
    let mut h = harness();
    for _ in 0..4 {
        h.step();
    }
    h.state_mut().run("ui.installPlugin", json!({"path": file.display().to_string()})).unwrap();
    h.step();
    h.step();
    assert!(h.state().plugins.confirm.is_some(), "asks first");
    assert!(rustgis_ui_egui::rustgis_engine::plugins::get("ui-test").is_none());
    h.get_by_label("Install").click();
    h.step();
    h.step();
    assert!(rustgis_ui_egui::rustgis_engine::plugins::get("ui-test").is_some());
    // Its commands are on the Plugins tab, and run from there.
    h.state_mut().ui.tab = "Plugins".into();
    h.step();
    h.step();
    h.get_by_label("Hello").click();
    h.step();
    // Its tools: a button on the Plugins tab, and listed in the Tools pane.
    h.get_by_label("Make Points").click();
    h.step();
    h.step();
    assert_eq!(h.state().gp.tool, Some("plugin:ui-test/m"));
    h.state_mut().gp.tool = None;
    h.step();
    h.step();
    // On the ribbon and in the pane's Plugins section.
    assert_eq!(h.query_all_by_label("Select Two").count(), 2);
    for tab in ["installed", "browse", "settings"] {
        // An unreachable registry is an error in the window, not a crash.
        h.state_mut().run("ui.plugins", json!({"open": true, "tab": tab, "registry": "http://localhost:9/registry.json"})).unwrap();
        h.step();
        h.step();
    }
    // The Tools pane has an Uninstall of its own when a GeoLibre runner is installed on this
    // machine: closed, the only one is the plugin's.
    h.state_mut().ui.right = None;
    h.state_mut().run("ui.plugins", json!({"open": true, "tab": "installed"})).unwrap();
    h.step();
    h.get_by_label("Uninstall").click();
    h.step();
    assert!(rustgis_ui_egui::rustgis_engine::plugins::get("ui-test").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn plugins_can_have_a_tab_of_their_own() {
    let _turn = PLUGINS.lock().unwrap_or_else(|e| e.into_inner());
    use rustgis_ui_egui::rustgis_engine::plugins as rp;
    let mut m: serde_json::Value = serde_json::from_str(&rp::testing::manifest("ui-tab", &[])).unwrap();
    // Its own names, so the other tests (which share the loaded plugins) don't see them.
    m["commands"][0]["label"] = json!("Tab Hello");
    m["tools"][0]["name"] = json!("Tab Points");
    m["tools"][1]["name"] = json!("Tab Select");
    // Commands whose data needs a sign-in (#2378): a key on the button and on the menu row.
    for c in m["commands"].as_array_mut().unwrap() {
        c["login"] = json!("earthdata");
    }
    m["tab"] = json!({"label": "Hello Tab", "groups": [
        {"label": "Things", "items": ["h", "tool:m", {"menu": "More", "items": ["e", "tool:x"]}]}
    ]});
    let pkg = rp::testing::zip_of(&[("plugin.json", m.to_string().as_bytes()), ("plugin.wasm", &rp::testing::wasm())]);
    rp::load(rp::Package::from_zip(&pkg).unwrap(), "test").unwrap();
    let mut h = harness();
    for _ in 0..4 {
        h.step();
    }
    // Its tab is in the tab strip; its buttons are there, not on the Plugins tab.
    h.state_mut().ui.tab = "Plugins".into();
    h.step();
    h.step();
    assert_eq!(h.query_all_by_label("Tab Points").count(), 0);
    h.state_mut().ui.tab = "plugin:ui-tab".into();
    h.step();
    h.step();
    h.get_by_label("Tab Hello").click();
    h.step();
    h.get_by_label("Tab Points").click();
    h.step();
    h.step();
    assert_eq!(h.state().gp.tool, Some("plugin:ui-tab/m"));
    h.get_by_label("More").click();
    for _ in 0..4 {
        h.step();
    }
    h.get_by_label("Tab Select").click();
    h.step();
    assert_eq!(h.state().gp.tool, Some("plugin:ui-tab/x"));
    // Hidden, then shown again, from Settings › Customize › Ribbon.
    h.state_mut().run("ui.customizeRibbon", json!({"tab": "plugin:ui-tab"})).unwrap();
    h.step();
    assert!(h.state().ui.hidden_tabs.contains(&"plugin:ui-tab".to_string()));
    h.state_mut().run("ui.customizeRibbon", json!({"tab": "plugin:ui-tab"})).unwrap();
    // So does one group of it, by its label (#5462).
    h.state_mut().ui.tab = "plugin:ui-tab".into();
    h.state_mut().run("ui.customizeRibbon", json!({"tab": "plugin:ui-tab", "group": "Things"})).unwrap();
    h.step();
    h.step();
    assert_eq!(h.query_all_by_label("Tab Hello").count(), 0);
    h.state_mut().run("ui.customizeRibbon", json!({"tab": "plugin:ui-tab", "group": "Things"})).unwrap();
    h.step();
    h.step();
    assert_eq!(h.query_all_by_label("Tab Hello").count(), 1);
    // And the group of a plugin without a tab of its own, on the Plugins tab, by the plugin's id.
    let mut shared: serde_json::Value = serde_json::from_str(&rp::testing::manifest("ui-shared", &[])).unwrap();
    shared["commands"][0]["label"] = json!("Shared Hello");
    let pkg = rp::testing::zip_of(&[("plugin.json", shared.to_string().as_bytes()), ("plugin.wasm", &rp::testing::wasm())]);
    rp::load(rp::Package::from_zip(&pkg).unwrap(), "test").unwrap();
    h.state_mut().ui.tab = "Plugins".into();
    h.step();
    h.step();
    assert_eq!(h.query_all_by_label("Shared Hello").count(), 1);
    h.state_mut().run("ui.customizeRibbon", json!({"tab": "Plugins", "group": "plugin:ui-shared"})).unwrap();
    h.step();
    h.step();
    assert_eq!(h.query_all_by_label("Shared Hello").count(), 0);
    rp::unload("ui-shared");
    // A disabled plugin's tab goes, and the ribbon falls back to the Plugins tab.
    h.state_mut().ui.tab = "plugin:ui-tab".into();
    rp::set_enabled("ui-tab", false).unwrap();
    h.step();
    h.step();
    assert_eq!(h.state().ui.tab, "Plugins");
    rp::unload("ui-tab");
}

/// A plugin's toolbox path (`A. Grid › Variograms`) nests in the Tools pane, whatever the order of
/// its tools: one group per path, not one per run of neighbours (#3022).
#[test]
fn plugin_tools_nest_by_their_toolbox_path() {
    let _turn = PLUGINS.lock().unwrap_or_else(|e| e.into_inner());
    use egui::accesskit::Role;
    use rustgis_ui_egui::rustgis_engine::plugins as rp;
    let mut m: serde_json::Value = serde_json::from_str(&rp::testing::manifest("ui-nest", &[])).unwrap();
    let tool = |id: &str, name: &str, toolbox: &str| json!({"id": id, "name": name, "toolbox": toolbox, "params": []});
    // Tools of one toolbox are not next to each other; one has none, one only separators.
    m["tools"] = json!([
        tool("v1", "Nest Variogram One", "A. Grid › Variograms"),
        tool("c1", "Nest Contours", "B. Topography"),
        tool("e1", "Nest Example", "A. Grid › Examples"),
        tool("v2", "Nest Variogram Two", "A. Grid › Variograms"),
        tool("n1", "Nest Unplaced", ""),
        tool("s1", "Nest Loose", " ›  › "),
    ]);
    let pkg = rp::testing::zip_of(&[("plugin.json", m.to_string().as_bytes()), ("plugin.wasm", &rp::testing::wasm())]);
    rp::load(rp::Package::from_zip(&pkg).unwrap(), "test").unwrap();
    let mut h = harness_with_size(egui::vec2(1400.0, 2000.0));
    h.state_mut().run("ui.pane.geoprocessing", json!(null)).unwrap();
    for _ in 0..4 {
        h.step();
    }
    let headers =
        |h: &egui_kittest::Harness<'_, RustGisApp>, label: &str| h.query_all_by_role_and_label(Role::DisclosureTriangle, label).count();
    // The parent of both nested groups, once; the groups under it, once each.
    assert_eq!(headers(&h, "A. Grid (3)"), 1);
    assert_eq!(headers(&h, "B. Topography (1)"), 1);
    assert_eq!(headers(&h, "Test ui-nest (1)"), 1, "no toolbox: named after the plugin");
    assert_eq!(headers(&h, "Variograms"), 1);
    assert_eq!(headers(&h, "Examples"), 1);
    assert_eq!(h.query_all_by_label("Nest Variogram One").count(), 0, "a nested group opens when asked");
    h.get_by_role_and_label(Role::DisclosureTriangle, "Variograms").click();
    h.run();
    assert_eq!(h.query_all_by_label("Nest Variogram One").count(), 1);
    assert_eq!(h.query_all_by_label("Nest Variogram Two").count(), 1);
    assert_eq!(h.query_all_by_label("Nest Contours").count(), 1);
    assert_eq!(h.query_all_by_label("Nest Loose").count(), 1);
    rp::unload("ui-nest");
}

/// A nested group drawn closed while browsing opens when the user then searches, so the matches
/// show; clearing the search brings back the closed group (#3022).
#[test]
fn plugin_tool_groups_open_when_searching() {
    let _turn = PLUGINS.lock().unwrap_or_else(|e| e.into_inner());
    use egui::accesskit::Role;
    use rustgis_ui_egui::rustgis_engine::plugins as rp;
    let mut m: serde_json::Value = serde_json::from_str(&rp::testing::manifest("ui-find", &[])).unwrap();
    m["tools"] = json!([
        {"id": "v1", "name": "Find Variogram One", "toolbox": "A. Grid › Variograms", "params": []},
        {"id": "e1", "name": "Find Example", "toolbox": "A. Grid › Examples", "params": []},
    ]);
    let pkg = rp::testing::zip_of(&[("plugin.json", m.to_string().as_bytes()), ("plugin.wasm", &rp::testing::wasm())]);
    rp::load(rp::Package::from_zip(&pkg).unwrap(), "test").unwrap();
    let mut h = harness_with_size(egui::vec2(1400.0, 2000.0));
    h.state_mut().run("ui.pane.geoprocessing", json!(null)).unwrap();
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(h.query_all_by_role_and_label(Role::DisclosureTriangle, "Variograms").count(), 1);
    assert_eq!(h.query_all_by_label("Find Variogram One").count(), 0, "closed while browsing");
    h.state_mut().gp.search = "Variogram One".into();
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(h.query_all_by_label("Find Variogram One").count(), 1, "open while searching");
    assert_eq!(h.query_all_by_label("Find Example").count(), 0, "not a match");
    h.state_mut().gp.search.clear();
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(h.query_all_by_label("Find Variogram One").count(), 0, "closed again after the search");
    rp::unload("ui-find");
}

#[test]
fn plugin_small_ribbon_columns_and_nested_menus_preserve_actions() {
    if in_own_process("plugin_small_ribbon_columns_and_nested_menus_preserve_actions") {
        return;
    }
    let _turn = PLUGINS.lock().unwrap_or_else(|e| e.into_inner());
    use rustgis_ui_egui::rustgis_engine::plugins as rp;
    let mut m: serde_json::Value = serde_json::from_str(&rp::testing::manifest("ui-small", &[])).unwrap();
    m["commands"] = json!([
        {"id": "e", "label": "Compact Error", "login": "copernicus"},
        {"id": "h", "label": "Width Probe", "login": "arcgis"},
        {"id": "h-large", "label": "Default Large"}
    ]);
    m["tools"][0]["name"] = json!("Compact Points");
    m["tools"][1]["name"] = json!("Compact Select");
    m["panel"] = json!({"title": "Compact Panel", "items": [
        {"kind": "text", "id": "marker", "label": "Compact panel marker", "text": "Panel is open"}
    ]});
    m["i18n"] = json!({"de": {
        "Width Probe": "Eine besonders lange\nübersetzte Beschriftung für diese Schaltfläche",
        "Nested Tools": "Nested\nTools"
    }});
    m["tab"] = json!({"label": "Compact Tab", "groups": [
        {"label": "Compact controls", "layout": "small", "items": [
            "e", "h", "tool:m", "tool:x",
            {"menu": "Inherited Menu", "items": [
                {"menu": "Nested Tools", "layout": "large", "items": ["tool:x"]}
            ]},
            {"menu": "Large Override", "layout": "large", "items": ["h"]},
            "panel"
        ]},
        {"label": "Mixed controls", "items": [
            "h-large",
            {"menu": "Small Override", "layout": "small", "items": [
                {"menu": "Nested\nCommand", "items": ["e"]}
            ]},
            {"menu": "Small Neighbor", "layout": "small", "items": ["h"]}
        ]}
    ]});
    let pkg = rp::testing::zip_of(&[("plugin.json", m.to_string().as_bytes()), ("plugin.wasm", &rp::testing::wasm())]);
    rp::load(rp::Package::from_zip(&pkg).unwrap(), "test").unwrap();
    let _unload = Unload("ui-small");
    let mut h = harness();
    h.set_size(egui::vec2(2400.0, 860.0));
    h.state_mut().run("ui.language", json!({"code": "en"})).unwrap();
    h.state_mut().ui.tab = "plugin:ui-small".into();
    h.run_steps(4);
    let english_width = h.get_by_label("Width Probe").rect().width();
    h.state_mut().run("ui.language", json!({"code": "de"})).unwrap();
    h.run_steps(4);
    let error = h.get_by_label("Compact Error").rect();
    let wide = h.get_by_label("Eine besonders lange übersetzte Beschriftung für diese Schaltfläche").rect();
    let points = h.get_by_label("Compact Points").rect();
    let select = h.get_by_label("Compact Select").rect();
    let inherited = h.get_by_label("Inherited Menu").rect();
    let large = h.get_by_label("Large Override").rect();
    let panel = h.get_by_label("Compact Panel").rect();
    assert!(wide.width() > english_width + 80.0, "the translated label must determine the control's width");
    // The widest control is deliberately in the middle of the first column.
    assert!((error.left() - wide.left()).abs() < 1.0 && (wide.left() - points.left()).abs() < 1.0);
    assert!(error.bottom() <= wide.top() && wide.bottom() <= points.top(), "small controls stack vertically");
    assert!((select.top() - error.top()).abs() < 1.0, "the fourth entry starts a new column");
    for first in [error, wide, points] {
        assert!(first.right() <= select.left(), "the next column must clear every translated label: {first:?} / {select:?}");
    }
    assert!((inherited.left() - select.left()).abs() < 1.0 && select.bottom() <= inherited.top());
    assert!((inherited.height() - error.height()).abs() < 1.0, "a menu inherits the small group layout");
    assert!(select.right().max(inherited.right()) <= large.left(), "the large override follows the compact run");
    assert!(large.height() > 2.0 * error.height(), "an explicitly large menu stays large in a small group");
    assert!(large.right() <= panel.left() && (panel.top() - error.top()).abs() < 1.0, "a large control breaks the small run");
    let default_large = h.get_by_label("Default Large").rect();
    let small_override = h.get_by_label("Small Override").rect();
    let small_neighbor = h.get_by_label("Small Neighbor").rect();
    assert!(default_large.height() > 2.0 * small_override.height(), "an unspecified group layout remains large");
    assert!(default_large.right() <= small_override.left());
    assert!((small_override.left() - small_neighbor.left()).abs() < 1.0 && small_override.bottom() <= small_neighbor.top());
    assert!((small_override.height() - error.height()).abs() < 1.0, "menu-level small overrides stack in a large group");

    let mark = h.state().session.notice_mark();
    h.get_by_label("Compact Error").click();
    h.run_steps(3);
    assert!(h.state().session.notices_since(mark).iter().any(|n| n.error && n.text.contains("nope")));
    h.get_by_label("Compact Points").click();
    h.run_steps(3);
    assert_eq!(h.state().gp.tool, Some("plugin:ui-small/m"));
    h.get_by_label("Compact Select").click();
    h.run_steps(3);
    assert_eq!(h.state().gp.tool, Some("plugin:ui-small/x"));
    h.get_by_label("Compact Points").click();
    h.run_steps(3);
    assert_eq!(h.state().gp.tool, Some("plugin:ui-small/m"));
    h.get_by_label("Inherited Menu").click();
    h.run_steps(4);
    let nested_tools = h.get_by_label("Nested Tools");
    let submenu_height = nested_tools.rect().height();
    nested_tools.click();
    h.run_steps(4);
    // Choose the popup row, not the identically named ribbon button.
    let nested_select = h.query_all_by_label("Compact Select").find(|n| n.rect().top() > inherited.bottom()).unwrap();
    assert!(nested_select.rect().height() < large.height(), "nested entries remain ordinary menu rows");
    assert!((submenu_height - nested_select.rect().height()).abs() < 1.0, "translated submenu labels must stay on one standard-height row");
    nested_select.click();
    h.run_steps(3);
    assert_eq!(h.state().gp.tool, Some("plugin:ui-small/x"), "the nested leaf must activate its tool");
    h.get_by_label("Small Override").click();
    h.run_steps(4);
    h.get_by_label("Nested Command").click();
    h.run_steps(4);
    let mark = h.state().session.notice_mark();
    h.query_all_by_label("Compact Error").find(|n| n.rect().top() > small_override.bottom()).unwrap().click();
    h.run_steps(3);
    assert!(h.state().session.notices_since(mark).iter().any(|n| n.error && n.text.contains("nope")), "the nested command must run");
    h.get_by_label("Compact Panel").click();
    h.run_steps(3);
    assert_eq!(h.state().ui.right, Some(rustgis_ui_egui::RightPane::Plugin));
    h.get_by_label("Panel is open");
    h.query_all_by_label("Compact Panel").find(|n| n.rect().top() < panel.bottom()).unwrap().click();
    h.run_steps(3);
    assert_ne!(h.state().ui.right, Some(rustgis_ui_egui::RightPane::Plugin));
    assert!(h.query_by_label("Panel is open").is_none(), "the compact panel button still toggles its pane");
}

/// A second click begun while the first waits to start: the command waits for its release, and
/// that click finds it still waiting, so it runs once.
#[test]
fn a_second_click_on_a_plugin_command_about_to_start_runs_it_once() {
    let _turn = PLUGINS.lock().unwrap_or_else(|e| e.into_inner());
    use rustgis_ui_egui::rustgis_engine::plugins as rp;
    let mut m: serde_json::Value = serde_json::from_str(&rp::testing::manifest("ui-again", &[])).unwrap();
    m["commands"] = json!([{"id": "e", "label": "Again Error"}]);
    m["tab"] = json!({"label": "Again Tab", "groups": [{"label": "Again", "items": ["e"]}]});
    let pkg = rp::testing::zip_of(&[("plugin.json", m.to_string().as_bytes()), ("plugin.wasm", &rp::testing::wasm())]);
    rp::load(rp::Package::from_zip(&pkg).unwrap(), "test").unwrap();
    let mut h = harness();
    h.state_mut().ui.tab = "plugin:ui-again".into();
    h.run_steps(4);
    let mark = h.state().session.notice_mark();
    let at = h.get_by_label("Again Error").rect().center();
    let button =
        |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    h.get_by_label("Again Error").click();
    h.step();
    h.event(button(true));
    // Two frames are 0.5 s here (`step_dt`), so it is still a click (`max_click_duration`).
    h.run_steps(2);
    h.event(button(false));
    h.run_steps(4);
    assert_eq!(h.state().session.notices_since(mark).iter().filter(|n| n.error && n.text.contains("nope")).count(), 1);
    rp::unload("ui-again");
}

#[test]
fn browse_lists_thousands_of_plugins_quickly() {
    use rustgis_ui_egui::rustgis_engine::plugins::registry;
    let _turn = PLUGINS.lock().unwrap_or_else(|e| e.into_inner());
    let sha = "a".repeat(64);
    let list: Vec<serde_json::Value> = (0..5000)
        .map(|i| {
            let cat = ["Vector", "Raster", "Terrain"][i % 3];
            json!({"id": format!("fake-{i:04}"), "name": format!("Plugin {i}"), "version": "1.0.0",
                "description": format!("Does many things with data for plugin number {i}. ").repeat(3), "author": format!("Author {}", i % 97),
                "categories": [cat, "Utilities"], "package": format!("https://packages.example.com/fake-{i}.rgplugin"),
                "sha256": sha, "size": 123_456, "permissions": ["edit"]})
        })
        .collect();
    let entries = registry::parse(&json!({"plugins": list}).to_string(), "https://plugins.rustgis.app/registry.json").unwrap();
    assert_eq!(entries.len(), 5000);
    let mut h = harness();
    for _ in 0..4 {
        h.step();
    }
    h.state_mut().plugins.set_registry(Some(Ok(entries)));
    h.state_mut().run("ui.plugins", json!({"open": true, "tab": "browse"})).unwrap();
    h.step();
    // What it opened shows on the next frame.
    h.step();
    let _ = h.get_by_label("5000 plugins");
    // Only the visible rows are laid out, so a frame stays cheap with thousands of plugins
    // (about 1 ms in a release build; it was over 100 ms when every card was drawn). The bound
    // is loose for debug builds on busy machines.
    let t0 = std::time::Instant::now();
    for _ in 0..10 {
        h.step();
    }
    let per_frame = t0.elapsed() / 10;
    assert!(per_frame < std::time::Duration::from_millis(100), "{per_frame:?} per frame");
    // Search and the category filter narrow the list.
    h.state_mut().plugins.filter = "plugin 4999".into();
    h.step();
    h.step();
    let _ = h.get_by_label("1 of 5000 plugins");
    h.state_mut().plugins.filter = String::new();
    h.state_mut().plugins.category = "Terrain".into();
    h.step();
    h.step();
    let _ = h.get_by_label("1666 of 5000 plugins");
    // A new registry of the same size replaces what is listed (the cache follows the registry,
    // not its allocation).
    h.state_mut().plugins.category = String::new();
    let two = |a: &str, b: &str| {
        let list: Vec<serde_json::Value> = [a, b]
            .iter()
            .map(|n| json!({"id": n.to_lowercase(), "name": n, "version": "1.0.0", "package": "https://packages.example.com/x.rgplugin", "sha256": sha}))
            .collect();
        registry::parse(&json!({"plugins": list}).to_string(), "https://plugins.rustgis.app/registry.json").unwrap()
    };
    h.state_mut().plugins.set_registry(Some(Ok(two("Alpha", "Beta"))));
    h.step();
    h.step();
    let _ = h.get_by_label("Alpha");
    h.state_mut().plugins.set_registry(Some(Ok(two("Gamma", "Delta"))));
    h.step();
    h.step();
    let _ = h.get_by_label("Gamma");
    assert!(h.query_by_label("Alpha").is_none());
    h.state_mut().plugins.set_registry(None);
    h.state_mut().plugins.open = false;
}

/// A pending CJK font download keeps the previous readable language; switching to a covered
/// alphabetic language remains immediate.
#[test]
fn language_switch_waits_for_its_font() {
    if std::env::var_os("RUSTGIS_LANGUAGE_SWITCH_TEST").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "language_switch_waits_for_its_font", "--nocapture"])
            .env("RUSTGIS_LANGUAGE_SWITCH_TEST", "1")
            .env("RUSTGIS_BUILTIN_FONTS", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    }

    let mut h = harness();
    // Keep downloads deterministic: a host with no installed CJK face stays pending.
    h.state_mut().services.fetch_font = Some(Box::new(|_| {}));
    h.ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
    h.state_mut().run("ui.language", json!({"code": "en"})).unwrap();
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(h.state().lang().code(), "en");
    h.state_mut().run("ui.language", json!({"code": "zh"})).unwrap();
    assert_eq!(h.state().chosen_lang().code(), "zh");
    h.step();
    assert_eq!(h.state().lang().code(), "en", "fonts installed this frame aren't active yet");
    h.step();
    assert_eq!(h.state().lang().code(), "en", "a deterministic pending download keeps readable English");
    // Back to an alphabetic language: nothing to wait for.
    h.state_mut().run("ui.language", json!({"code": "de"})).unwrap();
    h.step();
    assert_eq!(h.state().lang().code(), "de");
}

/// Settings › Start-up (discussion #81): the preferences are saved, a later start follows them,
/// a shell's overrides win, and the start is neither an edit to undo nor unsaved work.
#[test]
fn start_up_preferences() {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    let store: Arc<Mutex<HashMap<String, String>>> = Arc::default();
    let services = || {
        let (load, save) = (store.clone(), store.clone());
        rustgis_ui_egui::Services {
            load_pref: Some(Box::new(move |k| load.lock().unwrap().get(k).cloned())),
            save_pref: Some(Box::new(move |k, v| {
                save.lock().unwrap().insert(k.to_string(), v.to_string());
            })),
            ..Default::default()
        }
    };
    let mut app = RustGisApp::with_sample().with_services(services());
    assert!(app.run("ui.startup", json!({"projection": "nope"})).is_err());
    let r = app.run("ui.startup", json!({"blank": true, "projection": "epsg:3010"})).unwrap();
    assert_eq!(
        r,
        json!({"blank": true, "project": "blank", "lastProject": null, "projection": "EPSG:3010", "extent": null, "basemap": "theme", "color": null})
    );
    assert_eq!(store.lock().unwrap().get("start_project").map(String::as_str), Some("blank"));

    let mut app = RustGisApp::with_sample().with_services(services());
    app.start(&Default::default()).unwrap();
    assert!(app.session.map().layers.is_empty());
    assert_eq!(app.session.map().projection.code(), "EPSG:3010");
    assert!(!app.session.dirty() && !app.session.can_undo());

    // The web app's `?projection=robinson` without `?blank`: the sample still goes when the
    // preference says blank; an explicit `Some(false)` keeps it.
    let mut app = RustGisApp::with_sample().with_services(services());
    let start = |blank, projection: &str, extent: Option<&str>| rustgis_ui_egui::Start {
        blank,
        projection: Some(projection.into()),
        extent: extent.map(String::from),
        after_crash: false,
    };
    app.start(&start(Some(false), "robinson", None)).unwrap();
    assert!(!app.session.map().layers.is_empty());
    assert_eq!(app.session.map().projection.code(), "robinson");
    assert!(app.start(&start(Some(false), "EPSG:4326", None)).is_err(), "degrees are refused");

    // A start extent: saved from the view, or given by the shell (`?extent=`).
    let mut app = RustGisApp::with_sample().with_services(services());
    app.start(&start(Some(true), "EPSG:3010", Some("10.5,55,24.5,69.5"))).unwrap();
    let view = app.session.run("map.extent", &json!(null)).unwrap();
    let e = rustgis_ui_egui::parse_extent(&view["extent"].as_array().unwrap().iter().map(|x| x.to_string()).collect::<Vec<_>>().join(","))
        .unwrap();
    assert!(e[0] < 11.0 && e[2] > 24.0 && e[1] < 55.5 && e[3] > 69.0, "Sweden is in view: {e:?}");
    assert!(e[2] - e[0] < 90.0 && e[3] - e[1] < 25.0, "and not the world: {e:?}");
    assert!(app.start(&start(None, "EPSG:3010", Some("10,60,5,50"))).is_err(), "west after east");
    app.run("ui.startup", json!({"extent": "view"})).unwrap();
    assert!(store.lock().unwrap().get("start_extent").is_some_and(|v| v.split(',').count() == 4));
    let mut again = RustGisApp::with_sample().with_services(services());
    assert!(again.ui.start_extent.is_some());
    again.start(&Default::default()).unwrap();
    assert!(again.run("ui.startup", json!({"extent": [1, 2]})).is_err());
    again.run("ui.startup", json!({"extent": null})).unwrap();
    assert_eq!(store.lock().unwrap().get("start_extent").map(String::as_str), Some(""));

    // Web Mercator is the default, stored as nothing.
    app.run("ui.startup", json!({"blank": false, "projection": "mercator"})).unwrap();
    assert_eq!(store.lock().unwrap().get("start_projection").map(String::as_str), Some(""));
}

#[test]
fn new_maps_start_on_the_chosen_basemap_and_colour() {
    use rustgis_engine::map::{Basemap, Rgba};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    let store: Arc<Mutex<HashMap<String, String>>> = Arc::default();
    let start = || {
        let (load, save) = (store.clone(), store.clone());
        RustGisApp::with_sample().with_services(rustgis_ui_egui::Services {
            load_pref: Some(Box::new(move |k| load.lock().unwrap().get(k).cloned())),
            save_pref: Some(Box::new(move |k, v| {
                save.lock().unwrap().insert(k.to_string(), v.to_string());
            })),
            ..Default::default()
        })
    };
    let saved = || store.lock().unwrap().get("start_basemap").cloned();
    let look = |app: &RustGisApp| (app.session.map().basemap, app.session.map().paper);
    let plum = Some(Rgba::rgb(0x66, 0x33, 0x44));

    // Refused whole: a basemap or colour there isn't, and a colour the basemap wouldn't draw.
    let mut app = start();
    let open = look(&app);
    for bad in [
        json!({"basemap": "nope"}),
        json!({"basemap": 1}),
        json!({"basemap": "blank\u{7}"}),
        json!({"color": "#663344"}),
        json!({"basemap": "ocean", "color": "#663344"}),
        json!({"basemap": "blank", "color": "#66334480"}),
        json!({"basemap": "blank", "extent": [1, 2]}),
    ] {
        assert!(app.run("ui.startup", bad.clone()).is_err(), "{bad}");
        assert_eq!((app.ui.start_basemap, saved()), (None, None), "{bad}");
    }

    // Chosen: the open map keeps its look, New Project and New Map take it.
    let r = app.run("ui.startup", json!({"basemap": "blank", "color": "#663344"})).unwrap();
    assert_eq!((&r["basemap"], &r["color"]), (&json!("blank"), &json!("#663344")));
    assert_eq!(saved().as_deref(), Some("blank #663344"));
    assert_eq!(look(&app), open);
    assert!(!app.session.dirty() && !app.session.can_undo());
    app.run("map.new", json!({})).unwrap();
    assert_eq!(look(&app), (Basemap::Blank, plum));
    app.run("project.new", json!({})).unwrap();
    assert_eq!(look(&app), (Basemap::Blank, plum));

    // The next start, with the sample or a blank map, and it is not an edit.
    for blank in [false, true] {
        let mut app = start();
        app.run("ui.startup", json!({"blank": blank})).unwrap();
        app.start(&Default::default()).unwrap();
        assert_eq!(app.session.map().layers.is_empty(), blank);
        assert_eq!(look(&app), (Basemap::Blank, plum));
        assert!(!app.session.dirty() && !app.session.can_undo());
    }

    // A dark theme doesn't take the place of a light basemap that was chosen.
    let mut app = start();
    app.run("ui.startup", json!({"blank": true, "basemap": "paper"})).unwrap();
    assert_eq!(saved().as_deref(), Some("paper"), "the colour goes with the blank basemap");
    app.start(&Default::default()).unwrap();
    app.ui.dark = true;
    app.run("map.new", json!({})).unwrap();
    assert_eq!(look(&app), (Basemap::Paper, None));
    app.run("ui.startup", json!({"basemap": "theme"})).unwrap();
    assert_eq!(saved().as_deref(), Some(""));
    app.run("map.new", json!({})).unwrap();
    assert_eq!(look(&app), (Basemap::Midnight, None));

    // What a newer version saved follows the theme, and is left as it is.
    store.lock().unwrap().insert("start_basemap".into(), "satellite".into());
    let mut app = start();
    assert_eq!(app.ui.start_basemap, None);
    app.run("ui.startup", json!({"color": null})).unwrap();
    assert_eq!(saved().as_deref(), Some("satellite"));
}

#[test]
fn connections_persist_and_import_once() {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    let old = json!({"saved":[
        {"kind":"service","name":"State WMS","address":"https://w.example/wms","extra":{"type":"wms"}},
        {"kind":"database","name":"Prod","address":"postgres:host=h dbname=g user=u"},
        {"kind":"database","name":"F","address":"/x/a.duckdb"}
    ]})
    .to_string();
    let old_s3 = json!([{"name":"Lake","endpoint":"","region":"eu-west-1","source":"profile","profile":"work"}]).to_string();
    let store =
        Arc::new(Mutex::new(HashMap::from([("data_sources".to_string(), old.clone()), ("s3_connections".to_string(), old_s3.clone())])));
    let services = || {
        let (load, save) = (store.clone(), store.clone());
        rustgis_ui_egui::Services {
            load_pref: Some(Box::new(move |k| load.lock().unwrap().get(k).cloned())),
            save_pref: Some(Box::new(move |k, v| {
                save.lock().unwrap().insert(k.to_string(), v.to_string());
            })),
            ..Default::default()
        }
    };
    let mut app = RustGisApp::with_sample().with_services(services());
    let kinds: Vec<_> = app.session.connections.connections.iter().map(|c| c.kind.as_str()).collect();
    assert_eq!(kinds, ["wms", "postgres", "s3"]);
    assert_eq!(app.session.connections.find("Lake").unwrap().options["credentials"], "profile");
    assert!(store.lock().unwrap().contains_key("connections"));
    assert_eq!(store.lock().unwrap()["data_sources"], old);
    assert_eq!(store.lock().unwrap()["s3_connections"], old_s3);
    app.run("connection.remove", json!({"id":"Prod"})).unwrap();
    let mut again = RustGisApp::with_sample().with_services(services());
    assert_eq!(again.session.connections.connections.len(), 2);
    assert!(again.session.connections.find("Prod").is_none());
    for id in ["State WMS", "Lake"] {
        again.run("connection.remove", json!({"id":id})).unwrap();
    }
    let empty = RustGisApp::with_sample().with_services(services());
    assert!(empty.session.connections.connections.is_empty(), "an empty saved list must not import again");
}

/// Saved data sources from a newer RustGIS (#1405): rows, fields and lists this version can't read
/// are said at start and survive recording a recent source; a preference that can't be read at
/// all stays byte for byte.
#[test]
fn saved_sources_from_a_newer_version_survive_recording_a_recent_one() {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("points.geojson");
    std::fs::write(
        &file,
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1,2]},"properties":{}}]}"#,
    )
    .unwrap();
    let future = json!({"kind": "gcs", "name": "Bucket", "address": "gs://b/a.tif"});
    let newer = json!({"favourites": [future.clone()], "recent": [{"kind": "file", "name": "R", "address": "/r.csv", "opened": 3}], "folders": ["/data"]})
        .to_string();
    for text in [newer, "[\"not\", \"an object\"]".to_string()] {
        let store = Arc::new(Mutex::new(HashMap::from([
            ("data_sources".to_string(), text.clone()),
            ("connections".to_string(), "{}".to_string()),
        ])));
        let (load, save) = (store.clone(), store.clone());
        let services = rustgis_ui_egui::Services {
            load_pref: Some(Box::new(move |k| load.lock().unwrap().get(k).cloned())),
            save_pref: Some(Box::new(move |k, v| {
                save.lock().unwrap().insert(k.to_string(), v.to_string());
            })),
            ..Default::default()
        };
        let mut app = RustGisApp::with_sample().with_services(services);
        app.run("layer.addData", json!({"path": file.display().to_string()})).unwrap();
        assert!(app.session.sources.recent.iter().any(|r| r.address.ends_with("points.geojson")), "{text}");
        let said: Vec<_> = app.session.notices_since(0).iter().map(|n| n.text.clone()).collect();
        assert!(said.iter().any(|t| t.contains("saved data source")), "{said:?}");
        let stored = store.lock().unwrap()["data_sources"].clone();
        if text.starts_with('[') {
            assert_eq!(stored, text, "a preference that can't be read stays as it was");
        } else {
            let stored: serde_json::Value = serde_json::from_str(&stored).unwrap();
            assert_eq!(stored["favourites"], json!([future]));
            assert_eq!(stored["folders"], json!(["/data"]));
            assert!(stored["recent"][0]["address"].as_str().unwrap().ends_with("points.geojson"));
            assert_eq!(stored["recent"][1]["opened"], 3);
        }
    }
}

/// Two windows of the desktop app keep the same data sources: each one's save reads what is
/// stored again and lays its own changes over it, so neither writes over the other's favorites,
/// and a source one removes stays removed.
type PrefStore = std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>;
type PrefOutcomes = std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<rustgis_ui_egui::PrefUpdate>>>;

/// A desktop window over a shared preferences store, its saves going through `update_pref`
/// as the desktop's do. `outcomes` scripts saves that don't happen (busy, failed), in turn.
fn window_over(store: &PrefStore, outcomes: &PrefOutcomes) -> RustGisApp {
    use rustgis_ui_egui::PrefUpdate;
    let (load, update, outcomes) = (store.clone(), store.clone(), outcomes.clone());
    let services = rustgis_ui_egui::Services {
        load_pref: Some(Box::new(move |k| load.lock().unwrap().get(k).cloned())),
        save_pref: Some(Box::new(|k, _| assert_ne!(k, "data_sources", "the desktop saves data sources through update_pref"))),
        update_pref: Some(Box::new(move |k, value| {
            if let Some(outcome) = outcomes.lock().unwrap().pop_front() {
                return outcome;
            }
            let mut store = update.lock().unwrap();
            match value(store.get(k).map(String::as_str)) {
                Some(next) => {
                    store.insert(k.to_string(), next);
                    PrefUpdate::Saved
                }
                None => PrefUpdate::Unchanged,
            }
        })),
        ..Default::default()
    };
    RustGisApp::with_sample().with_services(services)
}

fn stored_favorites(store: &PrefStore) -> Vec<String> {
    let text = store.lock().unwrap()["data_sources"].clone();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    v["favourites"].as_array().unwrap().iter().map(|f| f["address"].as_str().unwrap().to_string()).collect()
}

#[test]
fn two_windows_keep_each_others_data_sources() {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    let store: PrefStore = Arc::new(Mutex::new(HashMap::from([(
        "data_sources".to_string(),
        json!({"favourites": [{"kind": "file", "name": "Old", "address": "/old.csv"}]}).to_string(),
    )])));
    let outcomes = PrefOutcomes::default();
    let window = || window_over(&store, &outcomes);
    let favorite = |address: &str| json!({"kind": "file", "address": address});
    let (mut a, mut b) = (window(), window());
    a.run("sources.favourite", favorite("/a.csv")).unwrap();
    b.run("sources.favourite", favorite("/b.csv")).unwrap();
    let stored = || stored_favorites(&store);
    // Each window's own additions come first, as reading the stored ones put them.
    assert_eq!(stored(), ["/b.csv", "/a.csv", "/old.csv"]);
    a.run("sources.remove", json!({"list": "favourites", "kind": "file", "address": "/old.csv"})).unwrap();
    b.run("sources.favourite", favorite("/b2.csv")).unwrap();
    assert_eq!(stored(), ["/b.csv", "/a.csv", "/b2.csv"]);
    // The window that saved last lists the other's favorites too.
    let listed: Vec<_> = b.session.sources.favourites.iter().map(|f| f.address.as_str()).collect();
    assert_eq!(listed, ["/b.csv", "/a.csv", "/b2.csv"]);

    // The stored sources removed or reset: the next save writes the window's whole list, not
    // only the source it just added.
    for reset in [None, Some(String::new())] {
        match reset {
            None => drop(store.lock().unwrap().remove("data_sources")),
            Some(empty) => drop(store.lock().unwrap().insert("data_sources".into(), empty)),
        }
        let before: Vec<_> = b.session.sources.favourites.iter().map(|f| f.address.clone()).collect();
        b.run("sources.favourite", favorite("/after.csv")).unwrap();
        assert_eq!(stored(), [before, vec!["/after.csv".to_string()]].concat());
        b.run("sources.favourite", json!({"kind": "file", "address": "/after.csv", "on": false})).unwrap();
    }
}

/// A save of the data sources that doesn't happen (another copy busy, the file failing, the
/// stored sources unreadable) loses nothing: the changes stay to save and are tried again
/// later, without waiting, and the window's other sources stay with them.
#[test]
fn a_data_sources_save_that_does_not_happen_is_tried_again() {
    use rustgis_ui_egui::PrefUpdate;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    let stored = json!({"favourites": [{"kind": "file", "name": "", "address": "/kept.csv"}]}).to_string();
    let store: PrefStore = Arc::new(Mutex::new(HashMap::from([("data_sources".to_string(), stored)])));
    let outcomes = PrefOutcomes::default();
    let mut app = window_over(&store, &outcomes);
    let favorite = |address: &str| json!({"kind": "file", "address": address});
    for outcome in [PrefUpdate::Busy, PrefUpdate::Failed] {
        outcomes.lock().unwrap().push_back(outcome);
        let address = format!("/{outcome:?}.csv");
        let started = std::time::Instant::now();
        app.run("sources.favourite", favorite(&address)).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(1), "a save never waits");
        assert!(!stored_favorites(&store).contains(&address), "{outcome:?}: not saved yet");
        // Tried again once its wait is over (a quarter second busy, a second after a failure).
        std::thread::sleep(std::time::Duration::from_millis(1100)); // test-wait: the retry delay the save sets
        app.run("sources.list", json!({})).unwrap();
        let listed = stored_favorites(&store);
        assert!(listed.contains(&address) && listed.contains(&"/kept.csv".to_string()), "{outcome:?}: {listed:?}");
    }
    // Unreadable stored sources are never written over: the change waits, and is saved once
    // they can be read again.
    store.lock().unwrap().insert("data_sources".into(), "[\"not\", \"an object\"]".into());
    app.run("sources.favourite", favorite("/waits.csv")).unwrap();
    assert_eq!(store.lock().unwrap()["data_sources"], "[\"not\", \"an object\"]");
    let said: Vec<_> = app.session.notices_since(0).iter().map(|n| n.text.clone()).collect();
    assert_eq!(said.iter().filter(|t| t.contains("couldn't be read")).count(), 1, "{said:?}");
    store.lock().unwrap().remove("data_sources");
    std::thread::sleep(std::time::Duration::from_millis(1100)); // test-wait: the retry delay the save sets
    app.run("sources.list", json!({})).unwrap();
    assert!(stored_favorites(&store).contains(&"/waits.csv".to_string()));
}

/// What can't be used of the stored data sources is said once a kind while as much is affected,
/// and again when more is (another window stored more of it); a save that refuses to write over
/// unreadable stored sources says so, though the same was said when they were read.
#[test]
fn data_sources_notices_are_said_again_only_for_more() {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    let newer = |n: usize| {
        let rows: Vec<_> = (0..n).map(|i| json!({"kind": "file", "name": "", "address": format!("/{i}.csv"), "opened": i})).collect();
        json!({"favourites": rows}).to_string()
    };
    let store: PrefStore = Arc::new(Mutex::new(HashMap::from([("data_sources".to_string(), newer(1))])));
    let mut app = window_over(&store, &PrefOutcomes::default());
    let favorite = |address: &str| json!({"kind": "file", "address": address});
    let unknown = |app: &RustGisApp| -> Vec<String> {
        let said = app.session.notices_since(0);
        said.iter().map(|n| n.text.clone()).filter(|t| t.contains("settings this version doesn't know")).collect()
    };
    // Read, then saved over the same: said once.
    app.run("sources.favourite", favorite("/a.csv")).unwrap();
    store.lock().unwrap().insert("data_sources".into(), newer(1));
    app.run("sources.favourite", favorite("/a2.csv")).unwrap();
    assert_eq!(unknown(&app).len(), 1, "{:?}", unknown(&app));
    // Another window stored more of it: said again, with the new count.
    store.lock().unwrap().insert("data_sources".into(), newer(3));
    app.run("sources.favourite", favorite("/b.csv")).unwrap();
    let said = unknown(&app);
    assert!(said.len() == 2 && said[1].starts_with("3 saved data sources"), "{said:?}");
    // The other window's list wins for what this one didn't change (it dropped /a.csv, /a2.csv).
    assert_eq!(stored_favorites(&store), ["/0.csv", "/1.csv", "/2.csv", "/b.csv"]);

    // Unreadable when read and still when saved over: said both times.
    let bad = "[\"not\", \"an object\"]".to_string();
    let store: PrefStore = Arc::new(Mutex::new(HashMap::from([("data_sources".to_string(), bad.clone())])));
    let mut app = window_over(&store, &PrefOutcomes::default());
    app.run("sources.favourite", favorite("/c.csv")).unwrap();
    let said: Vec<_> = app.session.notices_since(0).iter().map(|n| n.text.clone()).collect();
    assert_eq!(said.iter().filter(|t| t.contains("couldn't be read")).count(), 2, "{said:?}");
    assert_eq!(store.lock().unwrap()["data_sources"], bad);
}

#[test]
fn replaced_source_details_report_one_coded_loss() {
    use rustgis_engine::data::loss::LossCode;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    let config = |kind: &str| json!({"kind": "service", "name": "Service", "address": "https://h/wms", "extra": {"type": kind}});
    let mut stored = config("wms");
    stored["extra"]["layers"] = json!(["roads"]);
    let newer = json!({"saved": [stored]}).to_string();
    let empty = json!({"saved": []}).to_string();
    for (load_first, initial, update, kind, expected) in [
        (false, &newer, None, "wmts", 1),
        (true, &newer, None, "wmts", 1),
        (true, &empty, Some(&newer), "wmts", 1),
        (true, &newer, None, "wms", 0),
    ] {
        let store: PrefStore = Arc::new(Mutex::new(HashMap::from([("data_sources".to_string(), initial.clone())])));
        let mut app = window_over(&store, &PrefOutcomes::default());
        if load_first {
            app.run("sources.list", json!({})).unwrap();
        }
        if let Some(update) = update {
            store.lock().unwrap().insert("data_sources".into(), update.clone());
        }
        app.run("sources.save", config(kind)).unwrap();
        let losses: Vec<_> =
            app.session.notices_since(0).iter().filter(|notice| notice.loss() == Some(LossCode::DroppedSourceDetails)).collect();
        assert_eq!(losses.len(), expected, "load_first={load_first} kind={kind} fresh={}: {losses:?}", update.is_some());
        for loss in losses {
            assert!(loss.text.contains("1 saved data source because"), "{loss:?}");
        }
        let saved: serde_json::Value = serde_json::from_str(&store.lock().unwrap()["data_sources"]).unwrap();
        assert_eq!(saved["saved"][0]["extra"]["type"], kind);
        assert_eq!(saved["saved"][0]["extra"]["layers"].is_array(), kind == "wms");
    }
}

#[test]
fn adopting_recent_source_details_reports_only_discarded_details() {
    use rustgis_engine::data::loss::LossCode;
    use rustgis_engine::sources::{MAX_RECENT, Source};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    let mut rows: Vec<_> = (0..MAX_RECENT).map(|i| json!({"kind": "file", "name": "", "address": format!("/{i}.csv")})).collect();
    let address = "https://h/wms";
    rows.push(json!({"kind": "service", "name": "Service", "address": address, "extra": {"type": "wms", "layers": ["roads"]}}));
    let stored = json!({"recent": rows}).to_string();
    for (concurrent, kind, expected) in [(false, "wmts", 1), (false, "wms", 0), (true, "wmts", 1), (true, "wms", 0)] {
        let initial = if concurrent { "{}".to_string() } else { stored.clone() };
        let store: PrefStore = Arc::new(Mutex::new(HashMap::from([("data_sources".to_string(), initial)])));
        let mut app = window_over(&store, &PrefOutcomes::default());
        app.run("sources.list", json!({})).unwrap();
        if concurrent {
            store.lock().unwrap().insert("data_sources".into(), stored.clone());
        }
        app.session.note_source(Source {
            kind: "service".into(),
            name: "Service".into(),
            address: address.into(),
            extra: json!({"type": kind}),
        });
        app.run("sources.list", json!({})).unwrap();
        let count = app.session.notices_since(0).iter().filter(|notice| notice.loss() == Some(LossCode::DroppedSourceDetails)).count();
        assert_eq!(count, expected, "{kind} concurrent={concurrent}");
        let saved: serde_json::Value = serde_json::from_str(&store.lock().unwrap()["data_sources"]).unwrap();
        assert_eq!(saved["recent"][0]["extra"]["type"], kind);
        assert_eq!(saved["recent"][0]["extra"]["layers"].is_array(), kind == "wms");
    }
}

/// As the app closes, data sources left to save are tried again whatever the retry delay,
/// waiting a little while another copy keeps the preferences busy; what still can't be saved
/// is said.
#[test]
fn data_sources_left_to_save_are_saved_at_exit() {
    use rustgis_ui_egui::PrefUpdate;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    let store: PrefStore = Arc::new(Mutex::new(HashMap::from([("data_sources".to_string(), json!({"favourites": []}).to_string())])));
    let outcomes = PrefOutcomes::default();
    let mut app = window_over(&store, &outcomes);
    outcomes.lock().unwrap().extend([PrefUpdate::Busy, PrefUpdate::Busy]);
    app.run("sources.favourite", json!({"kind": "file", "address": "/exit.csv"})).unwrap();
    assert!(stored_favorites(&store).is_empty());
    // The retry delay hasn't passed; at exit it is tried anyway, through one more busy answer.
    app.save_prefs_at_exit(std::time::Duration::from_millis(1500));
    assert_eq!(stored_favorites(&store), ["/exit.csv"]);
    // Still busy at the end of the wait: said, not lost silently.
    outcomes.lock().unwrap().extend(std::iter::repeat_n(PrefUpdate::Busy, 1000));
    app.run("sources.favourite", json!({"kind": "file", "address": "/late.csv"})).unwrap();
    app.save_prefs_at_exit(std::time::Duration::from_millis(1500));
    let said: Vec<_> = app.session.notices_since(0).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("weren't saved as RustGIS closed")), "{said:?}");
    assert!(!stored_favorites(&store).contains(&"/late.csv".to_string()));
}

/// A refusal said, then a save that happens, then a refusal again: said again. At exit, data
/// sources that weren't saved because the stored ones can't be read say so, and settings left
/// because writing them failed say that, not that another copy was busy.
#[test]
fn refusals_after_a_save_and_why_at_exit_are_said() {
    use rustgis_ui_egui::PrefUpdate;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    let store: PrefStore = Arc::new(Mutex::new(HashMap::from([("data_sources".to_string(), json!({"favourites": []}).to_string())])));
    let outcomes = PrefOutcomes::default();
    let mut app = window_over(&store, &outcomes);
    let refusals =
        |app: &RustGisApp| app.session.notices_since(0).iter().filter(|n| n.text.contains("a newer RustGIS saved them in a form")).count();
    outcomes.lock().unwrap().push_back(PrefUpdate::Refused);
    app.run("sources.favourite", json!({"kind": "file", "address": "/one.csv"})).unwrap();
    assert_eq!(refusals(&app), 1);
    app.run("sources.favourite", json!({"kind": "file", "address": "/two.csv"})).unwrap();
    assert!(stored_favorites(&store).contains(&"/two.csv".to_string()));
    outcomes.lock().unwrap().push_back(PrefUpdate::Refused);
    app.run("sources.favourite", json!({"kind": "file", "address": "/three.csv"})).unwrap();
    assert_eq!(refusals(&app), 2, "said again after a save");

    let bad = "[\"not\", \"an object\"]".to_string();
    let store: PrefStore = Arc::new(Mutex::new(HashMap::from([("data_sources".to_string(), bad)])));
    let mut app = window_over(&store, &PrefOutcomes::default());
    app.services.retry_prefs = Some(Box::new(|_| Some(rustgis_ui_egui::PrefsLeft::Failed)));
    app.run("sources.favourite", json!({"kind": "file", "address": "/x.csv"})).unwrap();
    app.save_prefs_at_exit(std::time::Duration::from_millis(100));
    let said: Vec<_> = app.session.notices_since(0).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("weren't saved as RustGIS closed: the stored sources couldn't be read")), "{said:?}");
    assert!(
        said.iter().any(|t| t.contains("Some settings changed in this session weren't saved as RustGIS closed: they couldn't be written")),
        "{said:?}"
    );
}

/// A setting left to save by a save during `ui` (a pane's toggle, while another copy saves) is
/// tried again in that frame's `ui`, not only at the next frame's `logic`, which an idle window
/// might never draw; then not again until its backoff has passed.
#[test]
fn a_setting_left_to_save_during_ui_is_retried_after_it() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    let store: PrefStore = Arc::new(Mutex::new(std::collections::HashMap::new()));
    let mut app = window_over(&store, &PrefOutcomes::default());
    let pending = Arc::new(AtomicBool::new(false));
    let tried = Arc::new(AtomicUsize::new(0));
    let (left, count) = (pending.clone(), tried.clone());
    app.services.retry_prefs = Some(Box::new(move |_| {
        if !left.load(Ordering::SeqCst) {
            return None;
        }
        count.fetch_add(1, Ordering::SeqCst);
        Some(rustgis_ui_egui::PrefsLeft::Busy)
    }));
    let during_ui = Arc::new(AtomicBool::new(false));
    let during = during_ui.clone();
    let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 860.0)).with_max_steps(64).build_ui_state(
        move |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            // A pane's save while the window draws, after `logic`'s look.
            if during.load(Ordering::SeqCst) {
                pending.store(true, Ordering::SeqCst);
            }
            app.ui(ui);
        },
        app,
    );
    // The first frames only install fonts.
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(tried.load(Ordering::SeqCst), 0, "nothing left: nothing tried");
    during_ui.store(true, Ordering::SeqCst);
    h.step();
    assert_eq!(tried.load(Ordering::SeqCst), 1, "left during ui: tried after it");
    h.step();
    assert_eq!(tried.load(Ordering::SeqCst), 1, "not again before its backoff");
}

/// The data sources and the other settings share one deadline at exit: however long the data
/// sources wait for another copy, the other settings get only what is left of it, and what
/// isn't saved of either is said.
#[test]
fn settings_left_to_save_share_one_deadline_at_exit() {
    use rustgis_ui_egui::PrefUpdate;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    let store: PrefStore = Arc::new(Mutex::new(HashMap::from([("data_sources".to_string(), json!({"favourites": []}).to_string())])));
    let outcomes = PrefOutcomes::default();
    let mut app = window_over(&store, &outcomes);
    let given = Arc::new(Mutex::new(Vec::new()));
    let log = given.clone();
    app.services.retry_prefs = Some(Box::new(move |wait| {
        log.lock().unwrap().push(wait);
        Some(rustgis_ui_egui::PrefsLeft::Busy)
    }));
    outcomes.lock().unwrap().extend(std::iter::repeat_n(PrefUpdate::Busy, 1000));
    app.run("sources.favourite", json!({"kind": "file", "address": "/x.csv"})).unwrap();
    let wait = std::time::Duration::from_millis(400);
    let started = std::time::Instant::now();
    app.save_prefs_at_exit(wait);
    assert!(started.elapsed() < wait + std::time::Duration::from_millis(300), "{:?}", started.elapsed());
    let given = given.lock().unwrap().last().copied();
    assert!(given.is_some_and(|g| g < std::time::Duration::from_millis(100)), "the rest of the one deadline: {given:?}");
    let said: Vec<_> = app.session.notices_since(0).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("data sources changed in this session weren't saved")), "{said:?}");
    assert!(said.iter().any(|t| t.contains("Some settings changed in this session weren't saved")), "{said:?}");
}

/// What a save's fresh read of the stored sources leaves out is said, though more was said
/// before: a password another window stored since is said at its own count; a save over what this
/// window wrote says nothing again.
#[test]
fn secrets_another_window_stored_since_are_said_again() {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    let row = |address: &str, key: &str| json!({"kind": "file", "name": "", "address": address, key: "hidden"});
    let stored = json!({"favourites": [row("/a.csv", "password"), row("/b.csv", "password")]}).to_string();
    let store: PrefStore = Arc::new(Mutex::new(HashMap::from([("data_sources".to_string(), stored)])));
    let mut app = window_over(&store, &PrefOutcomes::default());
    let said = |app: &RustGisApp| -> Vec<String> {
        app.session
            .notices_since(0)
            .iter()
            .filter(|n| n.text.contains("a password, key or token: not kept"))
            .map(|n| n.text.clone())
            .collect()
    };
    app.run("sources.favourite", json!({"kind": "file", "address": "/c.csv"})).unwrap();
    // Said once by the first read; the first save, over what that read found, doesn't say it again.
    assert_eq!(said(&app).iter().filter(|t| t.starts_with("2 values")).count(), 1, "{:?}", said(&app));
    assert_eq!(said(&app).len(), 1, "{:?}", said(&app));
    // Another window stores one more with a key.
    {
        let mut store = store.lock().unwrap();
        let mut v: serde_json::Value = serde_json::from_str(&store["data_sources"]).unwrap();
        v["favourites"].as_array_mut().unwrap().push(row("/d.csv", "api_key"));
        store.insert("data_sources".into(), v.to_string());
    }
    let before = said(&app).len();
    app.run("sources.favourite", json!({"kind": "file", "address": "/e.csv"})).unwrap();
    let now = said(&app);
    assert_eq!(now.len(), before + 1, "{now:?}");
    assert!(now.last().is_some_and(|t| t.starts_with("1 value ")), "{now:?}");
    // Over what this window wrote: nothing new, nothing said.
    app.run("sources.favourite", json!({"kind": "file", "address": "/f.csv"})).unwrap();
    assert_eq!(said(&app).len(), before + 1, "{:?}", said(&app));
    let mut kept = stored_favorites(&store);
    kept.sort();
    assert_eq!(kept, ["/a.csv", "/b.csv", "/c.csv", "/d.csv", "/e.csv", "/f.csv"]);
}

/// A data sources save refused because a newer RustGIS stored them in a form this version can't
/// read is said once and not tried again on a timer, only after another change here.
#[test]
fn a_refused_data_sources_save_is_not_retried() {
    use rustgis_ui_egui::PrefUpdate;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    let store: PrefStore = Arc::new(Mutex::new(HashMap::from([("data_sources".to_string(), json!({"favourites": []}).to_string())])));
    let outcomes = PrefOutcomes::default();
    let mut app = window_over(&store, &outcomes);
    outcomes.lock().unwrap().push_back(PrefUpdate::Refused);
    app.run("sources.favourite", json!({"kind": "file", "address": "/a.csv"})).unwrap();
    // Well past any retry delay, nothing is tried: a try now would find the store free and save.
    std::thread::sleep(std::time::Duration::from_millis(1100)); // test-wait: past the longest first retry delay
    app.run("sources.list", json!({})).unwrap();
    assert!(stored_favorites(&store).is_empty());
    let said: Vec<_> = app.session.notices_since(0).iter().map(|n| n.text.clone()).collect();
    assert_eq!(said.iter().filter(|t| t.contains("a newer RustGIS saved them")).count(), 1, "{said:?}");
    // Another change here tries again.
    app.run("sources.favourite", json!({"kind": "file", "address": "/b.csv"})).unwrap();
    assert_eq!(stored_favorites(&store), ["/a.csv", "/b.csv"]);
}

/// Saved connections from a newer RustGIS (#1405): a preference of a newer version is said, isn't
/// used and stays byte for byte through other changes to the preferences, recording a recent
/// source among them; rows and fields this version can't read survive a connection made here.
#[test]
fn connections_from_a_newer_version_survive_other_changes() {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    let newer = json!({"version": 2, "next": 2, "connections": [{"id": "c1", "name": "A", "kind": "wms", "address": "https://a.example"}]})
        .to_string();
    let future_row = json!({"id": "c5", "name": "Bucket", "kind": "gcs", "address": "https://g.example"});
    let unknown = json!({"version": 1, "next": 2, "connections": [
        {"id": "c1", "name": "A", "kind": "wms", "address": "https://a.example", "refresh": 30},
        future_row.clone()
    ]})
    .to_string();
    for text in [newer.clone(), unknown] {
        let store = Arc::new(Mutex::new(HashMap::from([("connections".to_string(), text.clone())])));
        let (load, save) = (store.clone(), store.clone());
        let services = rustgis_ui_egui::Services {
            load_pref: Some(Box::new(move |k| load.lock().unwrap().get(k).cloned())),
            save_pref: Some(Box::new(move |k, v| {
                save.lock().unwrap().insert(k.to_string(), v.to_string());
            })),
            ..Default::default()
        };
        let mut app = RustGisApp::with_sample().with_services(services);
        let said: Vec<_> = app.session.notices_since(0).iter().map(|n| n.text.clone()).collect();
        assert!(said.iter().any(|t| t.contains("saved connection")), "{said:?}");
        app.session.sources.note(rustgis_engine::sources::Source {
            kind: "url".into(),
            name: "Recent".into(),
            address: "https://r.example/a.geojson".into(),
            extra: serde_json::Value::Null,
        });
        app.run("sources.favourite", json!({"kind": "url", "address": "https://f.example/b.geojson"})).unwrap();
        let added = app.run("connection.new", json!({"kind": "wms", "name": "New", "address": "https://n.example/wms"}));
        let stored = store.lock().unwrap()["connections"].clone();
        if text == newer {
            assert!(added.unwrap_err().contains("newer RustGIS"));
            assert!(app.session.connections.connections.is_empty());
            assert_eq!(stored, text, "a newer version's connections stay as they were");
        } else {
            added.unwrap();
            let stored: serde_json::Value = serde_json::from_str(&stored).unwrap();
            let rows = stored["connections"].as_array().unwrap();
            assert_eq!(rows.len(), 3);
            assert_eq!(rows[0]["refresh"], 30);
            assert_eq!(rows[2], future_row);
        }
    }
}

/// Settings › Start-up › Start With a project (#377): the last one opened or saved, or one picked
/// once. It opens with its own projection and view, a shell's `blank` still wins, one that no
/// longer opens leaves the sample with a notice, and after a crash none is opened.
#[test]
fn start_with_a_project_file_or_the_last_one() {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    let store: Arc<Mutex<HashMap<String, String>>> = Arc::default();
    let services = || {
        let (load, save) = (store.clone(), store.clone());
        rustgis_ui_egui::Services {
            load_pref: Some(Box::new(move |k| load.lock().unwrap().get(k).cloned())),
            save_pref: Some(Box::new(move |k, v| {
                save.lock().unwrap().insert(k.to_string(), v.to_string());
            })),
            ..Default::default()
        }
    };
    let dir = std::env::temp_dir().join(format!("rustgis-start-with-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Removed however the test ends, passed or failed.
    struct TempDir(std::path::PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = TempDir(dir.clone());
    let (a, b) = (dir.join("a.rgis"), dir.join("b.rgis"));
    let shown = |p: &std::path::Path| p.display().to_string();
    let pref = |k: &str| store.lock().unwrap().get(k).cloned();

    // Saving records the last project, by its full path. It's saved in a projection that is
    // neither the default nor the Start-up one.
    let mut app = RustGisApp::with_sample().with_services(services());
    app.run("map.projection", json!({"type": "EPSG:3010"})).unwrap();
    app.run("project.saveAs", json!({"path": shown(&a)})).unwrap();
    assert_eq!(pref("last_project"), Some(shown(&a)));
    // Last Project opens it with its own projection and view: the Start-up ones are for the
    // sample and a blank map.
    let r = app.run("ui.startup", json!({"project": "last", "projection": "robinson", "extent": [10.5, 55.0, 24.5, 69.5]})).unwrap();
    assert_eq!((r["project"].clone(), r["lastProject"].clone()), (json!("last"), json!(shown(&a))));
    assert_eq!(pref("start_project").as_deref(), Some("last"));
    let mut started = RustGisApp::with_sample().with_services(services());
    started.start(&Default::default()).unwrap();
    assert_eq!(started.session.path.as_deref(), Some(a.as_path()));
    assert_eq!(started.session.map().projection.code(), "EPSG:3010");
    assert!(started.ui.start_view.is_none(), "the Start-up extent isn't applied");
    assert!(!started.session.dirty() && !started.session.can_undo());
    // A shell's blank wins: a file on the command line (true) or --sample (false).
    for (blank, sample) in [(true, false), (false, true)] {
        let mut shell = RustGisApp::with_sample().with_services(services());
        shell.start(&rustgis_ui_egui::Start { blank: Some(blank), ..Default::default() }).unwrap();
        assert!(shell.session.path.is_none() && shell.session.map().layers.is_empty() != sample, "blank: {blank}");
    }
    // After a crash, the start-up project (which may be what crashed) isn't opened.
    let mut crashed = RustGisApp::with_sample().with_services(services());
    crashed.start(&rustgis_ui_egui::Start { after_crash: true, ..Default::default() }).unwrap();
    assert!(crashed.session.path.is_none() && !crashed.session.map().layers.is_empty());
    assert!(crashed.session.notices.iter().any(|n| n.error), "{:?}", crashed.session.notices);

    // A picked project: it must be a project file that is there.
    std::fs::write(dir.join("notes.txt"), "x").unwrap();
    for bad in [
        json!({"path": shown(&dir.join("notes.txt"))}),
        json!({"path": shown(&dir.join("missing.rgis"))}),
        json!({"path": ""}),
        json!(5),
        json!(null),
        json!("nope"),
    ] {
        assert!(app.run("ui.startup", json!({"project": bad})).is_err(), "{bad}");
    }
    assert_eq!(pref("start_project").as_deref(), Some("last"), "a refusal changes nothing");
    app.run("project.saveAs", json!({"path": shown(&b)})).unwrap();
    let r = app.run("ui.startup", json!({"project": {"path": shown(&a)}})).unwrap();
    assert_eq!(r["project"], json!({"path": shown(&a)}));
    let mut started = RustGisApp::with_sample().with_services(services());
    assert_eq!(started.ui.last_project, Some(shown(&b)));
    started.start(&Default::default()).unwrap();
    assert_eq!(started.session.path.as_deref(), Some(a.as_path()), "the picked project, not the last one");

    // A save that doesn't go through RustGisApp::run (the MCP relay, the assistant) counts too,
    // once a frame sees it.
    let c = dir.join("c.rgis");
    started.session.run("project.saveAs", &json!({"path": shown(&c)})).unwrap();
    started.logic(&egui::Context::default());
    assert_eq!(pref("last_project"), Some(shown(&c)));

    // A project that no longer opens leaves the sample, says why, and is tried again next time.
    std::fs::remove_file(&a).unwrap();
    let mut started = RustGisApp::with_sample().with_services(services());
    started.start(&Default::default()).unwrap();
    assert!(started.session.path.is_none() && !started.session.map().layers.is_empty());
    assert!(started.session.notices.iter().any(|n| n.error && n.text.contains("a.rgis")), "{:?}", started.session.notices);
    assert_eq!(pref("start_project"), Some(format!("file:{}", shown(&a))));
    // A stored path is trimmed, and one that isn't a project file isn't opened.
    store.lock().unwrap().insert("start_project".into(), format!("file:  {}  ", shown(&b)));
    let mut started = RustGisApp::with_sample().with_services(services());
    assert_eq!(started.ui.start_with, rustgis_ui_egui::StartWith::File(shown(&b)));
    started.start(&Default::default()).unwrap();
    assert_eq!(started.session.path.as_deref(), Some(b.as_path()));
    store.lock().unwrap().insert("start_project".into(), format!("file:{}", shown(&dir.join("notes.txt"))));
    let mut started = RustGisApp::with_sample().with_services(services());
    started.start(&Default::default()).unwrap();
    assert!(started.session.path.is_none() && started.session.notices.iter().any(|n| n.error && n.text.contains("notes.txt")));
    // Back to the sample, as `blank` still says.
    app.run("ui.startup", json!({"blank": false})).unwrap();
    assert_eq!(pref("start_project").as_deref(), Some("sample"));

    // The web app (no file paths): neither new choice is offered or kept.
    store.lock().unwrap().insert("start_project".into(), "last".into());
    let web = |store: &Arc<Mutex<HashMap<String, String>>>| {
        let load = store.clone();
        rustgis_ui_egui::Services {
            load_pref: Some(Box::new(move |k| load.lock().unwrap().get(k).cloned())),
            open_async: Some(Box::new(|_: &str| {})),
            ..Default::default()
        }
    };
    let mut browser = RustGisApp::with_sample().with_services(web(&store));
    assert_eq!(browser.ui.start_with, rustgis_ui_egui::StartWith::Sample);
    // Refused before the path is looked at: a missing one says so too.
    for path in [shown(&b), shown(&dir.join("missing.rgis"))] {
        let err = browser.run("ui.startup", json!({"project": {"path": path}})).unwrap_err();
        assert!(err.contains("desktop"), "{err}");
    }
    assert!(browser.run("ui.startup", json!({"project": "last"})).is_err());
}

#[test]
fn a_task_is_recorded_from_what_changes_the_project_and_edited_in_its_pane() {
    let mut h = harness();
    h.step();
    let app = h.state_mut();
    assert!(app.run("ui.taskRecord", json!({})).unwrap()["recording"].as_bool().unwrap());
    // A colour dragged in its picker: one step, with the last colour.
    for c in ["#112233", "#223344", "#336699"] {
        app.run("layer.color", json!({"layer": "Lakes", "color": c})).unwrap();
    }
    // A command that names no layer, run twice, is two steps; so are two selections on one layer.
    app.run("map.basemap", json!({"name": "ocean"})).unwrap();
    app.run("map.basemap", json!({"name": "paper"})).unwrap();
    app.run("select.byAttributes", json!({"layer": "Countries", "where": "pop_est > 1000000"})).unwrap();
    app.run("select.byAttributes", json!({"layer": "Countries", "where": "pop_est > 5000000"})).unwrap();
    // Picking the layer to work on isn't a step either.
    app.run("layer.select", json!({"layer": "Lakes"})).unwrap();
    // Neither panes nor the view are steps.
    app.run("ui.pane.symbology", json!(null)).unwrap();
    app.run("map.zoomIn", json!(null)).unwrap();
    app.run("gp.run", json!({"tool": "buffer", "params": {"input": "Cities", "distance": 100, "output": "Near"}})).unwrap();
    app.run("layer.color", json!({"layer": "Near", "color": "#1B8A3A"})).unwrap();
    let r = app.run("ui.taskRecord", json!({"name": "Lesson"})).unwrap();
    assert_eq!(r["steps"], json!(7));
    let task = app.session.project.tasks.iter().find(|t| t.name == "Lesson").unwrap().clone();
    let commands: Vec<&str> = task.steps.iter().map(|s| s.command.as_str()).collect();
    assert_eq!(
        commands,
        ["layer.color", "map.basemap", "map.basemap", "select.byAttributes", "select.byAttributes", "gp.run", "layer.color"]
    );
    assert_eq!(task.steps[5].title, "Buffer", "a tool's step has the tool's name");
    assert_eq!(task.steps[0].params["color"], json!("#336699"));
    // It opens in the Tasks pane, ready to edit.
    assert_eq!(app.ui.right, Some(rustgis_ui_egui::RightPane::Tasks));
    assert!(app.ws.task_editing && app.ws.task == "Lesson");
    // The symbol editor sets the active layer's colour without naming it: the step names the
    // layer, and a drag is one step.
    app.run("ui.taskRecord", json!({})).unwrap();
    app.run("layer.select", json!({"layer": "Lakes"})).unwrap();
    for c in ["#101010", "#202020", "#303030"] {
        app.run("layer.color", json!({"color": c})).unwrap();
    }
    let steps = app.ws.recording.clone().unwrap();
    assert_eq!(steps.len(), 1);
    assert_eq!((steps[0].params["layer"].clone(), steps[0].params["color"].clone()), (json!("Lakes"), json!("#303030")));
    app.ws.recording = None;
    // So does any command run on the active layer, named as it was before the command ran (a
    // rename changes it).
    app.run("ui.taskRecord", json!({})).unwrap();
    app.run("layer.select", json!({"layer": "Rivers"})).unwrap();
    app.run("select.all", json!({})).unwrap();
    app.run("layer.rename", json!({"name": "Streams"})).unwrap();
    let steps = app.ws.recording.take().unwrap();
    assert_eq!(steps.iter().map(|s| s.params["layer"].clone()).collect::<Vec<_>>(), [json!("Rivers"), json!("Rivers")]);
    app.run("layer.rename", json!({"layer": "Streams", "name": "Rivers"})).unwrap();
    // A command holding a token isn't recorded, and that is said; the same without one is a step.
    app.run("ui.taskRecord", json!({})).unwrap();
    app.run("map.addTiles", json!({"url": "https://tiles.example.com/{z}/{x}/{y}.png?access_token=pk.abc", "name": "Private"})).unwrap();
    assert_eq!(app.ws.recording.as_ref().map(Vec::len), Some(0));
    assert!(app.session.notices.iter().any(|n| n.text.contains("password, key or token")));
    app.run("map.addTiles", json!({"url": "https://tiles.example.com/{z}/{x}/{y}.png", "name": "Public"})).unwrap();
    assert_eq!(app.ws.recording.as_ref().map(Vec::len), Some(1));
    app.ws.recording = None;
    // Undo while recording keeps the step, and says how to drop it.
    app.run("ui.taskRecord", json!({})).unwrap();
    app.run("layer.color", json!({"layer": "Lakes", "color": "#445566"})).unwrap();
    app.run("edit.undo", json!(null)).unwrap();
    assert_eq!(app.ws.recording.as_ref().map(Vec::len), Some(1));
    assert!(app.session.notices.iter().any(|n| n.text.contains("Edit Steps")));
    // Past 200 steps nothing more is kept, and that is said once.
    let given = app.session.notices.iter().filter(|n| n.error).count();
    for i in 0..205 {
        let layer = if i % 2 == 0 { "Rivers" } else { "Lakes" };
        app.run("layer.color", json!({"layer": layer, "color": "#112233"})).unwrap();
    }
    assert_eq!(app.ws.recording.as_ref().map(Vec::len), Some(200));
    assert_eq!(app.session.notices.iter().filter(|n| n.error).count(), given + 1, "one notice at the cap");
    app.run("ui.taskRecord", json!({"name": "Long"})).unwrap();
    assert_eq!(app.session.project.tasks.iter().find(|t| t.name == "Long").unwrap().steps.len(), 200);
    app.run("task.remove", json!({"task": "Long"})).unwrap();
    // Undo said once per recording.
    let said = |app: &RustGisApp| app.session.notices.iter().filter(|n| n.text.contains("Edit Steps")).count();
    let before = said(app);
    app.run("ui.taskRecord", json!({})).unwrap();
    app.run("layer.color", json!({"layer": "Lakes", "color": "#445566"})).unwrap();
    app.run("edit.undo", json!(null)).unwrap();
    app.run("layer.color", json!({"layer": "Rivers", "color": "#445566"})).unwrap();
    app.run("edit.undo", json!(null)).unwrap();
    assert_eq!(said(app), before + 1, "the undo notice once per recording");
    app.ws.recording = None;
    // Stopping with nothing recorded makes no task, and says so.
    app.run("ui.taskRecord", json!({})).unwrap();
    assert_eq!(app.run("ui.taskRecord", json!({})).unwrap()["steps"], json!(0));
    assert_eq!(app.session.project.tasks.len(), 1);
    assert!(app.session.notices.iter().any(|n| n.text.contains("Nothing was recorded")));

    // The pane draws while a step is being edited, and saving it keeps the new words.
    h.state_mut().ws.task_edit = Some((
        1,
        "Buffer the cities".into(),
        "Analyze › Tools › Buffer.
Distance: 100 km."
            .into(),
    ));
    h.step();
    h.step();
    let app = h.state_mut();
    app.run(
        "task.editStep",
        json!({"task": "Lesson", "step": 1, "title": "Buffer the cities", "instructions": "Analyze › Tools › Buffer."}),
    )
    .unwrap();
    assert_eq!(app.session.project.tasks[0].steps[1].title, "Buffer the cities");
    // Unticking Edit Steps drops an unsaved edit; out of edit mode, a step runs from the pane.
    app.ws.task_edit = Some((0, "Typed".into(), String::new()));
    h.step();
    h.get_by_label("Edit Steps").click();
    h.step();
    h.step();
    let app = h.state_mut();
    assert!(!app.ws.task_editing);
    assert!(app.ws.task_edit.is_none(), "the unsaved edit is dropped");
    // The name typed beside Stop Recording names the task.
    let app = h.state_mut();
    app.run("ui.taskRecord", json!({})).unwrap();
    app.run("layer.color", json!({"layer": "Lakes", "color": "#654321"})).unwrap();
    app.ws.record_name = "Lake colours".into();
    h.step();
    h.step();
    assert!(h.get_by_label("Stop Recording").rect().max.x <= 1400.0, "the name field leaves Stop Recording in the pane");
    h.get_by_label("Stop Recording").click();
    h.step();
    h.step();
    let app = h.state_mut();
    assert!(app.ws.recording.is_none());
    assert!(app.session.project.tasks.iter().any(|t| t.name == "Lake colours"));
    // Opening another project ends a recording, and says so.
    app.run("ui.taskRecord", json!({})).unwrap();
    app.run("layer.color", json!({"layer": "Lakes", "color": "#123456"})).unwrap();
    let errors = app.session.notices.iter().filter(|n| n.error).count();
    app.run("project.new", json!(null)).unwrap();
    assert!(app.ws.recording.is_none());
    assert_eq!(app.session.notices.iter().filter(|n| n.error).count(), errors + 1);
    assert!(app.session.project.tasks.is_empty(), "nothing recorded lands in the new project");
}

#[test]
fn show_me_points_at_where_a_steps_command_is() {
    use rustgis_ui_egui::RightPane;
    use rustgis_ui_egui::rustgis_engine::project::TaskStep;
    let step = |command: &str, params: serde_json::Value| TaskStep {
        title: "x".into(),
        instructions: String::new(),
        command: command.into(),
        params,
    };
    let mut h = harness();
    h.step();
    let show = |h: &mut egui_kittest::Harness<'static, RustGisApp>, st: TaskStep| {
        h.state_mut().run("ui.taskShowMe", serde_json::to_value(&st).unwrap()).unwrap();
        for _ in 0..6 {
            h.step();
        }
    };
    // A tool in the Analyze gallery: its tab, its button outlined, nothing opened for the user.
    show(&mut h, step("gp.run", json!({"tool": "buffer", "params": {"input": "Cities", "distance": 100}})));
    let app = h.state_mut();
    assert_eq!(app.ui.tab, "Analyze");
    assert!(app.ui.show_me.as_ref().is_some_and(|s| s.found), "the Buffer button is outlined");
    assert_ne!(app.ui.right, Some(RightPane::Geoprocessing));
    // With the ribbon minimized, Show Me opens it to outline the button.
    h.state_mut().ui.ribbon_minimized = true;
    show(&mut h, step("gp.run", json!({"tool": "buffer", "params": {}})));
    assert!(h.state_mut().ui.show_me.as_ref().is_some_and(|s| s.found), "found on the peeked ribbon");
    h.state_mut().ui.ribbon_minimized = false;
    // A tool with no button on the ribbon opens, empty, in the Tools pane.
    show(&mut h, step("gp.run", json!({"tool": "xyTableToPoint", "params": {}})));
    assert_eq!(h.state_mut().ui.right, Some(RightPane::Geoprocessing));
    // A command whose button opens a dialog: that button.
    show(&mut h, step("select.byAttributes", json!({"layer": "Countries", "where": "pop_est > 1"})));
    let app = h.state_mut();
    assert_eq!(app.ui.tab, "Home");
    assert!(app.ui.show_me.as_ref().is_some_and(|s| s.found), "Select By Attributes is outlined");
    // A command no ribbon button runs: Command Search on its name.
    h.state_mut().ui.command_search = None;
    show(&mut h, step("layer.zoomTo", json!({"layer": "Lakes"})));
    assert!(h.state_mut().ui.command_search.is_some());
    h.state_mut().ui.command_search = None;
    // Symbology: the Symbology pane, on the step's layer.
    show(&mut h, step("layer.color", json!({"layer": "Lakes", "color": "#336699"})));
    assert_eq!(h.state_mut().ui.right, Some(RightPane::Symbology));
    // A Layers filter hiding the step's layer is cleared, so the layer stays active.
    h.state_mut().ui.layer_filter = "Riv".into();
    h.step();
    show(&mut h, step("layer.color", json!({"layer": "Lakes", "color": "#336699"})));
    let app = h.state_mut();
    let lakes = app.session.map().layer_by_name("Lakes").unwrap().id;
    assert_eq!(app.session.active_layer, Some(lakes), "Lakes stays active");
    assert!(app.ui.layer_filter.is_empty());
    // A tool step that names no tool says so, and opens nothing.
    h.state_mut().ui.right = None;
    let said = h.state_mut().run("ui.taskShowMe", json!({"command": "gp.run", "params": {}})).unwrap();
    assert!(said["said"].as_str().unwrap().contains("names no tool"));
    assert_eq!(h.state_mut().ui.right, None);
    // A step whose layer isn't in the map says so, and opens nothing.
    h.state_mut().ui.right = None;
    let said =
        h.state_mut().run("ui.taskShowMe", json!({"command": "layer.color", "params": {"layer": "Gone", "color": "#336699"}})).unwrap();
    assert!(said["said"].as_str().unwrap().contains("Gone"));
    assert_eq!(h.state_mut().ui.right, None);
    // A null layer is the active one: Symbology opens on it.
    let said =
        h.state_mut().run("ui.taskShowMe", json!({"command": "layer.color", "params": {"layer": null, "color": "#336699"}})).unwrap();
    assert!(!said["said"].as_str().unwrap().contains("null"));
    assert_eq!(h.state_mut().ui.right, Some(RightPane::Symbology));
    h.state_mut().ui.right = None;
    // Nothing is done for the user: Show Me leaves the layer as it was.
    let before = format!("{:?}", h.state_mut().session.map().layer_by_name("Lakes").unwrap().renderer);
    show(&mut h, step("layer.color", json!({"layer": "Lakes", "color": "#336699"})));
    assert_eq!(format!("{:?}", h.state_mut().session.map().layer_by_name("Lakes").unwrap().renderer), before);
}

#[test]
fn old_and_unknown_tab_names_open_a_current_tab() {
    let mut h = harness();
    for (asked, opened) in [
        // The imagery groups are on the Imagery extension's tab (#1752).
        ("Imagery", "extension:imagery"),
        ("Feature Layer", "Style"),
        ("Labeling", "Labeling"),
        ("Share", "Publish"),
        ("Map", "Home"),
        ("nope", "Home"),
    ] {
        let _ = h.state_mut().run("ui.tab", json!({"tab": asked}));
        assert_eq!(h.state().ui.tab, opened, "{asked}");
        h.step();
    }
}

/// Settings holds Customize › Ribbon, so it (like Help) can't be hidden.
#[test]
fn settings_and_help_tabs_always_show() {
    let mut h = harness();
    for tab in ["Settings", "Help"] {
        assert!(h.state_mut().run("ui.customizeRibbon", json!({"tab": tab})).is_err(), "{tab}");
    }
    h.state_mut().run("ui.customizeRibbon", json!({"tab": "Edit"})).unwrap();
    assert_eq!(h.state().ui.hidden_tabs, vec!["Edit".to_string()]);
    h.state_mut().ui.tab = "Settings".into();
    h.step();
    h.step();
}

/// Add Delimited Text in the web app with a script's options: they go with the file picked next
/// (and only that one), so a projected CSV lands in place.
#[test]
fn delimited_text_options_go_with_the_picked_file() {
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let log = asked.clone();
    let services = rustgis_ui_egui::Services {
        open_async: Some(Box::new(move |purpose: &str| log.lock().unwrap().push(purpose.to_string()))),
        ..Default::default()
    };
    let mut app = RustGisApp::with_sample().with_services(services);
    app.run("ui.addDelimited", json!(null)).unwrap();
    app.run("ui.addDelimited", json!({"x": "east", "y": "north", "crs": "EPSG:2263", "delimiter": ";"})).unwrap();
    assert_eq!(asked.lock().unwrap().as_slice(), ["text", "text"]);
    // A drop (or another picker's file) doesn't take the options.
    let r = app.open_picked("dropped.csv", b"lon,lat\n3,4\n").unwrap();
    let e = app.session.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().extent();
    assert_eq!((e.min_x, e.min_y), (3.0, 4.0));
    let picked = format!("{}parks.csv", rustgis_ui_egui::DELIMITED_PICK);
    let r = app.open_picked(&picked, b"name;east;north\nCentral Park;992000;220000\n").unwrap();
    let id = r["layer"].as_u64().unwrap() as u32;
    let e = app.session.map().layer(id).unwrap().extent();
    assert!((e.min_x + 73.96).abs() < 0.05 && (e.min_y - 40.78).abs() < 0.05, "{e:?}");
    // The options were used up: the next pick is read as it is.
    let picked = format!("{}plain.csv", rustgis_ui_egui::DELIMITED_PICK);
    let r = app.open_picked(&picked, b"lon,lat\n1,2\n").unwrap();
    let e = app.session.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().extent();
    assert_eq!((e.min_x, e.min_y), (1.0, 2.0));
    // DAT and gzip picks carry the same explicit columns and delimiter to their importer.
    use base64::Engine as _;
    let gzip = base64::engine::general_purpose::STANDARD.decode("H4sIAAAAAAAC/8tMqUlNLC6pycsvKsngcqwxNKgxMuACACT4xC0WAAAA").unwrap();
    let utf16: Vec<u8> = [0xff, 0xfe].into_iter().chain("id|east|north\nA|10|20\n".encode_utf16().flat_map(u16::to_le_bytes)).collect();
    for (name, bytes) in
        [("points.dat", b"id|east|north\nA|10|20\n".as_slice()), ("points.dat", utf16.as_slice()), ("points.csv.gz", gzip.as_slice())]
    {
        app.run("ui.addDelimited", json!({"x":"east", "y":"north", "delimiter":"|"})).unwrap();
        let picked = format!("{}{name}", rustgis_ui_egui::DELIMITED_PICK);
        let r = app.open_picked(&picked, bytes).unwrap();
        let e = app.session.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().extent();
        assert_eq!((e.min_x, e.min_y), (10.0, 20.0), "{name}");
    }
}

/// Add Delimited Text in the web app: the file first, then the dialog lists its columns (the ones
/// found by name picked), and the ones picked there place it.
#[test]
fn delimited_text_dialog_lists_the_picked_files_columns() {
    let services = rustgis_ui_egui::Services { open_async: Some(Box::new(|_: &str| {})), ..Default::default() };
    let app = RustGisApp::with_sample().with_services(services);
    let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 860.0)).with_max_steps(64).build_ui_state(
        |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.state_mut().run("ui.addDelimited", json!(null)).unwrap();
    let picked = format!("{}parks.csv", rustgis_ui_egui::DELIMITED_PICK);
    h.state_mut().open_picked(&picked, b"name;east;north\nCentral Park;992000;220000\n").unwrap();
    assert_eq!(h.state().dialogs.open, Some("addCsv"));
    assert_eq!(h.state().dialogs.list, ["name", "east", "north"]);
    assert_eq!(h.state().dialogs.mode, ";", "the separator found");
    assert!(h.state().dialogs.a.is_empty(), "east isn't a name RustGIS finds by itself");
    {
        let d = &mut h.state_mut().dialogs;
        (d.a, d.b, d.text) = ("east".into(), "north".into(), "EPSG:2263".into());
        d.csv_picked = true;
    }
    h.step();
    h.step();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Add").click();
    h.step();
    h.step();
    assert_eq!(h.state().dialogs.open, None);
    let e = h.state().session.map().layer_by_name("parks").unwrap().extent();
    assert!((e.min_x + 73.96).abs() < 0.05 && (e.min_y - 40.78).abs() < 0.05, "{e:?}");
    // A file whose columns are found: picked for you.
    h.state_mut().run("ui.addDelimited", json!(null)).unwrap();
    let picked = format!("{}stops.csv", rustgis_ui_egui::DELIMITED_PICK);
    h.state_mut().open_picked(&picked, b"stop,Lat,Lon\nA,1,2\n").unwrap();
    assert_eq!((h.state().dialogs.a.as_str(), h.state().dialogs.b.as_str()), ("Lon", "Lat"));
}

/// Import DXF: a drawing picked, dropped or uploaded asks for the coordinate system its
/// coordinates are in (the map's, to start with) and whether its blocks (图块) are drawn; a second
/// drawing dropped meanwhile waits its turn.
#[test]
fn import_dxf_asks_for_its_coordinate_system_and_blocks() {
    let pairs: &[(i32, &str)] = &[
        (0, "SECTION"),
        (2, "ENTITIES"),
        (0, "LINE"),
        (8, "Roads"),
        (10, "500000"),
        (20, "4649776"),
        (11, "500100"),
        (21, "4649776"),
        (0, "ENDSEC"),
        (0, "EOF"),
    ];
    let text: String = pairs.iter().map(|(c, v)| format!("{c:>3}\n{v}\n")).collect();
    let mut h = harness();
    h.state_mut().run("ui.language", json!({"code": "en"})).unwrap();
    // A dropped drawing opens the dialog instead of being added at once.
    h.state_mut().open_picked("site.dxf", text.as_bytes()).unwrap();
    assert_eq!(h.state().dialogs.open, Some("addDxf"));
    assert_eq!(h.state().dialogs.text, "EPSG:3857", "the map's coordinate system");
    assert!(h.state().dialogs.flag, "blocks are drawn unless unticked");
    // A second drawing dropped while it is open waits for the first to close.
    h.state_mut().open_picked("other.dxf", text.as_bytes()).unwrap();
    assert_eq!(h.state().ui.dxf_waiting.len(), 1);
    // Unticked blocks and the drawing's own coordinate system go with the file.
    {
        let d = &mut h.state_mut().dialogs;
        d.flag = false;
        d.text = "EPSG:32633".into();
    }
    h.step();
    h.step();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Add").click();
    h.step();
    h.step();
    let e = h.state().session.map().layer_by_name("site lines").unwrap().extent();
    assert!((e.min_x - 15.0).abs() < 1e-6 && (e.min_y - 42.0).abs() < 0.01, "{e:?}");
    // The drawing that waited opens now, with the map's coordinate system again.
    assert_eq!(h.state().dialogs.open, Some("addDxf"));
    assert_eq!(h.state().dialogs.text, "EPSG:3857");
    assert!(h.state().dialogs.flag, "blocks are drawn again");
    assert!(h.state().ui.dxf_waiting.is_empty());
    // Cancel discards the active drawing and advances the queue.
    h.state_mut().open_picked("third.dxf", text.as_bytes()).unwrap();
    let before = h.state().session.map().layers.len();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Cancel").click();
    h.step();
    h.step();
    assert_eq!(h.state().dialogs.open, Some("addDxf"));
    assert_eq!(h.state().dialogs.dxf.as_ref().unwrap().name, "third.dxf");
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Cancel").click();
    h.step();
    h.step();
    assert_eq!(h.state().dialogs.open, None);
    assert!(h.state().dialogs.dxf.is_none());
    assert_eq!(h.state().session.map().layers.len(), before);
}

/// Import DXF in the web app with a script's options: they go with the drawing picked next (and
/// only that one), so it is added without the dialog.
#[test]
fn dxf_options_go_with_the_picked_drawing() {
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let log = asked.clone();
    let services = rustgis_ui_egui::Services {
        open_async: Some(Box::new(move |purpose: &str| log.lock().unwrap().push(purpose.to_string()))),
        ..Default::default()
    };
    let mut app = RustGisApp::with_sample().with_services(services);
    app.run("ui.addDxf", json!(null)).unwrap();
    app.run("ui.addDxf", json!({"crs": "EPSG:32633", "blocks": false})).unwrap();
    assert_eq!(asked.lock().unwrap().as_slice(), ["dxf:1", "dxf:2"]);
    // A block's point and a line: leaving blocks out keeps the line only, in the CRS given.
    let text: String = [
        (0, "SECTION"),
        (2, "BLOCKS"),
        (0, "BLOCK"),
        (2, "B"),
        (0, "POINT"),
        (8, "Symbols"),
        (10, "500050"),
        (20, "4649800"),
        (0, "ENDBLK"),
        (0, "ENDSEC"),
        (0, "SECTION"),
        (2, "ENTITIES"),
        (0, "INSERT"),
        (2, "B"),
        (10, "500050"),
        (20, "4649800"),
        (0, "LINE"),
        (8, "Roads"),
        (10, "500000"),
        (20, "4649776"),
        (11, "500100"),
        (21, "4649776"),
        (0, "ENDSEC"),
        (0, "EOF"),
    ]
    .iter()
    .map(|(c, v)| format!("{c:>3}\n{v}\n"))
    .collect();
    let picked = format!("{}2:site.dxf", rustgis_ui_egui::DXF_PICK);
    app.ui.pending_open = Some("map.import");
    app.open_picked(&picked, text.as_bytes()).unwrap();
    assert_eq!(app.ui.pending_open, Some("map.import"));
    assert_eq!(app.dialogs.open, None, "the options add it without the dialog");
    let names: Vec<&str> = app.session.map().layers.iter().map(|l| l.name.as_str()).filter(|n| n.starts_with("site")).collect();
    assert_eq!(names, ["site lines"], "the block's point is left out");
    let e = app.session.map().layer_by_name("site lines").unwrap().extent();
    assert!((e.min_x - 15.0).abs() < 1e-6 && (e.min_y - 42.0).abs() < 0.01, "{e:?}");
    // The options were used up: the next drawing opens the dialog.
    let picked = format!("{}1:other.dxf", rustgis_ui_egui::DXF_PICK);
    app.open_picked(&picked, text.as_bytes()).unwrap();
    assert_eq!(app.dialogs.open, Some("addDxf"));
    assert_eq!(app.dialogs.text, "EPSG:3857");
    assert!(app.dialogs.flag);
    // Two explicit option sets also remain distinct when the earlier picker finishes first.
    app.run("ui.addDxf", json!({"crs": "EPSG:32633", "blocks": false})).unwrap();
    app.run("ui.addDxf", json!({"crs": "EPSG:3857", "blocks": true})).unwrap();
    app.open_picked(&format!("{}3:owned.dxf", rustgis_ui_egui::DXF_PICK), text.as_bytes()).unwrap();
    let owned = app.session.map().layer_by_name("owned lines").unwrap().extent();
    assert!((owned.min_x - 15.0).abs() < 1e-6 && (owned.min_y - 42.0).abs() < 0.01, "{owned:?}");
    assert!(app.session.map().layer_by_name("owned points").is_none());
    app.open_picked(&format!("{}4:later.dxf", rustgis_ui_egui::DXF_PICK), text.as_bytes()).unwrap();
    assert!(app.session.map().layer_by_name("later points").is_some());
    // Stored bytes are added through their own command after an unrelated picker starts.
    let mut h = harness();
    h.state_mut().open_picked("stored.dxf", text.as_bytes()).unwrap();
    h.state_mut().ui.pending_open = Some("map.import");
    h.step();
    h.step();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Add").click();
    h.step();
    h.step();
    assert!(h.state().session.map().layer_by_name("stored lines").is_some());
    assert_eq!(h.state().ui.pending_open, Some("map.import"));
    // Cancelling a picker consumes only that request's options.
    app.run("ui.addDxf", json!({"blocks": false})).unwrap();
    app.open_picked(&format!("{}5:", rustgis_ui_egui::DXF_PICK), &[]).unwrap();
    assert!(app.ui.pending_dxf.is_empty());
}

/// Edit Text (#420) on a placed text opens the Format pane on it (#516): it is selected alone, and
/// the text typed there is saved for that text only, as one undo step.
#[test]
fn a_placed_text_is_edited_in_the_format_pane() {
    use egui::accesskit::Role;
    use rustgis_ui_egui::RightPane;
    use rustgis_ui_egui::rustgis_engine::map::graphics;
    let mut h = harness();
    let first = h.state_mut().run("graphics.add", json!({"shape": "text", "points": [[10, 50]], "text": "First", "fontSize": 20})).unwrap();
    let second = h.state_mut().run("graphics.add", json!({"shape": "text", "points": [[20, 40]], "text": "Second"})).unwrap();
    let (layer, row) = (first["layer"].clone(), second["row"].clone());
    h.state_mut().run("select.rows", json!({"layer": layer, "rows": [first["row"]]})).unwrap();
    h.state_mut().run("ui.dialog", json!({"name": "graphicText", "layer": layer, "row": row})).unwrap();
    assert_eq!((h.state().dialogs.open, h.state().ui.right), (None, Some(RightPane::Format)), "the pane, not the dialog");
    let selection = |h: &egui_kittest::Harness<'_, RustGisApp>| {
        h.state().session.map().layer(layer.as_u64().unwrap() as u32).unwrap().selection.clone()
    };
    assert_eq!(selection(&h), [row.as_u64().unwrap() as usize]);
    h.step();
    h.step();
    h.query_all_by_role(Role::MultilineTextInput).find(|n| n.value().as_deref() == Some("Second")).unwrap().focus();
    h.step();
    h.event(egui::Event::Text(", edited".into()));
    h.step();
    h.key_press(egui::Key::Enter);
    h.step();
    h.step();
    let s = &h.state().session;
    let ds = &s.map().layer(layer.as_u64().unwrap() as u32).unwrap().dataset;
    let text = |r: &serde_json::Value| graphics::label(ds, r.as_u64().unwrap() as usize).unwrap().to_string();
    assert!(text(&row).contains(", edited"), "{}", text(&row));
    assert_eq!(text(&first["row"]), "First", "the other text is left alone");
    assert_eq!(s.undo_label(), Some("Edit Graphic"));
    // A row that isn't a text graphic opens nothing.
    assert!(h.state_mut().run("ui.dialog", json!({"name": "graphicText", "layer": layer, "row": 99})).is_err());
    assert_eq!(h.state().dialogs.open, None);
}

/// The Text tool places a text, as a layout's is placed (#516): "Text", selected, in the Format
/// pane with its text selected, so typing replaces it; Shift+Enter starts a new line, Enter ends
/// it. The tool goes back to Explore.
#[test]
fn a_placed_text_is_typed_over_in_the_format_pane() {
    let mut h = harness();
    h.state_mut().run("tool.set", json!({"tool": "graphicText"})).unwrap();
    h.step();
    click_map(&mut h);
    assert_eq!(selected_text(&h).as_deref(), Some("Text"));
    assert_eq!((h.state().ui.right, h.state().dialogs.open), (Some(rustgis_ui_egui::RightPane::Format), None));
    assert_eq!(h.state().session.tool.code(), "explore");
    h.event(egui::Event::Text("Hello".into()));
    h.step();
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Enter);
    h.event(egui::Event::Text("World".into()));
    h.step();
    assert_eq!(selected_text(&h).as_deref(), Some("Text"), "still being typed");
    h.key_press(egui::Key::Enter);
    h.step();
    h.step();
    assert_eq!(selected_text(&h).as_deref(), Some("Hello\nWorld"));
    assert_eq!(h.state().session.undo_label(), Some("Edit Graphic"));
}

/// Add Data From URL downloads off the frame and adds the file when it lands; a failed download
/// is said.
#[test]
fn data_from_a_web_address_lands_later() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let body = br#"{"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [1, 2]}}"#;
        // Three requests: an address without a file name is asked for its headers and first
        // bytes (is it a GeoTIFF?) before it is downloaded.
        for stream in listener.incoming().take(3) {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf);
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = s.write_all(body);
        }
    });
    let mut h = harness();
    h.step();
    let before = h.state().session.map().layers.len();
    h.state_mut().run("ui.addUrl", json!(null)).unwrap();
    h.step();
    h.state_mut().run("ui.addUrl", json!({"url": format!("http://{addr}/pin"), "name": "Pin", "zoom": "on"})).unwrap();
    h.state_mut().run("ui.addUrl", json!({"url": "http://169.254.169.254/x.geojson"})).unwrap();
    for _ in 0..100 {
        h.step();
        if h.state().session.map().layer_by_name("Pin").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for downloaded data
    }
    assert_eq!(h.state().session.map().layers.len(), before + 1);
    assert!(h.state().session.map().layer_by_name("Pin").is_some());
    let center = h.state().session.map().center_lonlat();
    assert!((center.x - 1.0).abs() < 0.01 && (center.y - 2.0).abs() < 0.01, "string zoom survives the queued download: {center:?}");
    assert!(h.state().session.notices.iter().any(|n| n.error && n.text.contains("never fetched")));
    assert!(h.state().ui.downloads.is_empty());
}

/// A failed header probe, ordinary download and project download retain their HTTP reason after
/// notices and diagnostic history redact the message again (#1475).
#[test]
fn address_failures_keep_status_without_credentials() {
    use ogc_server::{Route, Server};
    let server = Server::new(
        ["probe.tif", "remote.fgb", "download.geojson", "project.rgis"]
            .into_iter()
            .map(|name| Route { status: 503, ..Route::new(&format!("/{name}"), "") })
            .collect(),
    );
    let mut h = harness();
    h.step();
    for (command, file, query) in [
        ("ui.addUrl", "probe.tif", "sig=hidden-probe"),
        ("ui.addUrl", "remote.fgb", "token=hidden-remote"),
        ("ui.addUrl", "download.geojson", "key=hidden-download"),
        ("ui.openUrl", "project.rgis", "%74oken=hidden-project"),
    ] {
        let url = format!("{}/{file}?{query}#hidden-fragment", server.base);
        h.state_mut().session.notices.clear();
        h.state_mut().run(command, json!({"url": url})).unwrap();
        for _ in 0..200 {
            h.step();
            if h.state().session.notices.iter().any(|n| n.error) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: legacy polling for the address error notice
        }
        let notices = &h.state().session.notices;
        let failure = notices.iter().find(|n| n.error).unwrap_or_else(|| panic!("{file}: no failure notice"));
        assert!(failure.text.contains(file) && failure.text.contains("503"), "{failure:?}");
        assert!(notices.iter().all(|n| !n.text.contains("hidden")), "{notices:?}");
        let report = h.state().session.diagnostics.report(rustgis_engine::data::diagnostics::Filter::All);
        assert!(!report.contains("hidden"), "{report}");
        assert!(report.lines().any(|line| line.contains(file) && line.contains("503")), "{report}");
    }
}

/// A required Shapefile part is the failed resource, not a second name for its parent.
#[test]
fn shapefile_part_failures_keep_one_address_and_the_http_reason() {
    use ogc_server::{Route, Server};
    let server = Server::new(vec![Route::new("/secret.shp", "shape-fixture"), Route::new("/versioned.shp", "shape-fixture")]);
    let mut h = harness();
    h.step();
    for (name, query) in [("secret", "token=hidden-part"), ("versioned", "page=2")] {
        h.state_mut().session.notices.clear();
        h.state_mut().run("ui.addUrl", json!({"url":format!("{}/{name}.shp?{query}",server.base)})).unwrap();
        for _ in 0..200 {
            h.step();
            if h.state().session.notices.iter().any(|notice| notice.error) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: legacy polling for the Shapefile failure notice
        }
        let failure = h.state().session.notices.iter().find(|notice| notice.error).unwrap();
        assert!(failure.text.contains(&format!("/{name}.dbf")) && failure.text.contains("404"), "{failure:?}");
        assert!(!failure.text.contains(".shp") && !failure.text.contains("hidden"), "{failure:?}");
        assert_eq!(failure.text.matches("://").count(), 1, "{failure:?}");
        let redacted = rustgis_engine::Session::redacted(&failure.text);
        assert_eq!(redacted.as_str(), failure.text);
    }
    assert_eq!(
        server.requests().iter().map(|request| request.path.as_str()).collect::<Vec<_>>(),
        ["/secret.shp", "/secret.dbf", "/versioned.shp", "/versioned.dbf"]
    );
}

/// A local server answering with a small cloud-optimised GeoTIFF by range, its HEAD answers
/// announcing the TIFF header's length as Vantor's Transform API does: its address, the bytes it
/// has sent and the file's length.
fn serve_cog() -> (std::net::SocketAddr, std::sync::Arc<std::sync::atomic::AtomicUsize>, usize) {
    serve_cog_bytes(rustgis_engine::data::raster::cog::example(2048, 256))
}

/// [`serve_cog`] serving `body`.
fn serve_cog_bytes(body: Vec<u8>) -> (std::net::SocketAddr, std::sync::Arc<std::sync::atomic::AtomicUsize>, usize) {
    use std::io::{Read, Write};
    let total = body.len();
    let sent = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = sent.clone();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 4096];
            let read = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..read]).to_ascii_lowercase();
            if req.starts_with("head ") {
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nX-TIFF-Header-Length: 8192\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                continue;
            }
            let range = req.lines().find_map(|l| l.strip_prefix("range: bytes=")).and_then(|r| {
                let (a, b) = r.trim().split_once('-')?;
                Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?))
            });
            let (status, part) = match range {
                Some((a, b)) if a < body.len() => ("206 Partial Content", &body[a..=b.min(body.len() - 1)]),
                _ => ("200 OK", &body[..]),
            };
            count.fetch_add(part.len(), std::sync::atomic::Ordering::Relaxed);
            let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", part.len());
            let _ = s.write_all(part);
        }
    });
    (addr, sent, total)
}

/// A cloud-optimised GeoTIFF read in place is a raster layer like a file's: the Symbology pane
/// shows it with the same raster controls (its renderer, its bands), not COG ones of its own.
#[test]
fn a_cog_read_in_place_uses_the_raster_symbology_pane() {
    use rustgis_engine::data::raster::cog::{Example, example_with};
    let (addr, _, _) = serve_cog_bytes(example_with(&Example { size: 512, tile: 256, bands: 8, ..Example::default() }));
    let mut h = harness();
    h.state_mut().run("ui.language", json!({"code": "en"})).unwrap();
    h.state_mut().run("project.new", json!(null)).unwrap();
    let r = h.state_mut().run("layer.addUrl", json!({"url": format!("http://{addr}/multispectral.tif"), "name": "Multispectral"})).unwrap();
    assert_eq!(r["inPlace"], true, "{r}");
    assert!(h.state().session.map().tiles.is_empty(), "a raster layer, not a tile layer");
    h.state_mut().run("raster.bands", json!({"layer": "Multispectral", "red": 5, "green": 3, "blue": 2})).unwrap();
    h.state_mut().run("ui.pane.symbology", json!(null)).unwrap();
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(h.state().ui.right, Some(rustgis_ui_egui::RightPane::Symbology));
    h.get_by_label("Primary symbology");
    // The band pickers a file raster's RGB symbology has, on the bands chosen.
    for colour in ["Red", "Green", "Blue"] {
        assert!(h.query_by_label(colour).is_some(), "{colour}");
    }
    assert!(h.query_by_label("The raster's data couldn't be read.").is_none());
}

/// Add Data From URL reads a cloud-optimised GeoTIFF in place from an address that names no file
/// (an API such as Vantor's `…/geotiff?…`): its first bytes are probed off the frame, then the
/// layer reads its tiles by range, never downloading it whole.
#[test]
fn an_unnamed_cog_address_is_read_in_place() {
    let (addr, sent, total) = serve_cog();
    let mut h = harness();
    h.step();
    let url = format!("http://{addr}/analytics/v1/raster/ortho-with-overviews/geotiff?function=pansharp_ortho&key=k");
    h.state_mut().run("ui.addUrl", json!({"url": url, "name": "Ortho"})).unwrap();
    assert!(h.state().ui.downloads.is_empty(), "probed first, not downloaded");
    for _ in 0..200 {
        h.step();
        if h.state().session.map().layers.iter().any(|l| l.name == "Ortho") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for the probed raster layer
    }
    let t = h.state().session.map().layers.iter().find(|l| l.name == "Ortho").and_then(|l| l.raster.clone());
    assert!(t.is_some_and(|r| r.in_place && r.path.as_deref() == Some(url.as_str())), "added as a raster layer read in place");
    assert!(h.state().ui.downloads.is_empty() && h.state().ui.cog_probes.is_empty());
    let read = sent.load(std::sync::atomic::Ordering::Relaxed);
    assert!(read < total / 4, "{read} of {total} bytes read");
    // `"as": null` is no `"as"`: probed too, not downloaded, and read in place.
    let null_url = format!("{url}&n=2");
    h.state_mut().run("ui.addUrl", json!({"url": null_url, "name": "Null", "as": null})).unwrap();
    assert!(h.state().ui.downloads.is_empty() && h.state().ui.cog_probes.len() == 1);
    for _ in 0..200 {
        h.step();
        if h.state().session.map().layers.iter().any(|l| l.name == "Null") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for the refused raster layer
    }
    let t = h.state().session.map().layers.iter().find(|l| l.name == "Null").and_then(|l| l.raster.clone());
    assert!(t.is_some_and(|r| r.in_place && r.path.as_deref() == Some(null_url.as_str())), "added as a raster layer read in place");
    // A probe under way when another project opens is dropped: its layer never lands there.
    h.state_mut().run("ui.addUrl", json!({"url": format!("{url}&n=3"), "name": "Late"})).unwrap();
    h.state_mut().run("project.new", json!({})).unwrap();
    assert!(h.state().ui.cog_probes.is_empty());
    for _ in 0..50 {
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy settling delay to check duplicate probes stay absent
    }
    assert!(!h.state().session.map().layers.iter().any(|l| l.name == "Late"));
}

/// A service layer added from the app (Add From Service, the Connections tree) is read page by
/// page off the frame (#764): an ArcGIS layer, its description first (#1326), in pages ordered by
/// its object ids from the start, its query as it is never fetched; an OGC API collection by its
/// `next` links. The layer is added once the pages are in, with no note.
#[test]
fn service_features_are_read_page_by_page_off_the_frame() {
    use ogc_server::{Route, Server, arcgis_layer, arcgis_page};
    let q = "where=1%3D1&outFields=*&f=geojson";
    let layer = "/arcgis/rest/services/P/MapServer/0";
    let page = |offset: u32| format!("{layer}/query?{q}&resultOffset={offset}&resultRecordCount=2&orderByFields=OBJECTID");
    let collection = |ids: &[u32], next: Option<&str>| {
        let mut c: serde_json::Value = serde_json::from_str(&arcgis_page(ids, false)).unwrap();
        if let Some(href) = next {
            c["links"] = json!([{"rel": "next", "href": href}]);
        }
        c.to_string()
    };
    let server = Server::new(vec![
        Route::new(&format!("{layer}/query?{q}"), &arcgis_page(&[3, 0], true)),
        Route::new(layer, &arcgis_layer(2, true)),
        Route::new(&page(0), &arcgis_page(&[0, 1], true)),
        Route::new(&page(2), &arcgis_page(&[2, 3], true)),
        Route::new(&page(4), &arcgis_page(&[4], false)),
        Route::new("/collections/wells/items?page=2", &collection(&[2], None)),
        Route::new("/collections/wells/items", &collection(&[0, 1], Some("items?page=2"))),
    ]);
    let mut h = harness();
    h.step();
    let base = server.base.clone();
    h.state_mut().run("ui.addUrl", json!({"url": format!("{base}{layer}/query?{q}"), "name": "Parcels", "service": true})).unwrap();
    h.state_mut().run("ui.addUrl", json!({"url": format!("{base}/collections/wells/items"), "name": "Wells", "service": true})).unwrap();
    let ids = |app: &RustGisApp, name: &str| {
        app.session.map().layer_by_name(name).map(|l| l.dataset.features.iter().map(|f| f.attrs[0].as_f64()).collect::<Vec<_>>())
    };
    wait_for_ogc(&mut h, |app| ids(app, "Parcels").is_some() && ids(app, "Wells").is_some());
    let notes: Vec<_> = h.state().session.notices.iter().map(|n| n.text.clone()).collect();
    let n = |i: &[u32]| Some(i.iter().map(|&i| Some(f64::from(i))).collect::<Vec<_>>());
    assert_eq!((ids(h.state(), "Parcels"), ids(h.state(), "Wells")), (n(&[0, 1, 2, 3, 4]), n(&[0, 1, 2])), "{notes:?}");
    assert!(!notes.iter().any(|n| n.contains("aren't read")), "{notes:?}");
    assert!(h.state().ui.service_pages.is_empty() && h.state().ui.downloads.is_empty());
    let offsets: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|r| r.path.ends_with("/0/query"))
        .map(|r| r.query.into_iter().find(|(k, _)| k == "resultOffset").map(|(_, v)| v))
        .collect();
    assert_eq!(offsets, [Some("0".into()), Some("2".into()), Some("4".into())]);
    assert!(server.requests().iter().any(|r| r.path.ends_with("/MapServer/0")), "the layer's description is read");
}

/// An ArcGIS layer whose description lists protocol buffers is read from the app in `f=pbf` pages,
/// off the frame, and added as one layer known by its address (#1326).
#[test]
fn service_features_are_read_in_protocol_buffer_pages() {
    use ogc_server::{Route, Server};
    let layer = "/arcgis/rest/services/P/FeatureServer/0";
    let page = |offset: u32| {
        format!("{layer}/query?where=1%3D1&outFields=*&resultOffset={offset}&resultRecordCount=2&orderByFields=OBJECTID&f=pbf")
    };
    let described = json!({"currentVersion": 11.5, "maxRecordCount": 2, "supportedQueryFormats": "JSON, geoJSON, PBF",
        "hasZ": false, "hasM": false, "advancedQueryCapabilities": {"supportsPagination": true}, "fields": [{"name": "OBJECTID", "type": "esriFieldTypeOID"}]})
    .to_string();
    let server = Server::new(vec![
        Route::new(layer, &described),
        Route::bytes(&page(0), esripbf_answers::page(&[0, 1], true, "OBJECTID")),
        Route::bytes(&page(2), esripbf_answers::page(&[2], false, "OBJECTID")),
    ]);
    let mut h = harness();
    h.step();
    let url = format!("{}{layer}/query?where=1%3D1&outFields=*&f=geojson", server.base);
    h.state_mut().run("ui.addUrl", json!({"url": url, "name": "Parcels", "service": true})).unwrap();
    wait_for_ogc(&mut h, |app| app.session.map().layer_by_name("Parcels").is_some());
    let app = h.state();
    let notes: Vec<_> = app.session.notices.iter().map(|n| n.text.clone()).collect();
    let parcels = app.session.map().layer_by_name("Parcels").unwrap();
    let ids: Vec<_> = parcels.dataset.features.iter().map(|f| f.attrs[0].as_f64()).collect();
    assert_eq!(ids, [Some(0.0), Some(1.0), Some(2.0)], "{notes:?}");
    assert_eq!(parcels.dataset.source.as_deref(), Some(url.as_str()));
    assert!(!notes.iter().any(|n| n.contains("aren't read") || n.contains("protocol buffers")), "{notes:?}");
    assert!(app.ui.service_pages.is_empty() && app.ui.downloads.is_empty());
    let formats: Vec<_> =
        server.requests().into_iter().map(|r| r.query.into_iter().find(|(k, _)| k == "f").map(|(_, v)| v).unwrap_or_default()).collect();
    assert_eq!(formats, ["json", "pbf", "pbf"]);
}

/// An ArcGIS layer added from the app, read off the frame, is drawn as its description's
/// `drawingInfo` says (#2080).
#[test]
fn a_service_layer_from_the_app_comes_in_with_its_services_symbology() {
    use ogc_server::{Route, Server};
    use rustgis_ui_egui::rustgis_engine::map::{Renderer, Rgba, symbology::Marker};
    let layer = "/arcgis/rest/services/P/FeatureServer/0";
    let described = json!({"currentVersion": 11.5, "maxRecordCount": 2, "supportedQueryFormats": "JSON, geoJSON, PBF",
        "hasZ": false, "hasM": false, "advancedQueryCapabilities": {"supportsPagination": true}, "fields": [{"name": "OBJECTID", "type": "esriFieldTypeOID"}],
        "drawingInfo": {"renderer": {"type": "simple", "symbol": {"type": "esriSMS", "style": "esriSMSTriangle", "color": [0, 112, 255, 255], "size": 12}},
            "transparency": 40}})
    .to_string();
    let page = format!("{layer}/query?where=1%3D1&outFields=*&resultOffset=0&resultRecordCount=2&orderByFields=OBJECTID&f=pbf");
    let server = Server::new(vec![Route::new(layer, &described), Route::bytes(&page, esripbf_answers::page(&[0, 1], false, "OBJECTID"))]);
    let mut h = harness();
    h.step();
    let url = format!("{}{layer}/query?where=1%3D1&outFields=*&f=geojson", server.base);
    h.state_mut().run("ui.addUrl", json!({"url": url, "name": "Hydrants", "service": true})).unwrap();
    wait_for_ogc(&mut h, |app| app.session.map().layer_by_name("Hydrants").is_some());
    let hydrants = h.state().session.map().layer_by_name("Hydrants").unwrap();
    let Renderer::Single(sym) = hydrants.renderer else { panic!("{:?}", hydrants.renderer) };
    // 12 ArcGIS points are 16 of RustGIS's (#4456).
    assert_eq!((sym.marker, sym.fill, sym.size), (Marker::Triangle, Rgba::rgb(0, 112, 255), 16.0));
    assert_eq!(hydrants.transparency, 40.0);
    // Read whole, nothing is lost or said (#4456).
    let notices = &h.state().session.notices;
    assert!(
        !notices.iter().any(|n| n.text.starts_with("Hydrants")
            || n.loss() == Some(rustgis_ui_egui::rustgis_engine::data::loss::LossCode::ApproximatedServiceStyle)),
        "{notices:?}"
    );
}

/// An ArcGIS layer added from the app whose description couldn't be read, or whose query asks for
/// a window of its own and so reads none, keeps RustGIS's own symbol and says why (#2152).
#[test]
fn a_service_layer_from_the_app_says_why_its_services_symbology_didnt_come_in() {
    use ogc_server::{Route, Server, arcgis_page};
    use rustgis_ui_egui::rustgis_engine::map::Renderer;
    // No description, only the features.
    let layer = "/arcgis/rest/services/P/FeatureServer/0";
    let server = Server::new(vec![Route::new(&format!("{layer}/query"), &arcgis_page(&[0, 1], false))]);
    let mut h = harness();
    h.step();
    let cases = [("Broken", "", "which RustGIS couldn't read ("), ("Window", "&resultRecordCount=5", "not read for an address")];
    for (name, query, why) in cases {
        let url = format!("{}{layer}/query?where=1%3D1&outFields=*&f=geojson{query}", server.base);
        h.state_mut().run("ui.addUrl", json!({"url": url, "name": name, "service": true})).unwrap();
        wait_for_ogc(&mut h, |app| app.session.map().layer_by_name(name).is_some());
        let app = h.state();
        let added = app.session.map().layer_by_name(name).unwrap();
        assert!(matches!(&added.renderer, Renderer::Single(_)), "{:?}", added.renderer);
        let said = format!("{name}: its service's symbology, {why}");
        // All of it left out: the coded loss a part left out is (#4456).
        let notice = app.session.notices.iter().find(|n| n.text.starts_with(&said));
        assert_eq!(
            notice.and_then(|n| n.loss()),
            Some(rustgis_ui_egui::rustgis_engine::data::loss::LossCode::ApproximatedServiceStyle),
            "{:?}",
            app.session.notices
        );
    }
}

/// A service layer whose features can't be fetched at all is said as an error, and its download
/// is forgotten: no layer is added and nothing is left waiting.
#[test]
fn service_features_that_cant_be_fetched_are_said() {
    use ogc_server::{Route, Server};
    let server = Server::new(vec![Route::new("/collections/wells", "{}")]);
    let mut h = harness();
    h.step();
    let url = format!("{}/collections/missing/items", server.base);
    let before = h.state().session.map().layers.len();
    // Downloads are numbered in turn: the next one is the service's.
    let probe = h.state_mut().session.download_started();
    h.state_mut().session.download_failed(probe);
    h.state_mut().run("ui.addUrl", json!({"url": url, "name": "Missing", "service": true})).unwrap();
    assert!(h.state().session.download_is_pending(probe + 1));
    wait_for_ogc(&mut h, |app| app.ui.service_pages.is_empty());
    let app = h.state();
    assert!(app.session.notices.iter().any(|n| n.error && n.text.starts_with(&url)), "{:?}", app.session.notices);
    assert_eq!(app.session.map().layers.len(), before);
    assert!(!app.session.download_is_pending(probe + 1), "the failed download is forgotten");
}

/// A project by its web address (a `?project=` link) downloads off the frame and replaces the
/// open project when it lands, its layers and view with it; a failed download is said and keeps
/// the open project.
#[test]
fn a_project_from_a_web_address_opens_when_it_lands() {
    use std::io::{Read, Write};
    let mut h = harness();
    h.step();
    let mut shared = h.state().session.project.clone();
    shared.name = "Shared map".into();
    let layers = shared.map().layers.len();
    let body = serde_json::to_string(&shared).unwrap().into_bytes();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().take(1) {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf);
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = s.write_all(&body);
        }
    });
    h.state_mut().run("project.new", json!({})).unwrap();
    assert!(h.state_mut().run("ui.openUrl", json!({})).is_err());
    // An API's address, without the extension, is still read as a project.
    h.state_mut().run("ui.openUrl", json!({"url": format!("http://{addr}/maps/7/project?v=2")})).unwrap();
    for _ in 0..100 {
        h.step();
        if h.state().session.project.name == "Shared map" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for the downloaded project
    }
    assert_eq!(h.state().session.project.name, "Shared map");
    assert_eq!(h.state().session.map().layers.len(), layers);
    assert!(h.state().ui.project_download.is_none());
    h.state_mut().run("ui.openUrl", json!({"url": "http://169.254.169.254/a.rgis"})).unwrap();
    h.step();
    assert!(h.state().session.notices.iter().any(|n| n.error && n.text.contains("never fetched")));
    assert_eq!(h.state().session.project.name, "Shared map");
}

/// A project still downloading when another project is opened doesn't replace it; a pending item
/// picker isn't taken by the download either.
#[test]
fn a_late_project_download_leaves_the_newer_project_and_the_picker_alone() {
    use std::io::{Read, Write};
    let mut h = harness();
    h.step();
    let mut shared = h.state().session.project.clone();
    shared.name = "Late map".into();
    let body = serde_json::to_string(&shared).unwrap().into_bytes();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        for stream in listener.incoming().take(2) {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf);
            // the first answer waits until the test has opened another project
            let _ = wait.recv_timeout(std::time::Duration::from_secs(5));
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = s.write_all(&body);
        }
    });
    h.state_mut().run("ui.openUrl", json!({"url": format!("http://{addr}/late.rgis")})).unwrap();
    h.state_mut().run("project.new", json!({})).unwrap();
    let newer = h.state().session.project.name.clone();
    go.send(()).unwrap();
    for _ in 0..100 {
        h.step();
        if h.state().ui.project_download.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for the stale project download
    }
    assert!(h.state().ui.project_download.is_none());
    assert_eq!(h.state().session.project.name, newer);
    assert!(h.state().session.notices.iter().any(|n| n.text.contains("after another project was opened")));
    // With an item picker waiting, a downloaded project opens as a project and the picker keeps waiting.
    h.state_mut().ui.pending_open = Some("style.add");
    let _ = go.send(());
    h.state_mut().run("ui.openUrl", json!({"url": format!("http://{addr}/late.rgis")})).unwrap();
    for _ in 0..100 {
        h.step();
        if h.state().session.project.name == "late" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for the later project download
    }
    assert_eq!(h.state().session.project.name, "late");
    assert_eq!(h.state().ui.pending_open, Some("style.add"));
}

/// Add From Service connects in the background and lists the service's layers in the dialog.
#[test]
fn a_service_is_listed_when_its_capabilities_land() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let body = br#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink"><Service><Title>Local</Title></Service><Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="http://127.0.0.1/wms?"/></Get></HTTP></DCPType></GetMap></Request><Layer><CRS>EPSG:3857</CRS><Layer><Name>a</Name><Title>A</Title></Layer></Layer></Capability></WMS_Capabilities>"#;
        for stream in listener.incoming().take(1) {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf);
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = s.write_all(body);
        }
    });
    let mut h = harness();
    h.state_mut().run("ui.addService", json!(null)).unwrap();
    h.step();
    h.state_mut().run("ui.addService", json!({"url": format!("http://{addr}/wms"), "type": "wms"})).unwrap();
    for _ in 0..100 {
        h.step();
        if h.state().ui.service.as_ref().is_some_and(|c| c.listing.is_some() || c.error.is_some() || c.failure.is_some()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for service capabilities
    }
    let conn = h.state().ui.service.as_ref().unwrap();
    assert_eq!(conn.error, None);
    assert_eq!(conn.listing.as_ref().unwrap()["layers"][0]["name"], "a");
    h.step();
}

/// Whether typing in Add From Service's filter has paused long enough for its search
/// (`SEARCH_PAUSE`), set rather than waited for: a slow frame neither runs it early nor late.
enum Pause {
    Waiting,
    Over,
}

fn typed_at(app: &mut RustGisApp, pause: Pause) {
    let now = web_time::Instant::now();
    let at = match pause {
        Pause::Waiting => now + std::time::Duration::from_secs(3600),
        Pause::Over => now.checked_sub(std::time::Duration::from_secs(1)).expect("a clock past its first second"),
    };
    app.ui.service.as_mut().unwrap().typed.as_mut().expect("the filter was typed").1 = at;
}

/// A listing that stops short says in Add From Service how many layers there are, that its filter
/// searches all of them, and how many of them are shown, in one place and not three.
#[test]
fn a_cut_listing_says_what_the_filter_searches() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let types: String = (1..=2001).map(|i| format!("<FeatureType><Name>t:{i}</Name></FeatureType>")).collect();
        let body = format!(
            r#"<WFS_Capabilities version="2.0.0"><ServiceIdentification><Title>Local</Title></ServiceIdentification><OperationsMetadata><Operation name="GetFeature"><DCP><HTTP><Get href="http://127.0.0.1/wfs?"/></HTTP></DCP></Operation></OperationsMetadata><FeatureTypeList>{types}</FeatureTypeList></WFS_Capabilities>"#
        );
        for stream in listener.incoming().take(1) {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf);
            let _ = write!(
                s,
                "HTTP/1.1 200 OK
Content-Length: {}
Connection: close

",
                body.len()
            );
            let _ = s.write_all(body.as_bytes());
        }
    });
    let mut h = harness();
    h.state_mut().run("ui.addService", json!(null)).unwrap();
    h.step();
    h.state_mut().run("ui.addService", json!({"url": format!("http://{addr}/wfs"), "type": "wfs"})).unwrap();
    for _ in 0..200 {
        h.step();
        if h.state().ui.service.as_ref().is_some_and(|c| c.listing.is_some() || c.error.is_some() || c.failure.is_some()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for the filtered listing
    }
    let conn = h.state().ui.service.as_ref().unwrap();
    assert_eq!(conn.error, None);
    assert_eq!(conn.listing.as_ref().unwrap()["total"], 2001);
    h.step();
    h.step();
    h.get_by_label_contains("Local: 2001 layers");
    h.get_by_label("The first 2000 of them are listed; the filter searches all of them.");
    h.get_by_label("500 of 2000 are listed.");
    assert!(h.query_by_label_contains("only the first 2000").is_none(), "the note isn't said twice");
    h.state_mut().ui.service_browse.filter = "t:20".into();
    h.step();
    h.step();
    assert!(h.query_by_label_contains("are listed.").is_none(), "its 12 matches are all shown");
    // A layer past the first 2000 is found once typing pauses: all of them are searched (#1577).
    h.state_mut().ui.service_browse.filter = "T:2001".into();
    h.step();
    typed_at(h.state_mut(), Pause::Waiting);
    h.step();
    h.get_by_label("Searching all 2001 layers…");
    assert!(h.query_by_label_contains("t:2001").is_none(), "not among the 2000 listed");
    typed_at(h.state_mut(), Pause::Over);
    h.step();
    h.step();
    assert!(h.query_by_label_contains("Searching all").is_none());
    h.get_by_label_contains("t:2001");
    let conn = h.state().ui.service.as_ref().unwrap();
    let a = conn.added.as_ref().unwrap();
    assert!(a.searched && a.matched == 1 && a.rows.len() == 1);
    // Its row adds it from the search's answer, as a listed row would.
    let row = &conn.search.as_ref().unwrap().listing.as_ref().unwrap()["layers"][a.rows[0].0];
    assert_eq!(row["name"], "t:2001");
    // More matches than a search lists: its note says so, not only how many rows are shown.
    h.state_mut().ui.service_browse.filter = "t:".into();
    h.step();
    typed_at(h.state_mut(), Pause::Over);
    h.step();
    h.step();
    h.get_by_label("only the first 2000 of 2001 matching layers are listed; service.add takes any of them by name");
    h.get_by_label("500 of 2001 are listed.");
    // Cleared, the listing is filtered here again.
    h.state_mut().ui.service_browse.filter.clear();
    h.step();
    h.step();
    h.get_by_label("The first 2000 of them are listed; the filter searches all of them.");
}

#[test]
fn connections_section_and_dialog() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let body = br#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink"><Service><Title>Local</Title></Service><Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="http://127.0.0.1/wms?"/></Get></HTTP></DCPType></GetMap></Request><Layer><CRS>EPSG:3857</CRS><Layer><Name>a</Name><Title>A</Title></Layer></Layer></Capability></WMS_Capabilities>"#;
        for stream in listener.incoming().take(1) {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf);
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = s.write_all(body);
        }
    });
    let mut h = harness();
    h.state_mut().run("connection.new", json!({"kind":"wms","address":"https://w.example/wms","name":"State WMS","group":"Work"})).unwrap();
    h.state_mut().run("ui.pane.sources", json!({})).unwrap();
    h.step();
    h.get_by_label("Work");
    h.get_by_label("State WMS");
    assert!(h.query_by_label("STAC APIs").is_none());
    assert!(h.state_mut().run("ui.dialog", json!({"name":"newConnection"})).is_err());
    h.state_mut().run("ui.connection", json!({"kind":"wms"})).unwrap();
    assert_eq!(h.state().dialogs.open, Some("newConnection"));
    let address = format!("http://{addr}/wms");
    h.state_mut().ui.connection.name = "Local".into();
    h.state_mut().ui.connection.address = address.clone();
    h.step();
    h.step();
    h.get_by_label("Test").click();
    for _ in 0..100 {
        h.step();
        if h.state().dialogs.info.as_ref().is_some_and(|s| s.contains("1 layers")) || h.state().dialogs.error.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for connection test feedback
    }
    assert_eq!(h.state().dialogs.error, None);
    assert!(
        h.state().dialogs.info.as_ref().is_some_and(|s| s.contains("Local: 1 layers")),
        "info: {:?}, pending: {}",
        h.state().dialogs.info,
        h.state().ui.connection.test.is_some()
    );
    assert_eq!(h.state().session.connections.connections.len(), 1);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Save").click();
    h.step();
    assert_eq!(h.state().dialogs.open, None);
    let c = h.state().session.connections.find("Local").unwrap();
    assert_eq!(c.address, address);
    let id = c.id.clone();
    h.state_mut().run("ui.connection", json!({"id":"Local"})).unwrap();
    assert_eq!(h.state().dialogs.open, Some("editConnection"));
    assert_eq!(h.state().ui.connection.name, "Local");
    h.state_mut().ui.connection.group = "Lab".into();
    h.step();
    h.step();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Save").click();
    h.step();
    let c = h.state().session.connections.find("Local").unwrap();
    assert_eq!(c.group, "Lab");
    assert_eq!(c.id, id);
    h.step();
    h.step();
    h.get_by_label("Local").click_secondary();
    // The menu settles over a few frames; clicking its first layout can miss "Remove".
    for _ in 0..4 {
        h.step();
    }
    h.get_by_label("Remove").click();
    h.step();
    assert!(h.state().session.connections.find("Local").is_none());
}

#[test]
fn add_service_keeps_and_picks_connections() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let body = br#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink"><Service><Title>Local</Title></Service><Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="http://127.0.0.1/wms?"/></Get></HTTP></DCPType></GetMap></Request><Layer><CRS>EPSG:3857</CRS><Layer><Name>a</Name><Title>A</Title></Layer></Layer></Capability></WMS_Capabilities>"#;
        for stream in listener.incoming().take(3) {
            let mut stream = stream.unwrap();
            stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf).unwrap();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            stream.write_all(body).unwrap();
        }
    });
    let wait_for_listing = |h: &mut egui_kittest::Harness<'_, RustGisApp>| {
        for _ in 0..100 {
            h.step();
            if h.state().ui.service.as_ref().is_some_and(|c| c.listing.is_some() || c.error.is_some() || c.failure.is_some()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for the selected service listing
        }
        let conn = h.state().ui.service.as_ref().unwrap();
        assert_eq!(conn.error, None);
        assert!(conn.failure.is_none());
        assert_eq!(conn.listing.as_ref().unwrap()["layers"][0]["name"], "a");
        h.step();
    };
    let mut h = harness();
    let url = format!("http://{addr}/wms");
    let other = h.state_mut().run("connection.new", json!({"kind":"wms","address":url,"name":"Other user"})).unwrap();
    let other_id = other["id"].as_str().unwrap().to_string();
    h.state_mut().run("ui.addService", json!({"url":url,"type":"wms"})).unwrap();
    wait_for_listing(&mut h);
    assert_eq!(h.state().session.connections.connections.len(), 1, "connecting never saves automatically");
    assert_eq!(h.state().dialogs.connection, None);
    h.get_by_label("Save as Connection").click();
    h.step();
    let same_address: Vec<_> = h.state().session.connections.connections.iter().filter(|c| c.address == url).collect();
    assert_eq!(same_address.len(), 2, "an existing address is not a connection identity");
    let saved = same_address.into_iter().find(|c| c.id != other_id).unwrap();
    let saved_id = saved.id.clone();
    assert_ne!(saved.name, other["name"].as_str().unwrap(), "the new connection has a unique default name");
    assert_eq!(saved.kind, "wms");
    assert_eq!(h.state().dialogs.connection.as_deref(), Some(saved_id.as_str()));
    h.step();
    assert!(h.query_by_label("Save as Connection").is_none());

    h.state_mut().ui.service = None;
    h.state_mut().run("ui.dialog", json!({"name":"addService"})).unwrap();
    h.step();
    h.step();
    h.query_all_by_role(egui::accesskit::Role::ComboBox).find(|n| n.value().as_deref() == Some("Pick one…")).unwrap().click();
    h.step();
    // What it opened shows on the next frame.
    h.step();
    h.get_by_label("Other user").click();
    h.step();
    assert_eq!(h.state().dialogs.connection.as_deref(), Some(other_id.as_str()));
    assert_eq!(h.state().dialogs.text, url);
    wait_for_listing(&mut h);
    assert!(h.query_by_label("Save as Connection").is_none());

    let edited = format!("{url}?x=1");
    h.state_mut().dialogs.text = edited.clone();
    h.state_mut().run("ui.addService", json!({"url":edited,"type":"wms"})).unwrap();
    wait_for_listing(&mut h);
    assert_eq!(h.state().dialogs.connection.as_deref(), Some(other_id.as_str()));
    h.get_by_label("Save as Connection");
    assert_eq!(h.state().session.connections.connections.len(), 2);
    server.join().unwrap();
}

#[test]
fn add_database_picks_and_keeps_connections() {
    let mut h = harness();
    let address = "postgres:host=db.example dbname=gis user=me";
    let picked = h.state_mut().run("connection.new", json!({"kind":"postgres","address":address,"name":"Picked DB"})).unwrap();
    let picked_id = picked["id"].as_str().unwrap().to_string();
    h.state_mut().run("ui.dialog", json!({"name":"addDatabase"})).unwrap();
    h.step();
    h.step();
    h.query_all_by_role(egui::accesskit::Role::ComboBox).find(|n| n.value().as_deref() == Some("Pick one…")).unwrap().click();
    h.step();
    // What it opened shows on the next frame.
    h.step();
    h.get_by_label("Picked DB").click();
    h.step();
    assert_eq!(h.state().dialogs.a, address);
    assert_eq!(h.state().dialogs.connection.as_deref(), Some(picked_id.as_str()));
    assert!(h.state().dialogs.b.is_empty(), "picking a connection never fills the password");
    // Simulate a successful List Tables without needing a database server.
    h.state_mut().dialogs.listed = Some(address.into());
    h.step();
    assert!(h.query_by_label("Save as Connection").is_none());

    // The same address entered by hand is still a new connection.
    h.state_mut().dialogs.connection = None;
    h.step();
    h.get_by_label("Save as Connection").click();
    h.step();
    let same_address: Vec<_> = h.state().session.connections.connections.iter().filter(|c| c.address == address).collect();
    assert_eq!(same_address.len(), 2);
    let saved = same_address.into_iter().find(|c| c.id != picked_id).unwrap();
    let saved_id = saved.id.clone();
    assert_eq!(saved.kind, "postgres");
    assert_ne!(saved.name, "Picked DB");
    assert_eq!(h.state().dialogs.connection.as_deref(), Some(saved_id.as_str()));
    h.step();
    assert!(h.query_by_label("Save as Connection").is_none());
    h.state_mut().dialogs.connection = None;
    h.state_mut().dialogs.listed = None;
    h.step();
    assert!(h.query_by_label("Save as Connection").is_none(), "an unlisted endpoint cannot be kept");
}

/// A blank name connects as "default"; once that endpoint is kept, the form shows it as the
/// selected saved connection instead of offering to keep it again.
#[test]
fn s3_dialog_selects_the_kept_connection_after_a_blank_name_connect() {
    let mut h = harness();
    h.state_mut().run("ui.dialog", json!({"name":"s3"})).unwrap();
    h.step();
    h.step();
    // Other tests may have live process-wide connections, so the section can start collapsed.
    if h.query_by_role_and_label(egui::accesskit::Role::Button, "Connect").is_none() {
        h.get_by_label("Connection").click();
        h.run_steps(3);
    }
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Connect").click();
    h.step();
    h.get_by_label("Save as Connection").click();
    h.step();
    h.step();
    assert_eq!(h.state().session.connections.connections.len(), 1);
    assert!(h.query_by_label("Save as Connection").is_none());
    assert!(h.query_by_label("Rename it to save it: a connection has this name").is_none());
    assert!(h.query_all_by_role(egui::accesskit::Role::ComboBox).any(|n| n.value().as_deref() == Some("default")));
    rustgis_ui_egui::rustgis_engine::render::rustgis_tiles::s3::disconnect("default");
}

/// A table list and the table chosen belong to the address they were listed for: editing the
/// address by hand drops them, so Add never reads a table name against another database.
#[test]
fn add_database_drops_stale_tables_when_the_address_is_edited() {
    use egui::accesskit::Role;
    let mut h = harness();
    let address = "postgres:host=db.example dbname=gis user=me";
    h.state_mut().run("ui.dialog", json!({"name":"addDatabase"})).unwrap();
    h.state_mut().dialogs.a = address.into();
    h.state_mut().dialogs.list = vec!["public.parcels".into()];
    h.state_mut().dialogs.c = "public.parcels".into();
    h.state_mut().dialogs.listed = Some(address.into());
    h.step();
    h.step();
    assert_eq!(h.state().dialogs.c, "public.parcels", "an unchanged address keeps its tables");
    h.query_all_by_role(Role::TextInput).find(|n| n.value().as_deref() == Some(address)).unwrap().focus();
    h.step();
    h.key_press(egui::Key::End);
    h.event(egui::Event::Text("x".into()));
    h.step();
    h.step();
    assert_eq!(h.state().dialogs.a, format!("{address}x"));
    assert!(h.state().dialogs.list.is_empty());
    assert!(h.state().dialogs.c.is_empty());
    assert_eq!(h.state().dialogs.listed, None);
}

/// A failed re-list can't leave the old tables behind: they would no longer be tied to an address
/// the stale-listing check can see, and the table chosen could be sent to another database.
#[test]
fn add_database_failed_relist_drops_the_old_tables() {
    let mut h = harness();
    // Nothing listens on port 9 of the loopback address: listing is refused at once.
    let address = "postgres:host=127.0.0.1 port=9 dbname=gis user=me";
    h.state_mut().run("ui.dialog", json!({"name":"addDatabase"})).unwrap();
    h.state_mut().dialogs.a = address.into();
    h.state_mut().dialogs.list = vec!["public.parcels".into()];
    h.state_mut().dialogs.c = "public.parcels".into();
    h.state_mut().dialogs.listed = Some(address.into());
    h.step();
    h.step();
    h.get_by_label("List Tables").click();
    h.step();
    h.step();
    assert!(h.state().dialogs.error.is_some(), "the listing must have failed");
    assert_eq!(h.state().dialogs.listed, None);
    assert!(h.state().dialogs.list.is_empty());
    assert!(h.state().dialogs.c.is_empty());
}

/// Collections belong to the API they were listed from: typing another address drops them.
#[test]
fn stac_dialog_drops_stale_collections_when_the_address_is_edited() {
    use egui::accesskit::Role;
    let mut h = harness();
    let api = "https://one.example/stac/v1";
    h.state_mut().run("ui.dialog", json!({"name":"stac"})).unwrap();
    h.state_mut().ui.stac.api = api.into();
    h.state_mut().ui.stac.collections = vec![("old-collection".into(), "Old".into())];
    h.state_mut().ui.stac.collection = "old-collection".into();
    h.step();
    h.step();
    h.query_all_by_role(Role::TextInput).find(|n| n.value().as_deref() == Some(api)).unwrap().focus();
    h.step();
    h.key_press(egui::Key::End);
    h.event(egui::Event::Text("2".into()));
    h.step();
    h.step();
    assert_eq!(h.state().ui.stac.api, format!("{api}2"));
    assert!(h.state().ui.stac.collections.is_empty());
    assert!(h.state().ui.stac.collection.is_empty(), "the collection picked belongs to the old API");
}

#[test]
fn stac_dialog_keeps_and_picks_connections() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let body = br#"{"collections":[{"id":"c1","title":"C"}]}"#;
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
        let mut buf = [0u8; 2048];
        let _ = stream.read(&mut buf).unwrap();
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())
            .unwrap();
        stream.write_all(body).unwrap();
    });
    let mut h = harness();
    let api = format!("http://{addr}/stac");
    h.state_mut().ui.stac.api = api.clone();
    h.state_mut().run("ui.dialog", json!({"name":"stac"})).unwrap();
    h.step();
    h.get_by_label("Collections").click();
    for _ in 0..100 {
        h.step();
        if !h.state().ui.stac.collections.is_empty() || h.state().ui.stac.error.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for STAC collections
    }
    assert_eq!(h.state().ui.stac.error, None);
    assert_eq!(h.state().ui.stac.collections, vec![("c1".to_string(), "C".to_string())]);
    assert_eq!(h.state().ui.stac.listed, api);
    assert!(h.state().session.connections.connections.is_empty(), "listing never saves automatically");
    h.step();
    h.get_by_label("Save as Connection").click();
    h.step();
    assert_eq!(h.state().session.connections.connections.len(), 1);
    let saved = &h.state().session.connections.connections[0];
    let saved_id = saved.id.clone();
    assert_eq!(saved.kind, "stac");
    assert_eq!(saved.address, api);
    assert_eq!(h.state().ui.stac.connection.as_deref(), Some(saved_id.as_str()));
    h.step();
    assert!(h.query_by_label("Save as Connection").is_none());

    h.state_mut().run("connection.edit", json!({"id":saved_id,"name":"Picked STAC"})).unwrap();
    h.state_mut().ui.stac.api = "https://other.example/stac".into();
    h.step();
    h.query_all_by_role(egui::accesskit::Role::ComboBox).find(|n| n.value().as_deref() == Some("Other")).unwrap().click();
    h.step();
    // What it opened shows on the next frame.
    h.step();
    h.get_by_label("Picked STAC").click();
    h.step();
    assert_eq!(h.state().ui.stac.api, api);
    assert!(h.state().ui.stac.collections.is_empty(), "the existing combo resets collections when picking a saved API");
    assert_eq!(h.state().ui.stac.connection.as_deref(), Some(saved_id.as_str()));
    server.join().unwrap();
}

#[test]
fn connections_postgres_requires_an_address() {
    use egui::accesskit::Role;
    let mut h = harness();
    for address in ["", " \t "] {
        h.state_mut().run("ui.connection", json!({"kind":"postgres"})).unwrap();
        h.state_mut().ui.connection.address = address.into();
        h.step();
        h.step();
        h.get_by_role_and_label(Role::Button, "Save").click();
        h.step();
        assert_eq!(h.state().dialogs.open, Some("newConnection"));
        assert!(h.state().dialogs.error.is_some());
        assert!(h.state().session.connections.connections.is_empty());
        h.get_by_role_and_label(Role::Button, "Test").click();
        h.step();
        assert!(h.state().dialogs.error.as_ref().unwrap().contains("isn't a postgres address"));
        assert!(h.state().dialogs.info.is_none());
        assert!(h.state().session.connections.connections.is_empty());
    }
    let address = "host=127.0.0.1 port=9 dbname=connection_form user=u";
    h.state_mut().ui.connection.name = "Bare PostgreSQL".into();
    h.state_mut().ui.connection.address = address.into();
    h.step();
    h.get_by_role_and_label(Role::Button, "Save").click();
    h.step();
    assert_eq!(h.state().dialogs.open, None);
    let connection = h.state().session.connections.find("Bare PostgreSQL").unwrap();
    let id = connection.id.clone();
    assert_eq!(connection.address, format!("postgres:{address}"));
    h.state_mut().run("ui.connection", json!({"id":id})).unwrap();
    h.state_mut().ui.connection.address = "  ".into();
    h.step();
    h.step();
    h.get_by_role_and_label(Role::Button, "Save").click();
    h.step();
    assert_eq!(h.state().dialogs.open, Some("editConnection"));
    assert!(h.state().dialogs.error.is_some());
    assert_eq!(h.state().session.connections.find(&id).unwrap().address, format!("postgres:{address}"));
}

#[test]
fn connections_test_feedback_tracks_edited_inputs() {
    use egui::accesskit::Role;
    use std::io::{Read, Write};
    use std::time::Duration;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/stac", listener.local_addr().unwrap());
    let (started, requests) = std::sync::mpsc::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        let bodies: [&[u8]; 3] =
            [br#"{"collections":[{"id":"old","title":"Old"}]}"#, br#"{"collections":[{"id":"current","title":"Current"}]}"#, b"not JSON"];
        for body in bodies {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0; 2048];
            assert!(stream.read(&mut buf).unwrap() > 0, "the client must send a request before the response is released");
            if started.send(()).is_err() || wait.recv_timeout(Duration::from_secs(5)).is_err() {
                break;
            }
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            stream.write_all(body).unwrap();
        }
    });
    let mut h = harness();
    h.state_mut().run("ui.connection", json!({"kind":"stac"})).unwrap();
    h.state_mut().ui.connection.name = "Endpoint".into();
    h.state_mut().ui.connection.address = address.clone();
    h.step();
    h.step();
    h.get_by_role_and_label(Role::Button, "Test").click();
    h.step();
    requests.recv_timeout(Duration::from_secs(5)).unwrap();
    let old = h.state().ui.connection.test.as_ref().unwrap().1.clone();
    h.query_all_by_role(Role::TextInput).find(|n| n.value().as_deref() == Some(&address)).unwrap().focus();
    h.step();
    h.key_press(egui::Key::End);
    h.event(egui::Event::Text("/changed".into()));
    h.step();
    assert_eq!(h.state().ui.connection.address, format!("{address}/changed"));
    assert!(h.state().ui.connection.test.is_none(), "editing must discard the pending test");
    assert_eq!(h.state().dialogs.info, None);
    release.send(()).unwrap();
    for _ in 0..250 {
        h.step();
        if old.lock().unwrap().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20)); // test-wait: legacy polling for the old connection probe
    }
    assert!(old.lock().unwrap().is_some(), "the discarded request must actually finish");
    assert_eq!(h.state().dialogs.info, None);
    assert_eq!(h.state().dialogs.error, None);

    // A new test can run immediately; editing also clears its completed success or failure.
    for succeeds in [true, false] {
        h.get_by_role_and_label(Role::Button, "Test").click();
        h.step();
        requests.recv_timeout(Duration::from_secs(5)).unwrap();
        release.send(()).unwrap();
        for _ in 0..250 {
            h.step();
            if h.state().ui.connection.test.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20)); // test-wait: legacy polling for the edited connection probe
        }
        assert!(h.state().ui.connection.test.is_none());
        if succeeds {
            assert!(h.state().dialogs.info.as_ref().unwrap().contains("1 collections"));
            assert_eq!(h.state().dialogs.error, None);
        } else {
            assert!(h.state().dialogs.error.is_some());
            assert_eq!(h.state().dialogs.info, None);
        }
        let name = h.state().ui.connection.name.clone();
        h.query_all_by_role(Role::TextInput).find(|n| n.value().as_deref() == Some(&name)).unwrap().focus();
        h.step();
        h.key_press(egui::Key::End);
        h.event(egui::Event::Text(" changed".into()));
        h.step();
        assert_eq!(h.state().ui.connection.name, format!("{name} changed"));
        assert_eq!(h.state().dialogs.info, None);
        assert_eq!(h.state().dialogs.error, None);
    }
    server.join().unwrap();
    assert!(h.state().session.connections.connections.is_empty());
}

/// Expanding a connection lists its datasets, a click selects and Add Selected adds each as its
/// own undo step, and Refresh forgets the list.
#[test]
fn connections_tree_browses_and_adds() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let body = format!(
            r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink"><Service><Title>Local</Title></Service><Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="http://{addr}/wms?"/></Get></HTTP></DCPType></GetMap></Request><Layer><CRS>EPSG:3857</CRS><Layer><Name>a</Name><Title>A</Title></Layer><Layer><Name>b</Name><Title>B</Title></Layer></Layer></Capability></WMS_Capabilities>"#
        );
        for stream in listener.incoming().take(1) {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf);
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = s.write_all(body.as_bytes());
        }
    });
    // Frames 0.05 s apart, so two clicks fall within egui's double-click delay.
    let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 860.0)).with_max_steps(64).with_step_dt(0.05).build_ui_state(
        |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        RustGisApp::with_sample(),
    );
    h.state_mut().run("connection.new", json!({"kind":"wms","address":format!("http://{addr}/wms"),"name":"Local"})).unwrap();
    h.state_mut().run("ui.pane.sources", json!({})).unwrap();
    h.step();
    assert!(h.query_by_label("A").is_none(), "nothing is listed before the connection is opened");
    h.get_by_label("Local").click();
    for _ in 0..100 {
        h.step();
        if h.query_by_label("A").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20)); // test-wait: legacy polling for the expanded connection tree
    }
    assert!(h.query_by_label("A").is_some(), "the layers are listed under the connection");
    let before = h.state().session.map().tiles.len();
    h.get_by_label("A").click();
    h.step();
    h.get_by_label("B").click();
    h.step();
    assert_eq!(h.state().ui.connection_tree.picks.len(), 2);
    // The selection is added from a dataset's menu: each layer is its own undo step.
    h.get_by_label("B").click_secondary();
    h.step();
    h.step();
    h.get_by_label("Add Selected (2)").click();
    h.step();
    h.step();
    assert_eq!(h.state().session.map().tiles.len(), before + 2);
    assert!(h.state().ui.connection_tree.picks.is_empty());
    h.state_mut().run("edit.undo", json!(null)).unwrap();
    // Each layer was its own step: one undo takes one layer.
    assert_eq!(h.state().session.map().tiles.len(), before + 1);
    h.state_mut().run("edit.undo", json!(null)).unwrap();
    assert_eq!(h.state().session.map().tiles.len(), before);
    // A double-click adds the one dataset, leaving nothing selected.
    // (egui counts clicks in a row: let the earlier ones age out of its triple-click window first.)
    for _ in 0..14 {
        h.step();
    }
    h.get_by_label("A").click();
    h.step();
    h.get_by_label("A").click();
    h.step();
    h.step();
    assert_eq!(h.state().session.map().tiles.len(), before + 1);
    assert!(h.state().ui.connection_tree.picks.is_empty());
    h.state_mut().run("edit.undo", json!(null)).unwrap();
    assert_eq!(h.state().session.map().tiles.len(), before);
    // Recent now lists the added layer under "Local" too, above the connection's own row.
    h.query_all_by_label("Local").last().unwrap().click_secondary();
    h.step();
    // What it opened shows on the next frame.
    h.step();
    h.get_by_label("Refresh").click();
    h.step();
    h.step();
    assert!(h.query_by_label("A").is_none(), "refreshing forgets the list until it is read again");
}

/// Save in the web app (issue #197): the browser has no save dialog, so the first Save and every
/// Save As ask for the file name, and Save then downloads under it; an opened file keeps its name.
/// A download offered isn't a file saved (the user can cancel the browser's prompt), so the
/// project keeps its unsaved changes and leaving the page still warns.
#[test]
fn web_save_asks_for_the_file_name() {
    let got = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, Vec<u8>)>::new()));
    let log = got.clone();
    let services = rustgis_ui_egui::Services {
        download: Some(Box::new(move |name: &str, bytes: std::sync::Arc<Vec<u8>>| {
            log.lock().unwrap().push((name.to_string(), bytes.to_vec()));
            Ok(())
        })),
        open_async: Some(Box::new(|_| {})),
        ..Default::default()
    };
    let app = RustGisApp::with_sample().with_services(services);
    let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 860.0)).with_max_steps(64).build_ui_state(
        |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    let names = |got: &std::sync::Mutex<Vec<(String, Vec<u8>)>>| got.lock().unwrap().iter().map(|(n, _)| n.clone()).collect::<Vec<_>>();
    // A clean document's Save As rename is itself unsaved; no unrelated dirty edit is needed
    // to keep the browser's close warning active after a download is merely offered.
    h.state_mut().session.mark_saved();
    assert!(!h.state().session.dirty());
    h.state_mut().run("ui.save", json!(null)).unwrap();
    assert_eq!(h.state().dialogs.open, Some("saveProject"));
    assert_eq!(h.state().dialogs.text, "World Atlas.rgis");
    assert!(names(&got).is_empty());
    h.step();
    h.state_mut().dialogs.text = "  ".into();
    h.step();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Save").click();
    h.step();
    assert_eq!(h.state().dialogs.open, Some("saveProject"), "an empty name is refused");
    assert!(h.state().dialogs.error.is_some() && names(&got).is_empty());
    h.state_mut().dialogs.text = "Trip plan".into();
    h.step();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Save").click();
    h.step();
    h.step();
    assert_eq!(h.state().dialogs.open, None);
    assert_eq!(names(&got), ["Trip plan.rgis"]);
    assert_eq!(h.state().session.project.name, "Trip plan");
    assert!(h.state().session.dirty(), "a download offered doesn't mark the project saved");
    assert!(h.state().session.notices.iter().any(|n| n.text.starts_with("Download offered: Trip plan.rgis")));
    // Saved once: Save downloads under that name again without asking; Save As asks.
    h.state_mut().run("ui.save", json!(null)).unwrap();
    assert_eq!(h.state().dialogs.open, None);
    assert_eq!(names(&got), ["Trip plan.rgis", "Trip plan.rgis"]);
    h.state_mut().run("ui.saveAs", json!(null)).unwrap();
    assert_eq!(h.state().dialogs.open, Some("saveProject"));
    assert_eq!(h.state().dialogs.text, "Trip plan.rgis");
    h.state_mut().dialogs.open = None;
    // An opened file names the project, and Save keeps its name.
    let bytes = got.lock().unwrap()[0].1.clone();
    h.state_mut().open_picked("test.rgis", &bytes).unwrap();
    assert_eq!(h.state().session.project.name, "test");
    assert!(!h.state().session.dirty());
    h.state_mut().run("ui.save", json!(null)).unwrap();
    assert_eq!(h.state().dialogs.open, None);
    assert_eq!(names(&got).last().map(String::as_str), Some("test.rgis"));
    assert!(!h.state().session.dirty(), "an unchanged opened project stays clean after a download offer");
    let notice = h.state().session.notices.iter().rev().find(|n| n.text.starts_with("Download offered: test.rgis")).unwrap();
    assert!(!notice.text.contains("unsaved changes"), "{}", notice.text);
    // Another project in its place hasn't been saved: Save asks again, even under the same name.
    let n = names(&got).len();
    h.state_mut().run("project.new", json!({"name": "test"})).unwrap();
    h.state_mut().run("ui.save", json!(null)).unwrap();
    assert_eq!(h.state().dialogs.open, Some("saveProject"));
    assert_eq!(names(&got).len(), n);
    // A name that can't be a file name is offered as one that can.
    h.state_mut().run("project.new", json!({"name": "Roads 2024/25"})).unwrap();
    h.state_mut().run("ui.saveAs", json!(null)).unwrap();
    assert_eq!(h.state().dialogs.text, "Roads 2024-25.rgis");
}

/// Without a browser's downloads, Save Project As (opened by `ui.dialog`) saves nothing and
/// leaves the project as it was.
#[test]
fn save_project_dialog_needs_downloads() {
    let mut h = harness();
    h.state_mut().run("layer.color", json!({"layer": "Countries", "color": "#336699"})).unwrap();
    h.state_mut().run("ui.dialog", json!({"name": "saveProject"})).unwrap();
    h.step();
    h.state_mut().dialogs.text = "Elsewhere".into();
    h.step();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Save").click();
    h.step();
    assert!(h.state().dialogs.error.is_some());
    assert_eq!(h.state().session.project.name, "World Atlas");
    assert!(h.state().session.dirty());
}

#[test]
fn map_context_menu_copies_the_clicked_coordinates() {
    let mut h = harness();
    // In decimal degrees (the default reads in the map's own coordinates).
    h.state_mut().run("ui.coordinateFormat", json!({"format": "decimal"})).unwrap();
    for _ in 0..4 {
        h.step();
    }
    // Right-click the middle of the map.
    let at = egui::pos2(700.0, 500.0);
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Default::default(),
        });
    }
    for _ in 0..4 {
        h.step();
    }
    // The menu's first row is the place, as "lat, lon".
    let c = h.state().map.menu_lonlat.expect("a place under the pointer");
    let label = format!("{:.6}, {:.6}", c.y, c.x);
    // Moving onto the menu leaves the map: the item must stay.
    h.get_by_label(&label).hover();
    for _ in 0..4 {
        h.step();
    }
    h.get_by_label(&label).click();
    h.step();
    let copied = h.output().platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(t) if *t == label));
    assert!(copied, "nothing copied");
}

#[test]
fn bookmarks_menu_removes_bookmarks() {
    let mut h = harness();
    h.state_mut().ui.tab = "Home".into();
    for _ in 0..4 {
        h.step();
    }
    let before = h.state().session.map().bookmarks.len();
    h.get_by_label("Bookmarks").click();
    for _ in 0..4 {
        h.step();
    }
    h.get_by_label("Remove Europe").click();
    for _ in 0..4 {
        h.step();
    }
    let map = h.state().session.map();
    assert_eq!(map.bookmarks.len(), before - 1);
    assert!(!map.bookmarks.iter().any(|b| b.name == "Europe"));
}

#[test]
fn dialogs_can_be_moved() {
    let mut h = harness();
    // A tab without a New Bookmark button: only the dialog's title matches.
    h.state_mut().ui.tab = "Help".into();
    let _ = h.state_mut().run("ui.dialog", json!({"name": "bookmark"}));
    for _ in 0..4 {
        h.step();
    }
    let before = h.get_by_label("New Bookmark").rect();
    // Drag the title bar.
    let from = before.left_top() + egui::vec2(150.0, 12.0);
    let to = from + egui::vec2(-200.0, 120.0);
    let press =
        |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    h.input_mut().events.push(egui::Event::PointerMoved(from));
    h.input_mut().events.push(press(from, true));
    h.step();
    for i in 1..=5 {
        h.input_mut().events.push(egui::Event::PointerMoved(from + (to - from) * (i as f32 / 5.0)));
        h.step();
    }
    h.input_mut().events.push(press(to, false));
    for _ in 0..4 {
        h.step();
    }
    let after = h.get_by_label("New Bookmark").rect();
    assert!((after.left_top() - (before.left_top() + (to - from))).length() < 2.0, "{before:?} → {after:?}");
}

/// "Let your Agents Control RustGIS", in the assistant's "Connect my agent" view: clicking it starts the relay,
/// lets attached agents use files and the network, shows what an agent needs to connect and is
/// remembered; **Turn Off** stops the relay.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn letting_agents_control_rustgis_starts_the_relay_and_shows_how_to_connect() {
    use std::sync::{Arc, Mutex};
    let saved: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let mut app = RustGisApp::with_sample();
    let sink = saved.clone();
    app.services.save_pref = Some(Box::new(move |k: &str, v: &str| {
        if let Ok(mut s) = sink.lock() {
            s.push((k.to_string(), v.to_string()));
        }
    }));
    app.run("ui.pane.assistant", json!({"connect": true})).expect("opens the assistant");
    // A tall window, so the instructions below the button are all laid out.
    let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 2000.0)).with_max_steps(64).build_ui_state(
        |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.step();
    h.step();
    assert!(h.state().relay.is_none(), "off until the user turns it on");
    assert!(h.query_by_label("Copy setup prompt").is_none(), "nothing to connect to while it's off");
    // Whether the default port is free decides which path the click takes here: a RustGIS already
    // open on this machine may hold it.
    let free = std::net::TcpListener::bind(("127.0.0.1", rustgis_ui_egui::rustgis_assistant::relay::DEFAULT_PORT)).is_ok();
    h.get_by_label("Let your Agents Control RustGIS").click();
    h.step();
    h.step();
    let last = |key: &str| saved.lock().unwrap().iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    if !free {
        // The relay couldn't start: the remembered choice goes back off.
        assert!(h.state().relay.is_none());
        assert_eq!(last("agents_control").as_deref(), Some("off"), "a failed start isn't remembered as on");
        assert!(h.query_by_label("Copy setup prompt").is_none());
        return;
    }
    assert!(h.state().relay.is_some(), "the click starts the relay");
    assert_eq!(last("agents_control").as_deref(), Some("on"), "the choice is remembered");
    assert!(h.query_by_label("Copy setup prompt").is_some(), "what an agent needs to connect");
    h.get_by_label("Detailed instructions").click();
    h.step();
    h.step();
    for copy in ["Copy Claude Code command", "Copy Codex command"] {
        assert!(h.query_by_label(copy).is_some(), "{copy}: the commands to run by hand");
    }
    h.get_by_label("Back to Connect my agent").click();
    h.step();
    h.step();
    h.get_by_label("Turn Off").click();
    h.step();
    h.step();
    assert!(h.state().relay.is_none(), "turning it off stops the relay");
    assert_eq!(last("agents_control").as_deref(), Some("off"));
    assert!(h.query_by_label("Let your Agents Control RustGIS").is_some(), "the yes is asked for again");
}

/// Agents on this computer: the switch and its override can be ticked, and stick.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn agents_on_this_computer_switches_tick_and_stick() {
    use std::sync::{Arc, Mutex};
    let saved: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let mut app = RustGisApp::with_sample();
    let sink = saved.clone();
    app.services.save_pref = Some(Box::new(move |k: &str, v: &str| {
        if let Ok(mut s) = sink.lock() {
            s.push((k.to_string(), v.to_string()));
        }
    }));
    app.run("ui.pane.assistant", json!({})).expect("opens the assistant");
    let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 2000.0)).with_max_steps(64).build_ui_state(
        |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    // The first frame loads the assistant's settings and closes the form when they're complete (a
    // key in the environment): open it after that.
    h.step();
    h.run();
    h.get_by_label("Assistant settings").click();
    h.run();
    h.get_by_label("Advanced").click();
    // Let the settings layout settle before targeting the checkbox. Its first-frame center can
    // fall below the checkbox on the next frame.
    h.run();
    h.get_by_label("Agents on this computer").click();
    h.run();
    h.get_by_label("Let the assistant hand tasks to agents on this computer").click();
    h.step();
    h.step();
    {
        let prefs = saved.lock().unwrap();
        assert!(prefs.iter().any(|(k, v)| k == "assistant_local_agents" && v == "on"), "after enabling local agents: {prefs:?}");
    }
    h.get_by_label("Full access").click();
    h.step();
    h.step();
    let s = saved.lock().unwrap().clone();
    assert_eq!(s.iter().rev().find(|(k, _)| k == "assistant_local_agents").map(|(_, v)| v.as_str()), Some("on"), "{s:?}");
    assert!(!s.iter().any(|(k, _)| k == "assistant_agent_windows_access"), "full access lasts until RustGIS closes: {s:?}");
    assert!(h.query_by_label("The agent's requests that offer a one-time approval are allowed automatically.").is_some());
}

#[path = "../../../tests/support/ogc_server.rs"]
mod ogc_server;

#[path = "../../../tests/support/esripbf.rs"]
mod esripbf_answers;

fn wait_for_ogc(h: &mut egui_kittest::Harness<'static, RustGisApp>, ready: impl Fn(&RustGisApp) -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        h.step();
        if ready(h.state()) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "service did not finish: {:?}", h.state().ui.service.as_ref().map(|c| &c.error));
        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: legacy polling for OGC service state
    }
}

#[test]
fn ogc_landing_connect_and_add_use_fixture_documents() {
    use ogc_server::{CATALOG, ITEMS, ROOT, Server};
    let server = Server::fixture();
    let mut h = harness();
    h.state_mut().run("ui.language", json!({"code":"en"})).unwrap();
    h.state_mut().run("project.new", json!(null)).unwrap();
    h.state_mut().run("ui.addService", json!(null)).unwrap();
    h.state_mut().dialogs.text = server.root();
    h.step();
    h.step();
    h.get_by_label("Connect").click();
    wait_for_ogc(&mut h, |app| app.ui.service.as_ref().is_some_and(|c| c.pending.is_none()));
    let conn = h.state().ui.service.as_ref().unwrap();
    assert_eq!(conn.error, None);
    assert_eq!(conn.url, server.root());
    assert_eq!(h.state().dialogs.text, server.root());
    assert_eq!(conn.documents.len(), 1);
    assert_eq!(conn.listing.as_ref().unwrap()["count"], 1);
    h.step();
    h.get_by_label_contains("Places");
    h.get_by_label("Import All").click();
    wait_for_ogc(&mut h, |app| app.session.map().layer_by_name("Places").is_some());
    let dataset = &h.state().session.map().layer_by_name("Places").unwrap().dataset;
    assert_eq!(h.state().session.map().service_groups[0].name, "My OGC Layer");
    assert_eq!(dataset.features.len(), 1);
    assert_eq!(dataset.features[0].geometry, Some(rustgis_engine::data::Geometry::Point(rustgis_engine::geom::Coord::new(10., 50.))));
    let name = dataset.fields.iter().position(|f| f.name == "name").unwrap();
    assert_eq!(dataset.features[0].attrs[name], rustgis_engine::data::Value::Text("Test Place".into()));
    server.assert_fixture_requests(&[ROOT, CATALOG, ITEMS]);
}

#[test]
fn ogc_landing_lists_both_offerings_and_keeps_maps_after_failure() {
    use ogc_server::{CATALOG, ROOT, Route, Server, fixture_collections, fixture_landing};
    for fail in [false, true] {
        let mut landing: serde_json::Value = serde_json::from_str(fixture_landing()).unwrap();
        landing["links"].as_array_mut().unwrap().push(json!({"rel":"tilesets-map","href":"/map/tiles"}));
        let mut catalog = Route::new(CATALOG, fixture_collections());
        catalog.delay = std::time::Duration::from_millis(100);
        if fail {
            catalog.status = 503;
        }
        let server = Server::new(vec![Route::new(ROOT, &landing.to_string()), catalog]);
        let mut h = harness();
        h.state_mut().run("ui.language", json!({"code":"en"})).unwrap();
        h.state_mut().run("project.new", json!(null)).unwrap();
        h.state_mut().run("ui.addService", json!(null)).unwrap();
        h.state_mut().run("ui.addService", json!({"url":server.root()})).unwrap();
        wait_for_ogc(&mut h, |app| app.ui.service.as_ref().is_some_and(|c| c.pending.is_none()));
        let conn = h.state().ui.service.as_ref().unwrap();
        let count = if fail { 1 } else { 2 };
        assert_eq!(conn.listing.as_ref().unwrap()["count"], count);
        assert_eq!(conn.failure.as_ref().and_then(|f| f.status()), fail.then_some(503));
        h.step();
        h.get_by_label_contains("Example GIS (map tiles)");
        if !fail {
            h.get_by_label_contains("Places");
        }
        // The root map remains addable with its own document even after another fetch failed.
        h.query_all_by_label("Add").next().unwrap().click();
        wait_for_ogc(&mut h, |app| !app.session.map().tiles.is_empty());
        assert!(h.state().session.map().tiles[0].url.contains("/map/tiles/"));
    }
}

/// A service a firewall refuses (#509): the dialog says what happened plainly, with what the server
/// said folded under Details until asked for.
#[test]
fn a_refused_service_is_told_plainly_with_its_details() {
    use ogc_server::{ROOT, Route, Server};
    let page = "<html><head><title>Attention Required! | Cloudflare</title></head><body>Sorry, you have been blocked</body></html>";
    let mut blocked = Route::new(ROOT, page);
    blocked.status = 403;
    blocked.headers = vec![("Server".into(), "cloudflare".into()), ("CF-RAY".into(), "a4c9-BOG".into())];
    let server = Server::new(vec![blocked]);
    let mut h = harness();
    h.state_mut().run("ui.language", json!({"code":"en"})).unwrap();
    h.state_mut().run("ui.addService", json!(null)).unwrap();
    h.state_mut().run("ui.addService", json!({"url": server.root()})).unwrap();
    wait_for_ogc(&mut h, |app| app.ui.service.as_ref().is_some_and(|c| c.failure.is_some()));
    let f = h.state().ui.service.as_ref().and_then(|c| c.failure.clone()).unwrap();
    assert_eq!((f.status(), f.firewall()), (Some(403), Some("Cloudflare")));
    h.step();
    h.get_by_label("The server refused the request.");
    assert!(h.query_by_label("Copy details").is_none(), "folded until asked for");
    h.get_by_label("Details").click();
    h.step();
    h.step();
    h.get_by_label("Copy details");
    h.get_by_label("\"Attention Required! | Cloudflare\"");
    h.get_by_label("cf-ray a4c9-BOG");
}

#[test]
fn ogc_landing_reconnecting_ignores_a_delayed_response() {
    use ogc_server::{ROOT, Route, Server, fixture_landing};
    let mut delayed = Route::new(ROOT, fixture_landing());
    delayed.delay = std::time::Duration::from_millis(400);
    let old = Server::new(vec![delayed]);
    let current = Server::fixture();
    let mut h = harness();
    h.state_mut().run("ui.addService", json!({"url":old.root()})).unwrap();
    wait_for_ogc(&mut h, |_| !old.requests().is_empty());
    h.state_mut().run("ui.addService", json!({"url":current.root()})).unwrap();
    wait_for_ogc(&mut h, |app| app.ui.service.as_ref().is_some_and(|c| c.pending.is_none()));
    let until = std::time::Instant::now() + std::time::Duration::from_millis(500);
    while std::time::Instant::now() < until {
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: legacy settling delay for a stale reconnect response
    }
    let conn = h.state().ui.service.as_ref().unwrap();
    assert_eq!(conn.url, current.root());
    assert_eq!(conn.error, None);
    assert_eq!(conn.listing.as_ref().unwrap()["layers"][0]["title"], "Places");
    assert_eq!(old.requests().len(), 1);
    current.assert_fixture_requests(&[ogc_server::ROOT, ogc_server::CATALOG]);
}

#[test]
fn ogc_group_context_menus_refresh_all_or_one_child() {
    use ogc_server::{CATALOG, ITEMS, LINE_ITEMS, ROOT, Server, fixture_features};
    let server = Server::group_fixture();
    let mut h = harness();
    h.state_mut().run("ui.language", json!({"code":"en"})).unwrap();
    h.state_mut().run("project.new", json!(null)).unwrap();
    h.state_mut().run("ui.importService", json!({"url":server.root()})).unwrap();
    wait_for_ogc(&mut h, |app| app.ui.service_import.is_none());
    assert_eq!(h.state().session.map().layers.len(), 2, "{:?}; requests: {:?}", h.state().dialogs.error, server.requests());
    let group = h.state().session.map().service_groups[0].id;
    let point = h.state().session.map().layer_by_name("Places").unwrap().id;
    for _ in 0..3 {
        h.step();
    }
    h.get_by_label("My OGC Layer");
    h.get_by_label("Places");
    h.get_by_label("Routes");
    server.set(ITEMS, &fixture_features().replace("Test Place", "New Place"));
    let before = server.requests().len();
    h.get_by_label("Places").click_secondary();
    h.step();
    // What it opened shows on the next frame.
    h.step();
    h.get_by_label("Refresh").click();
    wait_for_ogc(&mut h, |app| app.ui.service_import.is_none());
    assert!(serde_json::to_string(&h.state().session.map().layer(point).unwrap().dataset).unwrap().contains("New Place"));
    assert_eq!(server.requests()[before..].iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), [ROOT, CATALOG, ITEMS]);
    for _ in 0..3 {
        h.step();
    }
    let before = server.requests().len();
    h.get_by_label("My OGC Layer").click_secondary();
    h.step();
    // What it opened shows on the next frame.
    h.step();
    h.get_by_label("Refresh").click();
    wait_for_ogc(&mut h, |app| app.ui.service_import.is_none());
    assert_eq!(server.requests()[before..].iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), [ROOT, CATALOG, ITEMS, LINE_ITEMS]);
    assert_eq!(h.state().session.map().service_groups[0].id, group);
    // Collapse hides child rows without removing data or their styles.
    h.state_mut().run("service.group", json!({"group":group,"expanded":false})).unwrap();
    for _ in 0..3 {
        h.step();
    }
    assert!(h.query_by_label("Places").is_none());
    assert!(h.query_by_label("Routes").is_none());
    assert_eq!(h.state().session.map().layers.len(), 2);
}

/// Import All with a group name over 200 characters is refused as it starts: nothing is downloaded.
#[test]
fn ogc_group_import_refuses_a_long_name_before_any_request() {
    let server = ogc_server::Server::group_fixture();
    let mut h = harness();
    let p = json!({"url": server.root(), "name": "x".repeat(201)});
    let e = h.state_mut().run("ui.importService", p).unwrap_err().to_string();
    assert!(e.contains("201 characters"), "{e}");
    assert!(h.state().ui.service_import.is_none(), "no import started");
    for _ in 0..3 {
        h.step();
    }
    assert!(server.requests().is_empty(), "{:?}", server.requests());
}

#[test]
fn ogc_group_background_import_does_not_land_in_a_new_project() {
    use ogc_server::{ITEMS, LINE_ITEMS, ROOT, Route, Server, fixture_features, fixture_group_collections, fixture_lines};
    let mut route = Route::new(ROOT, fixture_group_collections());
    route.delay = std::time::Duration::from_millis(150);
    let server = Server::new(vec![route, Route::new(ITEMS, fixture_features()), Route::new(LINE_ITEMS, fixture_lines())]);
    let mut h = harness();
    h.state_mut().run("ui.importService", json!({"url":server.root()})).unwrap();
    wait_for_ogc(&mut h, |_| !server.requests().is_empty());
    h.state_mut().run("project.new", json!({"name":"Another project"})).unwrap();
    wait_for_ogc(&mut h, |app| app.ui.service_import.is_none());
    let until = std::time::Instant::now() + std::time::Duration::from_millis(250);
    while std::time::Instant::now() < until {
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: legacy settling delay for an abandoned group import
    }
    assert!(h.state().session.map().layers.is_empty());
    assert!(h.state().session.map().service_groups.is_empty());
    assert_eq!(server.requests().len(), 1);
}

/// The right side keeps a tab for each pane opened (#303): opening shows a pane and adds its tab,
/// a ribbon toggle closes only the pane in view (and shows one open but not in view), a tab's ✕
/// closes its pane in view or not, the neighbouring tab takes over, pane sets keep the tabs, and
/// the header's last ✕ closes them all.
#[test]
fn right_panes_open_as_tabs() {
    use rustgis_ui_egui::RightPane::{Bookmarks, Geoprocessing, History};
    let mut h = harness();
    let tabs = |h: &egui_kittest::Harness<'_, RustGisApp>| (h.state().ui.right, h.state().ui.right_open.clone());
    for pane in ["ui.pane.history", "ui.pane.geoprocessing", "ui.pane.bookmarks"] {
        h.state_mut().run(pane, json!({})).unwrap();
        h.step();
    }
    assert_eq!(tabs(&h), (Some(Bookmarks), vec![History, Geoprocessing, Bookmarks]));
    // A toggle on a pane open but not in view shows it; on the one in view closes it alone.
    h.state_mut().run("ui.pane.history", json!({})).unwrap();
    assert_eq!(tabs(&h), (Some(History), vec![History, Geoprocessing, Bookmarks]));
    h.state_mut().run("ui.pane.history", json!({})).unwrap();
    assert_eq!(tabs(&h), (Some(Geoprocessing), vec![Geoprocessing, Bookmarks]), "the next tab takes over");
    // A tab's ✕ on a pane not in view leaves the one in view.
    h.state_mut().run("ui.pane.bookmarks", json!({"close": true})).unwrap();
    assert_eq!(tabs(&h), (Some(Geoprocessing), vec![Geoprocessing]));
    h.step();
    // Pane sets keep the tabs and the one in view.
    h.state_mut().run("ui.pane.history", json!({})).unwrap();
    h.state_mut().run("ui.paneSet", json!({"save": "work"})).unwrap();
    h.state_mut().run("ui.pane.history", json!({"close": true})).unwrap();
    h.state_mut().run("ui.pane.geoprocessing", json!({"close": true})).unwrap();
    assert_eq!(tabs(&h), (None, vec![]), "closing the last tab hides the right side");
    h.state_mut().run("ui.paneSet", json!({"load": "work"})).unwrap();
    assert_eq!(tabs(&h), (Some(History), vec![Geoprocessing, History]));
    // The header draws a tab for each, and the ✕ of one closes it.
    h.step();
    h.get_by_label("Close Tools").click();
    h.step();
    assert_eq!(tabs(&h), (Some(History), vec![History]));
    // The ✕ at the header's end closes them all.
    h.state_mut().run("ui.pane.bookmarks", json!({})).unwrap();
    h.step();
    h.get_by_label("Close all panes").click();
    h.step();
    assert_eq!(tabs(&h), (None, vec![]));
    // `close` means close for every pane command, whatever else it is given; on the left too.
    h.state_mut().run("ui.pane.sql", json!({"sql": "SELECT 1"})).unwrap();
    h.state_mut().run("ui.pane.sql", json!({"sql": "SELECT 2", "close": true})).unwrap();
    assert_eq!(tabs(&h), (None, vec![]));
    h.state_mut().run("ui.pane.assistant", json!({"ask": "hello", "close": true})).unwrap();
    assert_eq!(tabs(&h), (None, vec![]), "closing a pane that isn't open opens nothing");
    for _ in 0..2 {
        h.state_mut().run("ui.pane.contents", json!({"close": true})).unwrap();
        h.state_mut().run("ui.pane.catalog", json!({"close": true})).unwrap();
        h.state_mut().run("ui.pane.sources", json!({"close": true})).unwrap();
        assert_eq!(h.state().ui.left, None, "a left pane's close never opens one");
    }
}

#[test]
fn plugin_panels_run_their_commands_when_a_slider_is_let_go() {
    let _turn = PLUGINS.lock().unwrap_or_else(|e| e.into_inner());
    use rustgis_ui_egui::rustgis_engine::plugins as rp;
    rp::load(rp::Package::from_zip(&rp::testing::panel_package("ui-panel")).unwrap(), "test").unwrap();
    let mut h = harness();
    for _ in 0..4 {
        h.step();
    }
    // Its button on the Plugins tab opens it, and its state command fills it in.
    h.state_mut().ui.tab = "Plugins".into();
    h.step();
    h.step();
    h.get_by_label("Historical Imagery").click();
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(h.state().ui.right, Some(rustgis_ui_egui::RightPane::Plugin));
    let release = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.plugin_panels["ui-panel"].slider("release");
    assert_eq!(release(&h), 12);
    assert!(h.query_by_label("Location metadata").is_some());
    // Dragging the slider shows where it would go and runs nothing until it is let go.
    let rect = h.query_all_by_label("Release timeline").map(|n| n.rect()).max_by(|a, b| a.width().total_cmp(&b.width())).unwrap();
    let (from, to) = (egui::pos2(rect.max.x - 4.0, rect.center().y), egui::pos2(rect.center().x, rect.center().y));
    h.event(egui::Event::PointerMoved(from));
    h.event(egui::Event::PointerButton {
        pos: from,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    h.step();
    for i in 1..=6 {
        h.event(egui::Event::PointerMoved(from + (to - from) * (i as f32 / 6.0)));
        h.step();
    }
    assert_eq!(release(&h), 12, "nothing sent while dragging");
    h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(3);
    let moved = release(&h);
    assert!((1..12).contains(&moved), "sent when let go: {moved}");
    // The step buttons and the checkbox run the widgets' command too.
    h.get_by_label("Step back").click();
    h.run_steps(3);
    assert_eq!(release(&h), moved - 1);
    h.get_by_label("Only versions with local changes").click();
    h.run_steps(3);
    assert!(h.state().session.plugin_panels["ui-panel"].checked("local"));
    // A range runs nothing while a handle is dragged, and takes the values it shows when let go.
    let span = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.plugin_panels["ui-panel"].range("span");
    assert_eq!(span(&h), (2, 8));
    let rect = h.query_all_by_label("Year span").map(|n| n.rect()).max_by(|a, b| a.width().total_cmp(&b.width())).unwrap();
    let (from, to) = (egui::pos2(rect.max.x - 2.0, rect.center().y), egui::pos2(rect.center().x, rect.center().y));
    h.event(egui::Event::PointerMoved(from));
    h.event(egui::Event::PointerButton {
        pos: from,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    h.step();
    for i in 1..=6 {
        h.event(egui::Event::PointerMoved(from + (to - from) * (i as f32 / 6.0)));
        h.step();
    }
    assert_eq!(span(&h), (2, 8), "nothing sent while dragging");
    h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(3);
    let (lo, hi) = span(&h);
    assert!(lo == 2 && (3..8).contains(&hi), "the high handle, sent when let go: {lo}–{hi}");
    // Its button closes it again; a disabled plugin's panel closes.
    h.state_mut().run("ui.pane.plugin", json!({"id": "ui-panel"})).unwrap();
    h.step();
    assert_eq!(h.state().ui.right, None);
    h.state_mut().run("ui.pane.plugin", json!({"id": "ui-panel"})).unwrap();
    h.step();
    rp::set_enabled("ui-panel", false).unwrap();
    h.run_steps(3);
    assert_eq!(h.state().ui.right, None);
    assert!(h.state_mut().run("ui.pane.plugin", json!({"id": "ui-panel"})).is_err());
    assert!(h.state_mut().run("ui.pane.plugin", json!({"id": 7})).is_err());
    rp::unload("ui-panel");
}

/// The session log's last run of plugin command `id`: its parameters, if it ran and succeeded
/// (the pick test plugin has `edit`, so its commands are logged).
fn last_run(h: &egui_kittest::Harness<'_, RustGisApp>, id: &str) -> Option<serde_json::Value> {
    h.state().session.log.entries().filter(|e| e.command == id).last().filter(|e| e.ok).map(|e| e.params.clone())
}

/// The parameters of the run of plugin command `id` after the log's first `seen` entries: frames
/// until it is there (a plugin command asked for in the interface starts a frame or two later).
fn run_after(h: &mut egui_kittest::Harness<'_, RustGisApp>, id: &str, seen: usize) -> serde_json::Value {
    for _ in 0..40 {
        if let Some(e) = h.state().session.log.entries().skip(seen).find(|e| e.command == id) {
            assert!(e.ok, "{id} failed: {:?}", e.error);
            return e.params.clone();
        }
        h.step();
    }
    let log: Vec<String> = h.state().session.log.entries().map(|e| format!("{} {:?}", e.command, e.error)).collect();
    panic!("{id} didn't run: {log:?}");
}

/// Runs test `name` again in a process of its own, as the app's own tests that own process-wide
/// accounts do: a plugin command asked for in the interface starts a frame later and checks first
/// that the storage accounts haven't changed, and another test here connects and disconnects one.
/// True in the parent, which then has nothing more to do.
fn in_own_process(name: &str) -> bool {
    if std::env::var("RUSTGIS_SMOKE_ALONE").as_deref() == Ok(name) {
        return false;
    }
    let output = std::env::current_exe()
        .and_then(|exe| std::process::Command::new(exe).args(["--exact", name]).env("RUSTGIS_SMOKE_ALONE", name).output())
        .expect("start the test in a process of its own");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("test result: ok. 1 passed"),
        "{name} failed in a process of its own:\n{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

/// Unloads a test plugin when dropped, so a failed test doesn't leave it for the next one.
struct Unload(&'static str);

impl Drop for Unload {
    fn drop(&mut self) {
        rustgis_ui_egui::rustgis_engine::plugins::unload(self.0);
    }
}

/// Whether a pick waits for the map: the status bar says so.
fn waits_for_the_map(h: &egui_kittest::Harness<'_, RustGisApp>) -> bool {
    h.query_all_by_label_contains("the map · Esc cancels").next().is_some()
}

/// A plugin's pick waits for the map: a click there runs its command with the place, a box dragged
/// for a box; Esc, or another tool, stops it waiting with nothing run.
#[test]
fn plugin_picks_take_a_place_on_the_map() {
    if in_own_process("plugin_picks_take_a_place_on_the_map") {
        return;
    }
    let _turn = PLUGINS.lock().unwrap_or_else(|e| e.into_inner());
    use rustgis_ui_egui::rustgis_engine::plugins as rp;
    rp::load(rp::Package::from_zip(&rp::testing::pick_package("ui-pick")).unwrap(), "test").unwrap();
    let _unload = Unload("ui-pick");
    let mut h = harness();
    // The status bar in decimal degrees, as the pane shows the place.
    h.state_mut().run("ui.coordinateFormat", json!({"format": "decimal"})).unwrap();
    h.state_mut().run("ui.pane.plugin", json!({"id": "ui-pick"})).unwrap();
    h.run_steps(3);
    let place = |h: &egui_kittest::Harness<'_, RustGisApp>, id: &str| h.state().session.plugin_panels["ui-pick"].values[id].clone();
    // A point, labelled by its command: a click on the map runs it with the place.
    h.get_by_label("⌖ Grow a Sample").click();
    h.run_steps(2);
    assert!(waits_for_the_map(&h));
    assert!(last_run(&h, "plugin:ui-pick/q-grow").is_none());
    let seen = h.state().session.log.len();
    click_map(&mut h);
    let ran = run_after(&mut h, "plugin:ui-pick/q-grow", seen);
    assert!(!waits_for_the_map(&h), "one click");
    let given = &ran["panel"]["seed"];
    let (lon, lat) = (given["lon"].as_f64().unwrap(), given["lat"].as_f64().unwrap());
    assert!((-180.0..=180.0).contains(&lon) && (-90.0..=90.0).contains(&lat), "{ran}");
    let seed = place(&h, "seed");
    assert_eq!((seed["lon"].as_f64(), seed["lat"].as_f64()), (Some(lon), Some(lat)), "{seed}");
    assert!(seed["x"].is_f64() && seed["y"].is_f64() && seed["crs"] == "EPSG:3857", "in the map's coordinates too: {seed}");
    // The pane shows where (and so does the status bar's readout, the pointer being there).
    let shown = rustgis_ui_egui::rustgis_engine::geom::format_lonlat(rustgis_ui_egui::rustgis_engine::geom::Coord::new(lon, lat));
    assert!(h.query_all_by_label(&shown).count() >= 2, "the pane shows where: {shown}");
    // Esc stops it waiting: the next click runs nothing, and identifies as ever.
    h.get_by_label("⌖ Grow a Sample").click();
    h.run_steps(2);
    assert!(waits_for_the_map(&h));
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(!waits_for_the_map(&h), "Esc");
    let runs = |h: &egui_kittest::Harness<'_, RustGisApp>| {
        h.state().session.log.entries().filter(|e| e.command.starts_with("plugin:ui-pick/")).count()
    };
    let before = runs(&h);
    click_map(&mut h);
    h.run_steps(3);
    assert_eq!(runs(&h), before, "nothing ran");
    assert_eq!(place(&h, "seed"), seed, "the place stays");
    // Clicked again while it waits, the pick stops; another tool stops it too.
    h.get_by_label("⌖ Grow a Sample").click();
    h.run_steps(2);
    h.get_by_label("⌖ Grow a Sample").click();
    h.run_steps(2);
    assert!(!waits_for_the_map(&h), "clicked again");
    h.get_by_label("⌖ Grow a Sample").click();
    h.run_steps(2);
    h.state_mut().run("tool.set", json!({"tool": "measure"})).unwrap();
    h.run_steps(2);
    assert!(!waits_for_the_map(&h), "another tool");
    // Started under another tool, a pick brings back Explore, so the map's drags pan.
    h.get_by_label("⌖ Classify Inside a Box").click();
    h.run_steps(2);
    assert_eq!(h.state().session.tool, rustgis_ui_egui::rustgis_engine::Tool::Explore);
    assert!(h.query_all_by_label_contains("drag a box on the map").next().is_some());
    // A box: a click doesn't do, a drag does.
    click_map(&mut h);
    assert!(waits_for_the_map(&h), "a click is no box");
    let (from, to) = (egui::pos2(640.0, 440.0), egui::pos2(780.0, 560.0));
    h.event(egui::Event::PointerMoved(from));
    h.event(egui::Event::PointerButton {
        pos: from,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    h.step();
    for i in 1..=6 {
        h.event(egui::Event::PointerMoved(from + (to - from) * (i as f32 / 6.0)));
        h.step();
    }
    let camera = h.state().session.map().camera.center;
    let seen = h.state().session.log.len();
    h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    let ran = run_after(&mut h, "plugin:ui-pick/q", seen);
    h.run_steps(2);
    assert_eq!(h.state().session.map().camera.center, camera, "the drag didn't pan");
    assert!(!waits_for_the_map(&h));
    let b = ran["panel"]["area"]["bbox"].as_array().cloned().unwrap_or_default();
    assert!(b.len() == 4 && b[0].as_f64() < b[2].as_f64() && b[1].as_f64() < b[3].as_f64(), "{ran}");
    let area = place(&h, "area");
    let corner = |x: usize, y: usize| {
        rustgis_ui_egui::rustgis_engine::geom::format_lonlat(rustgis_ui_egui::rustgis_engine::geom::Coord::new(
            b[x].as_f64().unwrap_or_default(),
            b[y].as_f64().unwrap_or_default(),
        ))
    };
    let shown = format!("{} to {}", corner(0, 1), corner(2, 3));
    assert!(h.query_by_label(&shown).is_some(), "the pane shows the box: {shown}");
    assert!(area["extent"].as_array().is_some_and(|e| e.len() == 4) && area["crs"] == "EPSG:3857", "{area}");
    // A pick with no command keeps the place for the plugin's next request.
    h.get_by_label("⌖ Mark a Spot").click();
    h.run_steps(2);
    let before = runs(&h);
    click_map(&mut h);
    h.run_steps(3);
    assert_eq!(runs(&h), before, "it runs nothing");
    assert!(place(&h, "spot")["lon"].is_f64() && place(&h, "spot")["x"].is_f64());
    // The panel closing stops a pick waiting.
    h.get_by_label("⌖ Grow a Sample").click();
    h.run_steps(2);
    h.state_mut().run("ui.pane.plugin", json!({"id": "ui-pick"})).unwrap();
    h.run_steps(2);
    assert!(!waits_for_the_map(&h), "the panel closed");
}

/// A run in the History pane opens again in its tool with the values it ran with (#539), from
/// its ⋯ menu; the pane says when it ran.
#[test]
fn a_run_opens_again_in_its_tool_from_the_history() {
    use rustgis_ui_egui::RightPane;
    let mut h = harness();
    h.state_mut().run("gp.run", json!({"tool": "buffer", "params": {"input": "Cities", "distance": 100}})).unwrap();
    h.state_mut().run("ui.pane.history", json!({})).unwrap();
    h.step();
    h.step();
    assert!(h.query_all_by_label_contains(" UTC").next().is_some(), "when it ran");
    h.get_by_role_and_label(egui::accesskit::Role::Button, "⋯").click_accesskit();
    h.step();
    // What it opened shows on the next frame.
    h.step();
    h.get_by_label("Open in Tool").click_accesskit();
    h.step();
    let app = h.state();
    assert_eq!((app.ui.right, app.gp.tool), (Some(RightPane::Geoprocessing), Some("buffer")));
    assert_eq!(app.gp.values.get("distance").map(String::as_str), Some("100"));
    assert_eq!(app.gp.values.get("input").map(String::as_str), Some("Cities"));
}

/// The selected text, grabbed by its text, is dragged to another place (#516), as one undo step;
/// the map stays where it was.
#[test]
fn a_selected_text_is_dragged_on_the_map() {
    let mut h = harness();
    // The pane open first: opening narrows the map, which would move the text on the screen.
    h.state_mut().run("ui.pane.format", json!({})).unwrap();
    h.step();
    h.state_mut().run("tool.set", json!({"tool": "graphicText"})).unwrap();
    h.step();
    click_map(&mut h);
    assert_eq!(selected_text(&h).as_deref(), Some("Text"));
    // The pane took the focus to type over the text: Enter ends it.
    h.key_press(egui::Key::Enter);
    h.step();
    let anchor = |h: &egui_kittest::Harness<'_, RustGisApp>| {
        let l = h.state().session.map().layers.iter().find(|l| l.selection.len() == 1).unwrap();
        l.dataset.features[l.selection[0]].geometry.as_ref().unwrap().label_point().unwrap()
    };
    let (before, camera) = (anchor(&h), h.state().session.map().camera.center);
    let (from, to) = (egui::pos2(700.0, 500.0), egui::pos2(780.0, 500.0));
    h.input_mut().events.push(egui::Event::PointerMoved(from));
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: from,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Default::default(),
    });
    h.step();
    for x in [720.0, 750.0, 780.0] {
        h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(x, 500.0)));
        h.step();
    }
    let undo = h.state().session.undo_label().map(str::to_owned);
    h.state_mut().run("ui.commandSearch", serde_json::Value::Null).unwrap();
    h.run_steps(4);
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    assert!(h.state().ui.command_search.is_none());
    assert_eq!(anchor(&h), before);
    assert_eq!(h.state().session.undo_label(), undo.as_deref());
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: to,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Default::default(),
    });
    h.step();
    h.step();
    let after = anchor(&h);
    assert!(after.x > before.x + 1e-6 && (after.y - before.y).abs() < 1e-6, "{before:?} → {after:?}");
    assert_eq!(h.state().session.map().camera.center, camera, "the map didn't pan");
    assert_eq!(h.state().session.undo_label(), Some("Edit Graphic"));
}

/// A rectangle graphic around the middle of the map, selected when `select` (else with nothing
/// selected in its layer): its layer and row, and the screen point of its centre.
fn selected_rectangle(h: &mut egui_kittest::Harness<'_, RustGisApp>, select: bool) -> ((u32, usize), egui::Pos2) {
    h.step();
    let map = h.state().session.map();
    let c = map.to_lonlat(map.camera.center).unwrap();
    let r = h
        .state_mut()
        .run("graphics.add", json!({"shape": "rectangle", "points": [[c.x - 10.0, c.y - 6.0], [c.x + 10.0, c.y + 6.0]]}))
        .unwrap();
    let at = (r["layer"].as_u64().unwrap() as u32, r["row"].as_u64().unwrap() as usize);
    if select {
        h.state_mut().session.map_mut().layer_mut(at.0).unwrap().selection = vec![at.1];
    } else {
        h.state_mut().session.map_mut().layer_mut(at.0).unwrap().selection.clear();
    }
    h.run_steps(2);
    let on_screen = h.state().lonlat_to_screen(c.x, c.y).unwrap();
    (at, on_screen)
}

/// The west edge of the rectangle graphic, in the layer's own coordinates.
fn rectangle_west(h: &egui_kittest::Harness<'_, RustGisApp>, (layer, row): (u32, usize)) -> f64 {
    use rustgis_ui_egui::rustgis_engine::data::Geometry;
    match h.state().session.map().layer(layer).unwrap().dataset.features.geometry(row).as_deref() {
        Some(Geometry::Polygon(p)) => p.iter().flatten().flatten().map(|c| c.x).fold(f64::MAX, f64::min),
        other => panic!("{other:?}"),
    }
}

/// A drag of the primary button from one screen point to another, in steps.
fn drag_map(h: &mut egui_kittest::Harness<'_, RustGisApp>, from: egui::Pos2, to: egui::Pos2) {
    drag_map_with(h, from, to, egui::Modifiers::NONE);
}

/// The same, with modifier keys held.
fn drag_map_with(h: &mut egui_kittest::Harness<'_, RustGisApp>, from: egui::Pos2, to: egui::Pos2, modifiers: egui::Modifiers) {
    h.input_mut().events.push(egui::Event::ModifiersChanged(modifiers));
    h.input_mut().events.push(egui::Event::PointerMoved(from));
    h.input_mut().events.push(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers });
    h.step();
    for i in 1..=3 {
        h.input_mut().events.push(egui::Event::PointerMoved(from + (to - from) * (i as f32 / 3.0)));
        h.step();
    }
    h.input_mut().events.push(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers });
    h.step();
    h.step();
    h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.step();
}

/// The selected shape, grabbed on it, is dragged to another place, as one undo step; the map stays
/// where it was.
#[test]
fn a_selected_shape_is_dragged_on_the_map() {
    let mut h = harness();
    let (shape, centre) = selected_rectangle(&mut h, true);
    let (before, camera) = (rectangle_west(&h, shape), h.state().session.map().camera.center);
    drag_map(&mut h, centre, centre + egui::vec2(80.0, 0.0));
    let after = rectangle_west(&h, shape);
    assert!(after > before + 1e-6, "{before} → {after}");
    assert_eq!(h.state().session.map().camera.center, camera, "the map didn't pan");
    assert_eq!(h.state().session.undo_label(), Some("Edit Graphic"));
}

/// A drag that starts off the selected shape pans the map as usual, and leaves the shape.
#[test]
fn a_drag_off_the_selected_shape_pans_the_map() {
    let mut h = harness();
    let (shape, centre) = selected_rectangle(&mut h, true);
    let (before, camera) = (rectangle_west(&h, shape), h.state().session.map().camera.center);
    drag_map(&mut h, centre + egui::vec2(0.0, 300.0), centre + egui::vec2(80.0, 300.0));
    assert_eq!(rectangle_west(&h, shape), before);
    assert_ne!(h.state().session.map().camera.center, camera, "the map panned");
}

/// A shape that isn't selected is not grabbed: the drag pans the map.
#[test]
fn a_shape_that_is_not_selected_is_not_dragged() {
    let mut h = harness();
    let (shape, centre) = selected_rectangle(&mut h, false);
    let (before, camera) = (rectangle_west(&h, shape), h.state().session.map().camera.center);
    drag_map(&mut h, centre, centre + egui::vec2(80.0, 0.0));
    assert_eq!(rectangle_west(&h, shape), before);
    assert_ne!(h.state().session.map().camera.center, camera, "the map panned");
}

/// A selected shape the map doesn't draw (its layer hidden, or drawn at no opacity) is not grabbed:
/// the drag pans the map, as for a text.
#[test]
fn a_selected_shape_the_map_does_not_draw_is_not_dragged() {
    use rustgis_ui_egui::rustgis_engine::map::Layer;
    let hides: [fn(&mut Layer); 2] = [|l| l.visible = false, |l| l.transparency = 100.0];
    for hide in hides {
        let mut h = harness();
        let (shape, centre) = selected_rectangle(&mut h, true);
        hide(h.state_mut().session.map_mut().layer_mut(shape.0).unwrap());
        h.run_steps(2);
        let (before, camera) = (rectangle_west(&h, shape), h.state().session.map().camera.center);
        drag_map(&mut h, centre, centre + egui::vec2(80.0, 0.0));
        assert_eq!(rectangle_west(&h, shape), before);
        assert_ne!(h.state().session.map().camera.center, camera, "the map panned");
    }
}

/// A selected shape beyond the view clipping distance isn't drawn, so isn't grabbed: the drag pans.
/// (Without the distance the same drag moves it.)
#[test]
fn a_selected_shape_beyond_the_view_distance_is_not_dragged() {
    for (clip, moved) in [(None, true), (Some(1000.0), false)] {
        let mut h = harness();
        let (shape, _) = selected_rectangle(&mut h, true);
        let c = h.state().session.map().to_lonlat(h.state().session.map().camera.center).unwrap();
        // The view centre goes about 18° east: the rectangle's edge is then far past 1 km from it.
        h.state_mut().session.map_mut().camera.center.x += 2_000_000.0;
        h.state_mut().session.map_mut().view.clip_distance = clip;
        h.run_steps(2);
        let at = h.state().lonlat_to_screen(c.x, c.y).unwrap();
        let before = rectangle_west(&h, shape);
        drag_map(&mut h, at, at + egui::vec2(80.0, 0.0));
        assert_eq!(rectangle_west(&h, shape) != before, moved, "clip {clip:?}");
    }
}

/// What may grab the selected shape, in one table: the Select tool does; Shift or Ctrl (a box, a turn)
/// and a touch do not; the outline is grabbed from 4 px outside it and not from 14 px.
#[test]
fn what_grabs_the_selected_shape() {
    use egui::Modifiers;
    let ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
    // (tool, modifiers, touch, how far outside the west edge the press is, moves)
    let cases = [
        ("explore", Modifiers::NONE, false, 0.0, true),
        ("select", Modifiers::NONE, false, 0.0, true),
        ("explore", Modifiers::SHIFT, false, 0.0, false),
        ("explore", ctrl, false, 0.0, false),
        ("explore", Modifiers::NONE, true, 0.0, false),
        ("explore", Modifiers::NONE, false, 4.0, true),
        ("explore", Modifiers::NONE, false, 14.0, false),
    ];
    for (tool, modifiers, touch, outside, moves) in cases {
        let mut h = harness();
        let (shape, _) = selected_rectangle(&mut h, true);
        h.state_mut().run("tool.set", json!({"tool": tool})).unwrap();
        let map = h.state().session.map();
        let c = map.to_lonlat(map.camera.center).unwrap();
        let edge = h.state().lonlat_to_screen(c.x - 10.0, c.y).unwrap();
        let at = edge - egui::vec2(outside, 0.0);
        h.run_steps(2);
        let (before, camera) = (rectangle_west(&h, shape), h.state().session.map().camera.center);
        if touch {
            h.input_mut().events.push(egui::Event::Touch {
                device_id: egui::TouchDeviceId(0),
                id: egui::TouchId(0),
                phase: egui::TouchPhase::Start,
                pos: at,
                force: None,
            });
        }
        drag_map_with(&mut h, at, at + egui::vec2(80.0, 0.0), modifiers);
        let case = format!("{tool} {modifiers:?} touch {touch} outside {outside}");
        assert_eq!(rectangle_west(&h, shape) != before, moves, "{case}");
        // What isn't grabbed pans the map, as a plain drag does (a Shift box and a Ctrl turn don't).
        if !moves && modifiers == Modifiers::NONE {
            assert_ne!(h.state().session.map().camera.center, camera, "{case}: the map panned");
        }
    }
}

/// A shape held in another coordinate system is grabbed where the map draws it, and moves.
#[test]
fn a_shape_held_in_another_system_is_dragged_where_it_is_drawn() {
    use rustgis_ui_egui::rustgis_engine::data::raster::Crs;
    let mut h = harness();
    let (shape, centre) = selected_rectangle(&mut h, true);
    h.state_mut().session.map_mut().layer_mut(shape.0).unwrap().dataset.hold_in(Crs::WebMercator).unwrap();
    h.run_steps(2);
    let (before, camera) = (rectangle_west(&h, shape), h.state().session.map().camera.center);
    drag_map(&mut h, centre, centre + egui::vec2(80.0, 0.0));
    assert!(rectangle_west(&h, shape) > before + 1.0, "the shape moved, in metres");
    assert_eq!(h.state().session.map().camera.center, camera, "the map didn't pan");
}

/// Wheel zoom during a text drag can put the original anchor behind the globe.
#[test]
fn a_dragged_text_hidden_by_zoom_says_so_on_release() {
    let mut h = harness();
    let app = h.state_mut();
    app.run("map.projection", json!({"type": "globe"})).unwrap();
    app.run("map.zoomToExtent", json!({"extent": [-160, -75, 160, 75]})).unwrap();
    let text = app.run("graphics.add", json!({"shape": "text", "points": [[-45, 0]], "text": "Equator"})).unwrap();
    app.run("select.rows", json!({"layer": text["layer"], "rows": [text["row"]]})).unwrap();
    h.run_steps(6);
    let from = h.state().lonlat_to_screen(-45.0, 0.0).unwrap();
    let to = h.state().lonlat_to_screen(45.0, 0.0).unwrap();
    let layer = text["layer"].as_u64().unwrap() as u32;
    let row = text["row"].as_u64().unwrap() as usize;
    let anchor = |app: &RustGisApp| app.session.map().layer(layer).unwrap().dataset.features.geometry(row).unwrap().label_point().unwrap();
    let before = anchor(h.state());
    let undo = h.state().session.undo_label().map(str::to_owned);
    let mark = h.state().session.notice_mark();
    h.event(egui::Event::PointerMoved(from));
    let button =
        |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    h.event(button(from, true));
    h.step();
    h.event(egui::Event::PointerMoved(to));
    h.run_steps(2);
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Grabbing);
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, 1700.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Wheel,
    });
    h.run_steps(20);
    assert!(h.state().lonlat_to_screen(-45.0, 0.0).is_none());
    assert!(h.state().session.notices_since(mark).is_empty());
    h.event(button(to, false));
    h.run_steps(2);
    assert_eq!(anchor(h.state()), before);
    assert_eq!(h.state().session.undo_label(), undo.as_deref());
    let said: Vec<_> = h.state().session.notices_since(mark).iter().filter(|n| n.error).map(|n| n.text.clone()).collect();
    assert_eq!(said, ["The place grabbed went off the map; the graphic stays where it was."]);
}

/// A drop where the map shows no place (off the globe) is said, and the shape stays.
#[test]
fn a_shape_dropped_off_the_globe_says_so_and_stays() {
    let mut h = harness();
    let (shape, _) = selected_rectangle(&mut h, true);
    h.state_mut().run("map.projection", json!({"type": "globe"})).unwrap();
    h.run_steps(2);
    let map = h.state().session.map();
    let c = map.to_lonlat(map.camera.center).unwrap();
    let centre = h.state().lonlat_to_screen(c.x, c.y).unwrap();
    let (before, mark) = (rectangle_west(&h, shape), h.state().session.notice_mark());
    drag_map(&mut h, centre, centre + egui::vec2(600.0, -330.0));
    assert_eq!(rectangle_west(&h, shape), before);
    let said: Vec<_> = h.state().session.notices_since(mark).iter().filter(|n| n.error).map(|n| n.text.clone()).collect();
    assert_eq!(said, ["No place there to move the graphic to; it stays where it was."], "said once, by its own branch");
}

/// What the drag holds is checked on release: with the selection changed meanwhile, nothing moves.
#[test]
fn a_shape_drag_whose_selection_changed_moves_nothing() {
    let mut h = harness();
    let (shape, centre) = selected_rectangle(&mut h, true);
    let (before, camera) = (rectangle_west(&h, shape), h.state().session.map().camera.center);
    let button =
        |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    h.input_mut().events.push(egui::Event::PointerMoved(centre));
    h.input_mut().events.push(button(centre, true));
    h.step();
    h.input_mut().events.push(egui::Event::PointerMoved(centre + egui::vec2(80.0, 0.0)));
    h.step();
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Grabbing, "the shape is held");
    h.state_mut().session.map_mut().layer_mut(shape.0).unwrap().selection.clear();
    h.step();
    h.input_mut().events.push(button(centre + egui::vec2(80.0, 0.0), false));
    h.step();
    h.step();
    assert_eq!(rectangle_west(&h, shape), before);
    assert_eq!(h.state().session.map().camera.center, camera, "the grab happened (a drag that missed would have panned)");
}

/// With another project shown meanwhile (the same layer id and selection in it), nothing moves.
#[test]
fn a_shape_drag_whose_project_changed_moves_nothing() {
    let mut h = harness();
    let (shape, centre) = selected_rectangle(&mut h, true);
    let (before, camera) = (rectangle_west(&h, shape), h.state().session.map().camera.center);
    let button =
        |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    h.input_mut().events.push(egui::Event::PointerMoved(centre));
    h.input_mut().events.push(button(centre, true));
    h.step();
    h.input_mut().events.push(egui::Event::PointerMoved(centre + egui::vec2(80.0, 0.0)));
    h.step();
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Grabbing, "the shape is held");
    h.state_mut().session.opened += 1;
    h.step();
    h.input_mut().events.push(button(centre + egui::vec2(80.0, 0.0), false));
    h.step();
    h.step();
    assert_eq!(rectangle_west(&h, shape), before);
    assert_eq!(h.state().session.map().camera.center, camera, "the grab happened (a drag that missed would have panned)");
}

/// The view moving under a drag (the arrow keys) takes the grab with it: the place pressed is the
/// one that ends under the pointer.
#[test]
fn a_shape_drag_follows_the_place_grabbed_when_the_view_moves() {
    let mut h = harness();
    let (shape, centre) = selected_rectangle(&mut h, true);
    let (before, c) = (rectangle_west(&h, shape), {
        let map = h.state().session.map();
        map.to_lonlat(map.camera.center).unwrap()
    });
    let button =
        |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    let end = centre + egui::vec2(80.0, 0.0);
    h.input_mut().events.push(egui::Event::PointerMoved(centre));
    h.input_mut().events.push(button(centre, true));
    h.step();
    h.input_mut().events.push(egui::Event::PointerMoved(end));
    h.step();
    h.state_mut().session.map_mut().camera.center.x += 3.0e5;
    h.run_steps(2);
    h.input_mut().events.push(button(end, false));
    h.step();
    h.step();
    let moved = rectangle_west(&h, shape) - before;
    assert!(moved != 0.0, "the shape moved");
    let landed = h.state().lonlat_to_screen(c.x + moved, c.y).unwrap();
    assert!((landed.x - end.x).abs() < 2.0, "the place grabbed ends under the pointer: {landed:?} not {end:?}");
}

/// A tool chosen and left again during a drag does not bring the old drag back.
#[test]
fn a_shape_drag_does_not_outlive_a_tool_change() {
    let mut h = harness();
    let (shape, centre) = selected_rectangle(&mut h, true);
    let (before, camera) = (rectangle_west(&h, shape), h.state().session.map().camera.center);
    let button =
        |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    h.input_mut().events.push(egui::Event::PointerMoved(centre));
    h.input_mut().events.push(button(centre, true));
    h.step();
    h.input_mut().events.push(egui::Event::PointerMoved(centre + egui::vec2(80.0, 0.0)));
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Grabbing, "the shape is held");
    h.state_mut().run("tool.set", json!({"tool": "measure"})).unwrap();
    h.state_mut().run("tool.set", json!({"tool": "explore"})).unwrap();
    h.input_mut().events.push(button(centre + egui::vec2(80.0, 0.0), false));
    h.step();
    h.step();
    assert_eq!(rectangle_west(&h, shape), before);
    assert_eq!(h.state().session.map().camera.center, camera, "the press grabbed the shape (a drag that missed would have panned)");
}

/// Undoing while a shape is held lets it go: the geometry history put back is not what was grabbed.
#[test]
fn a_shape_drag_does_not_outlive_an_undo() {
    let mut h = harness();
    let (shape, centre) = selected_rectangle(&mut h, true);
    let before = rectangle_west(&h, shape);
    drag_map(&mut h, centre, centre + egui::vec2(60.0, 0.0));
    let (moved, camera) = (rectangle_west(&h, shape), h.state().session.map().camera.center);
    assert!(moved != before, "the first move happened");
    let lat = {
        let map = h.state().session.map();
        map.to_lonlat(map.camera.center).unwrap().y
    };
    let at = h.state().lonlat_to_screen(moved + 10.0, lat).unwrap();
    let button =
        |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    h.input_mut().events.push(button(at, true));
    h.step();
    h.input_mut().events.push(egui::Event::PointerMoved(at + egui::vec2(50.0, 0.0)));
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Grabbing, "the shape is held");
    assert_eq!(h.state().session.map().camera.center, camera, "the second press grabbed the shape");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.input_mut().events.push(button(at + egui::vec2(50.0, 0.0), false));
    h.step();
    h.step();
    assert_eq!(rectangle_west(&h, shape), before, "the undone move stays undone");
}

/// A view that turns the grabbed place away (the globe's far side) ends the drag, and says so.
#[test]
fn a_shape_drag_whose_place_is_turned_away_says_so_and_moves_nothing() {
    let mut h = harness();
    let (shape, _) = selected_rectangle(&mut h, true);
    h.state_mut().run("map.projection", json!({"type": "globe"})).unwrap();
    h.run_steps(2);
    let map = h.state().session.map();
    let c = map.to_lonlat(map.camera.center).unwrap();
    let centre = h.state().lonlat_to_screen(c.x, c.y).unwrap();
    let (before, mark) = (rectangle_west(&h, shape), h.state().session.notice_mark());
    let button =
        |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    h.input_mut().events.push(egui::Event::PointerMoved(centre));
    h.input_mut().events.push(button(centre, true));
    h.step();
    h.input_mut().events.push(egui::Event::PointerMoved(centre + egui::vec2(40.0, 0.0)));
    h.step();
    // The far side of the globe faces us.
    h.state_mut().session.map_mut().camera.center.x += 18_000_000.0;
    h.run_steps(2);
    h.input_mut().events.push(button(centre + egui::vec2(40.0, 0.0), false));
    h.step();
    h.step();
    assert_eq!(rectangle_west(&h, shape), before);
    let said: Vec<_> = h.state().session.notices_since(mark).iter().filter(|n| n.error).map(|n| n.text.clone()).collect();
    assert_eq!(said, ["The place grabbed went off the map; the graphic stays where it was."], "said once, by its own branch");
}

/// Presses on the selected shape and moves 60 px, the button held; the shape's preview is up (the
/// grabbing cursor), which only a shape drag sets. Returns the point the pointer is at.
fn hold_shape(h: &mut egui_kittest::Harness<'_, RustGisApp>, centre: egui::Pos2) -> egui::Pos2 {
    let at = centre + egui::vec2(60.0, 0.0);
    h.input_mut().events.push(egui::Event::PointerMoved(centre));
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: centre,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Default::default(),
    });
    h.step();
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    h.step();
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Grabbing, "the shape is held");
    at
}

/// The primary button let go at `at`.
fn release_primary(h: &mut egui_kittest::Harness<'_, RustGisApp>, at: egui::Pos2) {
    h.input_mut().events.push(egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Default::default(),
    });
    h.step();
    h.step();
}

/// What the grab needs is checked while the shape is held, not only when it is grabbed: a layer
/// hidden, made transparent or made unselectable meanwhile leaves the shape where it was.
#[test]
fn a_shape_held_while_the_map_stops_drawing_or_letting_it_be_picked_stays() {
    use rustgis_ui_egui::rustgis_engine::map::Layer;
    let changes: [fn(&mut Layer); 3] = [|l| l.visible = false, |l| l.transparency = 100.0, |l| l.selectable = false];
    for change in changes {
        let mut h = harness();
        let (shape, centre) = selected_rectangle(&mut h, true);
        let before = rectangle_west(&h, shape);
        let at = hold_shape(&mut h, centre);
        change(h.state_mut().session.map_mut().layer_mut(shape.0).unwrap());
        h.run_steps(2);
        release_primary(&mut h, at);
        assert_eq!(rectangle_west(&h, shape), before);
    }
}

/// A drag also ends, for egui, when another button is let go first: nothing is moved by that.
#[test]
fn letting_go_of_another_button_first_does_not_move_the_held_shape() {
    let mut h = harness();
    let (shape, centre) = selected_rectangle(&mut h, true);
    let before = rectangle_west(&h, shape);
    let at = hold_shape(&mut h, centre);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Default::default(),
        });
        h.step();
    }
    h.step();
    assert_eq!(rectangle_west(&h, shape), before, "nothing moved while the primary button is still down");
    release_primary(&mut h, at);
    assert_eq!(rectangle_west(&h, shape), before);
}

/// The window losing focus with the button held ends the drag, moving nothing: the release may
/// never be seen.
#[test]
fn a_shape_held_while_the_window_loses_focus_stays() {
    let mut h = harness();
    let (shape, centre) = selected_rectangle(&mut h, true);
    let before = rectangle_west(&h, shape);
    let at = hold_shape(&mut h, centre);
    h.input_mut().focused = false;
    h.step();
    h.input_mut().focused = true;
    h.step();
    release_primary(&mut h, at);
    assert_eq!(rectangle_west(&h, shape), before);
}

/// The middle button pans the map even from a selected shape: the guide's way round a shape that fills the view.
#[test]
fn a_middle_button_drag_on_the_selected_shape_pans_the_map() {
    let mut h = harness();
    let (shape, centre) = selected_rectangle(&mut h, true);
    let (before, camera) = (rectangle_west(&h, shape), h.state().session.map().camera.center);
    let button =
        |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Middle, pressed, modifiers: Default::default() };
    h.input_mut().events.push(egui::Event::PointerMoved(centre));
    h.input_mut().events.push(button(centre, true));
    h.step();
    for i in 1..=3 {
        h.input_mut().events.push(egui::Event::PointerMoved(centre + egui::vec2(25.0 * i as f32, 0.0)));
        h.step();
    }
    h.input_mut().events.push(button(centre + egui::vec2(75.0, 0.0), false));
    h.step();
    h.step();
    assert_eq!(rectangle_west(&h, shape), before);
    assert_ne!(h.state().session.map().camera.center, camera, "the map panned");
}

/// On a projection that draws the world once, a shape across its edge is not drawn as one ring, so it
/// isn't grabbed as one: a drag far from both of its drawn pieces pans the map.
#[test]
fn a_shape_across_the_edge_of_a_world_drawn_once_is_not_grabbed_far_from_where_it_is_drawn() {
    let mut h = harness();
    h.step();
    h.state_mut().run("map.projection", json!({"type": "ESRI:54030"})).unwrap();
    let r = h.state_mut().run("graphics.add", json!({"shape": "rectangle", "points": [[178.0, 10.0], [182.0, 14.0]]})).unwrap();
    let at = (r["layer"].as_u64().unwrap() as u32, r["row"].as_u64().unwrap() as usize);
    h.state_mut().session.map_mut().layer_mut(at.0).unwrap().selection = vec![at.1];
    h.state_mut().run("map.zoomToExtent", json!({"extent": [-179, -60, 179, 80]})).unwrap();
    h.run_steps(3);
    let far = h.state().lonlat_to_screen(0.0, 12.0).unwrap();
    let (before, camera, mark) = (rectangle_west(&h, at), h.state().session.map().camera.center, h.state().session.notice_mark());
    drag_map(&mut h, far, far + egui::vec2(60.0, 0.0));
    assert_eq!(rectangle_west(&h, at), before);
    assert_ne!(h.state().session.map().camera.center, camera, "the map panned");
    assert!(h.state().session.notices_since(mark).iter().all(|n| !n.error), "no refusal: nothing was grabbed");
}

/// A graphic of `shape` at the given longitudes and latitudes (relative to the map's middle), selected.
fn selected_graphic(h: &mut egui_kittest::Harness<'_, RustGisApp>, shape: &str, around: &[(f64, f64)]) -> (u32, usize) {
    h.step();
    let map = h.state().session.map();
    let c = map.to_lonlat(map.camera.center).unwrap();
    let points: Vec<_> = around.iter().map(|(x, y)| json!([c.x + x, c.y + y])).collect();
    let r = h.state_mut().run("graphics.add", json!({"shape": shape, "points": points})).unwrap();
    let at = (r["layer"].as_u64().unwrap() as u32, r["row"].as_u64().unwrap() as usize);
    h.state_mut().session.map_mut().layer_mut(at.0).unwrap().selection = vec![at.1];
    h.run_steps(2);
    at
}

/// A point is grabbed within 10 px, wider than a line's 6 px, and not beyond.
#[test]
fn a_selected_point_is_grabbed_within_ten_pixels_and_not_beyond() {
    for (away, moves) in [(8.0, true), (13.0, false)] {
        let mut h = harness();
        let at = selected_graphic(&mut h, "point", &[(0.0, 0.0)]);
        let map = h.state().session.map();
        let c = map.to_lonlat(map.camera.center).unwrap();
        let on = h.state().lonlat_to_screen(c.x, c.y).unwrap();
        let (before, camera) = (point_x(&h, at), h.state().session.map().camera.center);
        let press = on + egui::vec2(away, 0.0);
        drag_map(&mut h, press, press + egui::vec2(80.0, 0.0));
        assert_eq!(point_x(&h, at) != before, moves, "{away} px away");
        assert_eq!(
            h.state().session.map().camera.center != camera,
            !moves,
            "{away} px away: the map {}",
            if moves { "stays" } else { "pans" }
        );
    }
}

/// The longitude of the point graphic.
fn point_x(h: &egui_kittest::Harness<'_, RustGisApp>, (layer, row): (u32, usize)) -> f64 {
    use rustgis_ui_egui::rustgis_engine::data::Geometry;
    match h.state().session.map().layer(layer).unwrap().dataset.features.geometry(row).as_deref() {
        Some(Geometry::Point(c)) => c.x,
        other => panic!("{other:?}"),
    }
}

/// A line is grabbed on itself only: a press in the bend of a V, away from both arms, pans the map.
#[test]
fn a_selected_line_is_grabbed_on_itself_and_not_between_its_arms() {
    use rustgis_ui_egui::rustgis_engine::data::Geometry;
    let x_of = |h: &egui_kittest::Harness<'_, RustGisApp>, (layer, row): (u32, usize)| match h
        .state()
        .session
        .map()
        .layer(layer)
        .unwrap()
        .dataset
        .features
        .geometry(row)
        .as_deref()
    {
        Some(Geometry::Line(p)) => p[0][0].x,
        other => panic!("{other:?}"),
    };
    // (where to press, relative to the middle; whether it grabs)
    for ((px, py), moves) in [((-5.0, 0.0), true), ((0.0, 6.0), false)] {
        let mut h = harness();
        let at = selected_graphic(&mut h, "line", &[(-10.0, 6.0), (0.0, -6.0), (10.0, 6.0)]);
        let map = h.state().session.map();
        let c = map.to_lonlat(map.camera.center).unwrap();
        let press = h.state().lonlat_to_screen(c.x + px, c.y + py).unwrap();
        let (before, camera) = (x_of(&h, at), h.state().session.map().camera.center);
        drag_map(&mut h, press, press + egui::vec2(60.0, 0.0));
        assert_eq!(x_of(&h, at) != before, moves, "press at {px},{py}");
        assert_eq!(h.state().session.map().camera.center != camera, !moves, "press at {px},{py}");
    }
}

/// On the globe a line with a place behind the horizon is grabbed on the runs of places the map shows, not
/// along a chord drawn across the visible map between the neighbours of the hidden place.
#[test]
fn a_line_with_a_place_behind_the_globe_is_not_grabbed_along_a_chord_across_the_map() {
    // (where to press; whether it grabs): at the first shown place it does; half way along the chord
    // between the two shown places, far from both, it doesn't.
    for (half_way, grabs) in [(false, true), (true, false)] {
        let mut h = harness();
        h.state_mut().run("map.projection", json!({"type": "globe"})).unwrap();
        h.run_steps(2);
        selected_graphic(&mut h, "line", &[(-40.0, -20.0), (170.0, 0.0), (-40.0, 20.0)]);
        let map = h.state().session.map();
        let c = map.to_lonlat(map.camera.center).unwrap();
        let first = h.state().lonlat_to_screen(c.x - 40.0, c.y - 20.0).expect("the first place is shown");
        let last = h.state().lonlat_to_screen(c.x - 40.0, c.y + 20.0).expect("the last place is shown");
        assert!(h.state().lonlat_to_screen(c.x + 170.0, c.y).is_none(), "the middle place is behind the globe");
        assert!((last - first).length() > 60.0, "the two shown places are far apart on the screen");
        let press = if half_way { first + (last - first) * 0.5 } else { first };
        let camera = h.state().session.map().camera.center;
        drag_map(&mut h, press, press + egui::vec2(20.0, 0.0));
        assert_eq!(
            h.state().session.map().camera.center == camera,
            grabs,
            "press {}",
            if half_way { "on the chord" } else { "on the first place" }
        );
    }
}

/// A picture is drawn upright between two opposite corners of its extent whatever the map's turn, so it is
/// grabbed there: where the turned outline lies outside that rectangle nothing is drawn to grab.
#[test]
fn a_picture_on_a_turned_map_is_grabbed_where_the_map_draws_it() {
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
    let contains = |poly: &[egui::Pos2], p: egui::Pos2| {
        let mut inside = false;
        for (a, b) in poly.iter().zip(poly.iter().cycle().skip(1)) {
            if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
                inside = !inside;
            }
        }
        inside
    };
    for upright in [true, false] {
        let mut h = harness();
        h.step();
        h.state_mut().run("map.setBearing", json!({"bearing": 45.0})).unwrap();
        let map = h.state().session.map();
        let c = map.to_lonlat(map.camera.center).unwrap();
        let r = h
            .state_mut()
            .run("graphics.add", json!({"shape": "picture", "image": PNG, "points": [[c.x - 10.0, c.y - 6.0], [c.x + 10.0, c.y + 6.0]]}))
            .unwrap();
        let at = (r["layer"].as_u64().unwrap() as u32, r["row"].as_u64().unwrap() as usize);
        h.state_mut().session.map_mut().layer_mut(at.0).unwrap().selection = vec![at.1];
        h.run_steps(3);
        let sc = |lon: f64, lat: f64| h.state().lonlat_to_screen(lon, lat).unwrap();
        let (nw, ne, se, sw) = (sc(c.x - 10.0, c.y + 6.0), sc(c.x + 10.0, c.y + 6.0), sc(c.x + 10.0, c.y - 6.0), sc(c.x - 10.0, c.y - 6.0));
        let turned = [nw, ne, se, sw];
        let drawn = egui::Rect::from_two_pos(nw, se);
        // Upright: a point near a corner of the drawn rectangle that the turned outline misses. Turned: a
        // point near a corner of the turned outline that the drawn rectangle misses.
        let toward = |from: egui::Pos2, to: egui::Pos2| from + (to - from).normalized() * 6.0;
        let press = if upright {
            toward(egui::pos2(nw.x, se.y), drawn.center())
        } else {
            toward(if drawn.contains(ne) { sw } else { ne }, drawn.center())
        };
        if upright {
            assert!(drawn.contains(press) && !contains(&turned, press), "the point is in the drawn rectangle only");
        } else {
            assert!(contains(&turned, press) && !drawn.contains(press), "the point is in the turned outline only");
        }
        let camera = h.state().session.map().camera.center;
        drag_map(&mut h, press, press + egui::vec2(10.0, 0.0));
        assert_eq!(
            h.state().session.map().camera.center == camera,
            upright,
            "press {}",
            if upright { "in the drawn rectangle" } else { "outside it" }
        );
    }
}

/// A move the engine refuses is said once, by the run, not again by the drag.
#[test]
fn a_shape_move_the_engine_refuses_is_said_once() {
    let mut h = harness();
    h.step();
    // On a world drawn once, a shape carried across its edge is refused.
    h.state_mut().run("map.projection", json!({"type": "ESRI:54030"})).unwrap();
    let r = h.state_mut().run("graphics.add", json!({"shape": "rectangle", "points": [[150.0, 10.0], [170.0, 14.0]]})).unwrap();
    let at = (r["layer"].as_u64().unwrap() as u32, r["row"].as_u64().unwrap() as usize);
    h.state_mut().session.map_mut().layer_mut(at.0).unwrap().selection = vec![at.1];
    h.state_mut().run("map.zoomToExtent", json!({"extent": [140, 5, 180, 20]})).unwrap();
    h.run_steps(3);
    let grab = h.state().lonlat_to_screen(160.0, 12.0).unwrap();
    let drop = h.state().lonlat_to_screen(179.0, 12.0).unwrap();
    let (before, mark) = (rectangle_west(&h, at), h.state().session.notice_mark());
    drag_map(&mut h, grab, drop);
    let errors: Vec<_> = h.state().session.notices_since(mark).iter().filter(|n| n.error).collect();
    assert_eq!(rectangle_west(&h, at), before, "the refused move leaves the shape");
    assert_eq!(errors.len(), 1, "said once: {errors:?}");
    assert!(errors[0].text.contains("where the map doesn't show it"), "by the engine's refusal: {errors:?}");
}

/// The text of the one text graphic selected, if that is what is selected.
fn selected_text(h: &egui_kittest::Harness<'_, RustGisApp>) -> Option<String> {
    use rustgis_ui_egui::rustgis_engine::map::graphics;
    let mut rows = h.state().session.map().layers.iter().flat_map(|l| l.selection.iter().map(move |r| (l, *r)));
    let (l, row) = rows.next().filter(|_| rows.next().is_none())?;
    graphics::label(&l.dataset, row).map(str::to_string)
}

/// A primary click in the middle of the map.
fn click_map(h: &mut egui_kittest::Harness<'_, RustGisApp>) {
    let at = egui::pos2(700.0, 500.0);
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
    }
    for _ in 0..4 {
        h.step();
    }
}

#[test]
fn dynamic_text_is_a_menu_of_values_that_starts_the_text() {
    // Clicked through accesskit: the group may be scrolled out of the window.
    let mut h = harness();
    h.state_mut().ui.tab = "Edit".into();
    h.step();
    h.get_by_label("Dynamic Text").click_accesskit();
    h.step();
    // What it opened shows on the next frame.
    h.step();
    h.get_by_label("Map scale  {scale}").click_accesskit();
    h.step();
    assert_eq!(h.state().session.tool.code(), "graphicText");
    assert_eq!(h.state().ui.dynamic_text, Some("{scale}"));
    // The text a click on the map places starts with the value (#516: selected, in the Format
    // pane).
    click_map(&mut h);
    assert_eq!(selected_text(&h).as_deref(), Some("{scale}"));
    assert_eq!(h.state().ui.right, Some(rustgis_ui_egui::RightPane::Format));
    // Text starts with "Text" again. The pane is closed first: its Text section's header is a
    // button too.
    h.state_mut().run("ui.pane.format", json!({"close": true})).unwrap();
    h.step();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Text").click_accesskit();
    h.step();
    assert_eq!(h.state().ui.dynamic_text, None);
    click_map(&mut h);
    assert_eq!(selected_text(&h).as_deref(), Some("Text"));
    // Another tool forgets the value.
    h.get_by_label("Dynamic Text").click_accesskit();
    h.step();
    // What it opened shows on the next frame.
    h.step();
    h.get_by_label("Current date  {date}").click_accesskit();
    h.step();
    assert_eq!(h.state().ui.dynamic_text, Some("{date}"));
    h.state_mut().run("tool.set", json!({"tool": "explore"})).unwrap();
    h.step();
    assert_eq!(h.state().ui.dynamic_text, None);
    // A command, for the Assistant and scripts too: only the map's values.
    h.state_mut().run("ui.dynamicText", json!({"text": "{crs}"})).unwrap();
    assert_eq!((h.state().session.tool.code(), h.state().ui.dynamic_text), ("graphicText", Some("{crs}")));
    assert!(h.state_mut().run("ui.dynamicText", json!({"text": "{page}"})).is_err());
    assert!(h.state_mut().run("ui.dynamicText", json!({})).is_err());
    assert_eq!(h.state().ui.dynamic_text, Some("{crs}"), "a refused value leaves the one picked");
    // Choosing Text again by command (Command Search, a script) starts plain text.
    h.state_mut().run("tool.set", json!({"tool": "graphicText"})).unwrap();
    assert_eq!(h.state().ui.dynamic_text, None);
}

#[test]
fn popup_titles_leave_room_for_controls() {
    use egui::accesskit::Role;

    for title in ["Oak".to_string(), "HIDDEN INTERSECTION Tab Sign (Oversized) ".repeat(4), "長い地物名".repeat(30)] {
        for count in [1, 2] {
            let mut h = harness();
            h.ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
            let features: Vec<_> = (0..count)
                .map(|_| json!({"type": "Feature", "properties": {"name": title}, "geometry": {"type": "Point", "coordinates": [0, 0]}}))
                .collect();
            h.state_mut()
                .run(
                    "layer.addDataText",
                    json!({
                        "fileName": "popup.geojson",
                        "name": "A layer with a name much longer than the popup header can hold",
                        "text": json!({"type": "FeatureCollection", "features": features}).to_string()
                    }),
                )
                .unwrap();
            h.state_mut().run("map.zoomToExtent", json!({"extent": [-5, -4, 5, 4]})).unwrap();
            h.ctx.data_mut(|d| d.insert_temp(egui::Id::unique("identify_popup_limit"), egui::vec2(240.0, 360.0)));
            h.state_mut().run("ui.identify", json!({"lon": 0, "lat": 0})).unwrap();
            h.run_steps(6);

            let title_rect = h.query_all_by_label(&title).map(|n| n.rect()).min_by(|a, b| a.min.y.total_cmp(&b.min.y)).unwrap();
            let close = h.get_by_role_and_label(Role::Button, "×").rect();
            assert!(close.max.x <= title_rect.min.x - 12.0 + 240.0, "close must stay inside the popup");
            assert!(title_rect.max.x < close.min.x, "title must leave room for close");
            if count > 1 {
                let previous = h.get_by_role_and_label(Role::Button, "‹").rect();
                assert!(title_rect.max.x < previous.min.x, "title must leave room for all navigation controls");
                h.get_by_role_and_label(Role::Button, "›").click();
                h.run_steps(3);
                assert_eq!(h.state().map.popup.as_ref().unwrap().index, 1);
                h.get_by_role_and_label(Role::Button, "‹").click();
                h.run_steps(3);
                assert_eq!(h.state().map.popup.as_ref().unwrap().index, 0);
            }
            h.get_by_role_and_label(Role::Button, "×").click();
            h.run_steps(3);
            assert!(h.state().map.popup.is_none(), "close must remain clickable");
        }
    }
}

#[test]
fn the_popup_closes_when_its_feature_is_deleted() {
    let mut h = harness();
    h.step();
    let graphics = || json!({"shape": "point", "points": [[-30.0, -40.0]]});
    h.state_mut().run("graphics.add", graphics()).unwrap();
    h.state_mut().run("ui.identify", json!({"lon": -30.0, "lat": -40.0})).unwrap();
    h.step();
    // The feature the popup shows, by its feature id.
    let shown = |h: &egui_kittest::Harness<'_, RustGisApp>| {
        h.state().map.popup.as_ref().and_then(|p| p.info["results"].get(p.index).unwrap_or(&p.info)["fid"].as_u64())
    };
    let fid = shown(&h);
    assert!(fid.is_some());
    // Another feature deleted: the popup stays.
    h.state_mut().run("graphics.add", json!({"shape": "point", "points": [[30.0, -40.0]]})).unwrap();
    h.state_mut().run("select.rows", json!({"layer": "Graphics", "rows": [1]})).unwrap();
    h.state_mut().run("edit.delete", json!(null)).unwrap();
    h.step();
    assert_eq!(shown(&h), fid, "another feature's deletion leaves it on its feature");
    // Its own feature deleted: it closes.
    h.state_mut().run("select.rows", json!({"layer": "Graphics", "rows": [0]})).unwrap();
    h.state_mut().run("edit.delete", json!(null)).unwrap();
    h.step();
    assert!(h.state().map.popup.is_none(), "the popup outlived its feature");
    // Another map in view: a duplicate has the same layer and feature ids, but it's not the
    // map the popup was opened on.
    h.state_mut().run("graphics.add", graphics()).unwrap();
    h.state_mut().run("ui.identify", json!({"lon": -30.0, "lat": -40.0})).unwrap();
    h.step();
    assert!(h.state().map.popup.is_some());
    h.state_mut().run("map.duplicate", json!({})).unwrap();
    h.step();
    assert!(h.state().map.popup.is_none(), "the popup stayed on another map");
}

#[test]
fn a_shortcut_that_cannot_run_says_why() {
    let mut h = harness();
    h.step();
    h.state_mut().run("edit.enable", json!({"on": false})).unwrap();
    h.state_mut().run("select.rows", json!({"layer": "Countries", "rows": [0]})).unwrap();
    let rows =
        |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer_by_name("Countries").map(|l| l.dataset.features.len());
    let before = rows(&h);
    let mark = h.state().session.notice_mark();
    h.key_press(egui::Key::Delete);
    h.step();
    assert_eq!(rows(&h), before, "nothing deleted");
    let said = h.state().session.notices_since(mark);
    assert!(said.iter().any(|n| n.error && n.text.contains("editing is turned off")), "{said:?}");
    // Pressed again (or held) while it shows: no second notice.
    let mark = h.state().session.notice_mark();
    h.key_press(egui::Key::Delete);
    h.step();
    assert!(h.state().session.notices_since(mark).is_empty());
    // Nothing left to undo isn't worth a notice.
    while h.state().session.can_undo() {
        h.state_mut().run("edit.undo", json!(null)).unwrap();
    }
    let mark = h.state().session.notice_mark();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.step();
    assert!(h.state().session.notices_since(mark).is_empty());
    // Exhausted redo is equally quiet; available redo still runs.
    while h.state().session.can_redo() {
        h.state_mut().run("edit.redo", json!(null)).unwrap();
    }
    let mark = h.state().session.notice_mark();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Y);
    h.step();
    assert!(h.state().session.notices_since(mark).is_empty());
}

#[test]
fn ctrl_shift_z_redoes_rather_than_undoing() {
    let mut h = harness();
    h.step();
    let rows =
        |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer_by_name("Countries").map(|l| l.dataset.features.len());
    let before = rows(&h);
    h.state_mut().run("select.rows", json!({"layer": "Countries", "rows": [0]})).unwrap();
    h.state_mut().run("edit.delete", json!(null)).unwrap();
    let deleted = rows(&h);
    assert_ne!(deleted, before);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.step();
    assert_eq!(rows(&h), before, "Ctrl+Z undoes");
    // egui ignores an extra Shift when matching: the more specific key has to be tried first.
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z);
    h.step();
    assert_eq!(rows(&h), deleted, "Ctrl+Shift+Z redoes");
}

#[test]
fn help_shortcuts_lists_the_keymap() {
    let mut h = harness();
    h.step();
    h.state_mut().run("ui.shortcuts", json!(null)).unwrap();
    h.step();
    // What it opened shows on the next frame.
    h.step();
    // Named by the OS egui reads (a browser's from its user agent), not the build's (#799): the
    // harness tells Linux, whatever runs it.
    assert!(h.query_by_label("Ctrl+Z").is_some(), "Help › Shortcuts lists Undo's key");
    h.ctx.set_os(egui::os::OperatingSystem::Mac);
    h.step();
    assert!(h.query_by_label("⌘Z").is_some(), "with ⌘ on a Mac");
    assert!(h.query_by_label("Map Tool: Explore").is_some(), "and what Esc does");
}

#[test]
fn geometry_calculator_switching_back_creates_a_unique_field() {
    use rustgis_ui_egui::rustgis_engine::{
        data::{Dataset, Field, FieldType, Geometry, GeometryType, Value},
        geom::Coord,
    };

    let mut h = harness();
    h.state_mut().run("ui.language", json!({"code": "en"})).unwrap();

    let mut ds = Dataset::new("Geometry mode test", GeometryType::Point, vec![Field::new("x_deg", FieldType::Double)]);
    ds.push(Some(Geometry::Point(Coord::new(117.0, 3.0))), vec![Value::Float(99.0)]);

    let id = h.state_mut().session.map_mut().add_dataset(ds);
    // Another layer is active: the dialog still calculates the table's layer.
    let mut other = Dataset::new("Active layer", GeometryType::Point, vec![Field::new("x_deg", FieldType::Double)]);
    other.push(Some(Geometry::Point(Coord::new(10.0, 3.0))), vec![Value::Float(5.0)]);
    let other = h.state_mut().session.map_mut().add_dataset(other);
    h.state_mut().session.active_layer = Some(other);
    h.state_mut().run("ui.dialog", json!({"name": "calculateGeometry", "layer": id})).unwrap();
    h.step();
    h.step();

    h.get_by_label("Existing field").click();
    h.step();
    h.step();

    h.get_by_label("New field").click();
    h.step();
    h.step();

    h.get_by_role_and_label(egui::accesskit::Role::Button, "Calculate").click();
    h.step();
    h.step();

    assert!(h.state().dialogs.open.is_none(), "calculation should close the dialog");
    let ds = &h.state().session.map().layer(id).unwrap().dataset;
    let old = ds.field_index("x_deg").unwrap();
    let new = ds.field_index("x_deg_2").expect("a unique field should be created");
    assert_eq!(ds.value(0, old).as_f64(), Some(99.0));
    assert_eq!(ds.value(0, new).as_f64(), Some(117.0));
    let active = &h.state().session.map().layer(other).unwrap().dataset;
    assert!(active.field_index("x_deg_2").is_none(), "the active layer is left alone");
    assert_eq!(active.value(0, 0).as_f64(), Some(5.0));
}

#[test]
fn unique_symbology_lets_the_user_choose_a_text_field_before_applying() {
    use rustgis_ui_egui::rustgis_engine::data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
    use rustgis_ui_egui::rustgis_engine::geom::Coord;

    let mut h = harness();
    let mut ds = Dataset::new(
        "Text attributes",
        GeometryType::Point,
        vec![Field::new("id", FieldType::Integer), Field::new("category", FieldType::Text), Field::new("other", FieldType::Text)],
    );
    ds.push(Some(Geometry::Point(Coord::new(117.0, 3.0))), vec![Value::Int(1), Value::Text("village".into()), Value::Text("town".into())]);
    let id = h.state_mut().session.map_mut().add_dataset(ds);
    h.state_mut().session.active_layer = Some(id);
    h.state_mut().run("ui.pane.symbology", json!(null)).unwrap();
    h.step();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Unique Values").click();
    h.step();
    assert_eq!(h.state().ui.symbology_pending.as_ref().map(|pending| pending.field.as_str()), Some("category"));
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Field").click();
    h.step();
    h.step(); // Combo popups enter the accessibility tree on the following frame.
    h.get_by_label("other").click();
    h.step();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Apply").click();
    h.step();
    let layer = h.state().session.map().layer(id).unwrap();
    assert!(matches!(layer.renderer, rustgis_ui_egui::rustgis_engine::map::Renderer::Unique { ref field, .. } if field == "other"));
    assert_eq!(h.state().ui.symbology_pending, None);
}

#[test]
fn unique_symbology_pending_choice_follows_its_context() {
    for change in ["map", "project", "renderer", "undo", "external renderer", "layer"] {
        let mut h = harness();
        h.state_mut().run("layer.select", json!({"layer": "Cities"})).unwrap();
        h.state_mut().run("layer.symbology", json!({"type": "unique", "field": "name"})).unwrap();
        h.state_mut().run("layer.symbology", json!({"type": "single"})).unwrap();
        // A second map deliberately has the same layer IDs and renderer as the first.
        let mut other = h.state().session.map().clone();
        other.name = "Other map".into();
        h.state_mut().session.project.maps.push(other);
        h.state_mut().run("ui.pane.symbology", json!(null)).unwrap();
        h.step();
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Unique Values").click();
        h.step();
        assert!(h.state().ui.symbology_pending.is_some());
        // Failed commands leave the valid choice available for retry.
        assert!(h.state_mut().run("layer.symbology", json!({"type": "unique", "field": "missing field"})).is_err());
        assert!(h.state().ui.symbology_pending.is_some());
        if change != "external renderer" {
            h.state_mut().ui.close_right(rustgis_ui_egui::RightPane::Symbology);
        }
        match change {
            "map" => {
                h.state_mut().run("map.activate", json!({"name": "Other map"})).unwrap();
            }
            "project" => {
                h.state_mut().run("project.sample", json!(null)).unwrap();
            }
            "renderer" => {
                h.state_mut().run("layer.symbology", json!({"type": "unique", "field": "name"})).unwrap();
            }
            "undo" => {
                h.state_mut().run("edit.undo", json!(null)).unwrap();
            }
            "external renderer" => {
                // Commands from other clients can bypass RustGisApp::run.
                h.state_mut().session.run("layer.symbology", &json!({"type": "unique", "field": "name"})).unwrap();
                h.step();
            }
            "layer" => {
                h.state_mut().run("layer.select", json!({"layer": "Countries"})).unwrap();
            }
            _ => unreachable!(),
        }
        assert!(h.state().ui.symbology_pending.is_none(), "pending choice survived {change}");
    }
}

#[test]
fn map_and_layout_tabs_rename_from_their_menus() {
    let mut h = harness();
    h.state_mut().run("ui.language", json!({"code":"en"})).unwrap();
    h.state_mut().run("map.rename", json!({"name": "Tab Map"})).unwrap();
    h.state_mut().run("layout.new", json!({"name": "Tab Layout"})).unwrap();
    h.state_mut().run("layout.close", json!(null)).unwrap();
    for (tab, new) in [("Tab Map", "Renamed Map"), ("Tab Layout", "Renamed Layout")] {
        for _ in 0..4 {
            h.step();
        }
        // The tab, not the map's name elsewhere in the window.
        h.get_by(|n| n.role() == egui::accesskit::Role::Button && n.label().as_deref() == Some(tab)).click_secondary();
        for _ in 0..4 {
            h.step();
        }
        h.get_by_label("Rename…").click();
        for _ in 0..4 {
            h.step();
        }
        assert_eq!(h.state().dialogs.a, tab);
        h.state_mut().dialogs.text = new.into();
        h.get_by_label("Rename").click();
        for _ in 0..4 {
            h.step();
        }
        assert!(h.state().dialogs.open.is_none(), "{:?}", h.state().dialogs.error);
    }
    let p = &h.state().session.project;
    assert_eq!(p.maps[0].name, "Renamed Map");
    assert_eq!(p.layouts.last().map(|l| l.name.as_str()), Some("Renamed Layout"));
}

#[test]
fn line_strokes_editor_edits_one_class() {
    use rustgis_engine::map::symbology::ClassRef;
    let mut h = harness();
    let app = h.state_mut();
    app.run("layer.select", json!({"layer": "Rivers"})).unwrap();
    app.run("layer.symbology", json!({"layer": "Rivers", "type": "unique", "field": "scalerank"})).unwrap();
    let pair = json!([{"color": "#000000", "width": 6}, {"color": "#FFFFFF", "width": 2}]);
    app.run("layer.lineStrokes", json!({"layer": "Rivers", "value": "1", "strokes": pair})).unwrap();
    app.run("ui.pane.symbology", json!({})).unwrap();
    h.step();
    h.step();
    let class_strokes = |h: &egui_kittest::Harness<'_, RustGisApp>, c: &ClassRef| {
        h.state().session.map().layer_by_name("Rivers").unwrap().renderer.class_strokes(c).unwrap().len()
    };
    // The layer's strokes first; class 1 is marked as having its own.
    h.query_all_by_role(egui::accesskit::Role::ComboBox).find(|n| n.value().as_deref() == Some("All classes")).unwrap().click_accesskit();
    h.step();
    // What it opened shows on the next frame.
    h.step();
    h.get_by_label("1 •").click_accesskit();
    h.step();
    h.step();
    assert!(h.query_by_label("Stroke 2").is_some(), "class 1's two strokes are listed");
    // Back to the layer's strokes: the class borrows them, and Add Stroke gives it its own again.
    h.get_by_label("Use the Layer's Strokes").click_accesskit();
    h.step();
    h.step();
    assert_eq!(class_strokes(&h, &ClassRef::Value("1".into())), 0);
    assert!(h.query_by_label_contains("drawn with the layer's strokes").is_some());
    h.get_by_label("Add Stroke").click_accesskit();
    h.step();
    h.step();
    assert_eq!(class_strokes(&h, &ClassRef::Value("1".into())), 1);
    assert!(h.state().session.map().layer_by_name("Rivers").unwrap().line_strokes.is_empty(), "the layer's own are untouched");
}

/// Out-of-range band input shows the raster's range and keeps calculation disabled.
#[test]
fn zonal_statistics_shows_available_band_range() {
    use egui_kittest::kittest::NodeT;
    use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
    let mut h = harness();
    let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
    let raster = Raster::new("dem", 1, 1, vec![vec![1.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    h.state_mut().session.map_mut().add_raster("dem", rustgis_engine::map::RasterLayer::from_path(raster, "dem.tif"));
    h.state_mut().run("ui.pane.workflows", json!(null)).unwrap();
    h.state_mut().workflow.section = "zonalStats";
    h.state_mut().workflow.layer = "dem".into();
    h.state_mut().workflow.layer2 = "Countries".into();
    h.state_mut().workflow.zonal_stats.bands = "2".into();
    h.run_steps(4);
    assert!(h.query_by_label("Raster has bands 1 to 1.").is_some());
    assert!(h.query_by_label("Band must be a positive integer, list of bands, or 'all'.").is_some());
    assert!(h.get_by_label("Calculate Statistics").accesskit_node().is_disabled());
}

/// By Coordinates… opens on the map's center in its Longitude (X) and Latitude (Y) boxes, each of
/// which takes degrees, minutes and seconds; a grid reference goes in place of both, and one that
/// names no place, or a scale it can't use, keeps the dialog open with the reason.
#[test]
fn by_coordinates_reads_x_y_and_a_grid_reference() {
    let mut h = harness();
    h.state_mut().run("map.goToXY", json!({"lon": 10, "lat": 50})).unwrap();
    h.state_mut().run("ui.dialog", json!({"name": "goToXY"})).unwrap();
    h.step();
    assert_eq!(h.state().dialogs.open, Some("goToXY"));
    assert_eq!((h.state().dialogs.a.as_str(), h.state().dialogs.b.as_str()), ("10.0000", "50.0000"));
    // Each box takes degrees, minutes and seconds.
    h.state_mut().dialogs.a = "74°0′22″W".into();
    h.state_mut().dialogs.b = "40°42′46″N".into();
    h.step();
    h.get_by_label("Go").click();
    h.step();
    assert_eq!(h.state().dialogs.open, None, "{:?}", h.state().dialogs.error);
    let c = h.state().session.map().center_lonlat();
    assert!((c.y - 40.7128).abs() < 1e-3 && (c.x + 74.006).abs() < 1e-3, "{c:?}");
    // A grid reference goes in place of both; one that names no place says why.
    h.state_mut().run("ui.dialog", json!({"name": "goToXY"})).unwrap();
    h.step();
    h.state_mut().dialogs.text = "33UZZ1234512345".into();
    h.step();
    h.get_by_label("Go").click();
    h.step();
    assert_eq!(h.state().dialogs.open, Some("goToXY"));
    assert!(h.state().dialogs.error.as_deref().is_some_and(|e| e.contains("100 km square")), "{:?}", h.state().dialogs.error);
    // A scale it can't read is said, not dropped.
    h.state_mut().dialogs.text = "18TWL8395907350".into();
    h.state_mut().dialogs.c = "50k".into();
    h.step();
    h.get_by_label("Go").click();
    h.step();
    assert_eq!(h.state().dialogs.open, Some("goToXY"));
    assert!(h.state().dialogs.error.as_deref().is_some_and(|e| e.contains("scale")), "{:?}", h.state().dialogs.error);
    h.state_mut().dialogs.c = "50,000".into();
    // From elsewhere, so the grid reference is what brings the map to New York.
    h.state_mut().session.run("map.goToXY", &json!({"lon": 10, "lat": 50})).unwrap();
    h.step();
    h.get_by_label("Go").click();
    h.step();
    assert_eq!(h.state().dialogs.open, None);
    let c = h.state().session.map().center_lonlat();
    assert!((c.y - 40.7128).abs() < 1e-3 && (c.x + 74.006).abs() < 1e-3, "{c:?}");
}

/// On a projected map By Coordinates offers the map's own system: picked, the boxes show the map's
/// center as an easting and a northing, and Go goes to the easting and northing typed. A position
/// written as the right-click menu copies it, with its system, goes there too.
#[test]
fn by_coordinates_takes_an_easting_and_northing_in_the_maps_system() {
    let mut h = harness();
    h.state_mut().run("map.projection", json!({"type": "EPSG:2056"})).unwrap();
    h.state_mut().run("map.goToXY", json!({"lon": 8.54, "lat": 47.37, "scale": 50_000})).unwrap();
    h.state_mut().run("ui.dialog", json!({"name": "goToXY"})).unwrap();
    h.step();
    assert_eq!(h.state().dialogs.xy_system, "", "degrees first");
    h.step();
    h.get_by_label("Coordinates in").click();
    h.step();
    h.step();
    h.get_by_label("The map's system (EPSG:2056)").click();
    h.step();
    assert_eq!(h.state().dialogs.xy_system, "map");
    // Zürich, about E 2683000, N 1247000.
    let (e, n): (f64, f64) = (h.state().dialogs.a.parse().unwrap(), h.state().dialogs.b.parse().unwrap());
    assert!((e - 2_683_000.0).abs() < 2_000.0 && (n - 1_247_000.0).abs() < 2_000.0, "{e} {n}");
    h.step();
    h.get_by_label("Easting (X)");
    h.state_mut().dialogs.a = "2600000".into();
    h.state_mut().dialogs.b = "1200000".into();
    h.step();
    h.get_by_label("Go").click();
    h.step();
    assert_eq!(h.state().dialogs.open, None, "{:?}", h.state().dialogs.error);
    let c = h.state().session.map().center_lonlat();
    assert!((c.x - 7.4386).abs() < 2e-3 && (c.y - 46.9511).abs() < 2e-3, "Bern: {c:?}");
    // The menu's copy, pasted into the position box.
    h.state_mut().run("map.goToXY", json!({"lon": 8.54, "lat": 47.37})).unwrap();
    h.state_mut().run("ui.dialog", json!({"name": "goToXY"})).unwrap();
    h.step();
    h.state_mut().dialogs.text = "2600000 mE  1200000 mN  EPSG:2056".into();
    h.step();
    h.get_by_label("Go").click();
    h.step();
    assert_eq!(h.state().dialogs.open, None, "{:?}", h.state().dialogs.error);
    let c = h.state().session.map().center_lonlat();
    assert!((c.x - 7.4386).abs() < 2e-3 && (c.y - 46.9511).abs() < 2e-3, "Bern: {c:?}");
    // The system picked gone (the map turned to the globe, with no flat system of its own): back
    // to degrees with the boxes empty, so its easting and northing aren't sent as degrees.
    h.state_mut().run("ui.dialog", json!({"name": "goToXY"})).unwrap();
    h.step();
    h.state_mut().dialogs.xy_system = "map".into();
    h.state_mut().dialogs.a = "2600000".into();
    h.state_mut().dialogs.b = "1200000".into();
    h.state_mut().run("map.projection", json!({"type": "globe"})).unwrap();
    h.step();
    let d = &h.state().dialogs;
    assert_eq!((d.xy_system.as_str(), d.a.as_str(), d.b.as_str()), ("", "", ""));
}

/// Panned past the antimeridian, By Coordinates still opens on a longitude within ±180, so Go on
/// the text it wrote goes there.
#[test]
fn by_coordinates_wraps_the_longitude_past_the_antimeridian() {
    let mut h = harness();
    h.state_mut().run("map.goToXY", json!({"lon": 170, "lat": 10, "scale": 5_000_000})).unwrap();
    // 20° further east in Web Mercator meters: 190° E.
    h.state_mut().session.map_mut().camera.center.x += 20.0_f64.to_radians() * 6_378_137.0;
    let lon = h.state().session.map().center_lonlat().x;
    assert!(lon > 180.0, "the camera is past the antimeridian: {lon}");
    h.state_mut().run("ui.dialog", json!({"name": "goToXY"})).unwrap();
    h.step();
    assert_eq!((h.state().dialogs.a.as_str(), h.state().dialogs.b.as_str()), ("-170.0000", "10.0000"));
    h.step();
    h.get_by_label("Go").click();
    h.step();
    assert_eq!(h.state().dialogs.open, None, "{:?}", h.state().dialogs.error);
}
