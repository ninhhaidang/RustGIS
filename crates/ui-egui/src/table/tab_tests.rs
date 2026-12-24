//! Tab and Shift+Tab in the cell editor (#5418).

use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::kittest::Queryable as _;
use rustgis_engine::data::{Dataset, Field, FieldType, GeometryType, Value as V};
use serde_json::json;

use super::{CellEdit, ViewKey, take_tab};
use crate::RustGisApp;

type Window = egui_kittest::Harness<'static, RustGisApp>;

/// Name, Note (text) and Rank (a number); Delta's note is null.
fn data(rows: usize) -> Dataset {
    let schema = vec![Field::new("Name", FieldType::Text), Field::new("Note", FieldType::Text), Field::new("Rank", FieldType::Integer)];
    let mut ds = Dataset::new("Places", GeometryType::None, schema);
    for (i, name) in ["Alpha", "Bravo", "Charlie", "Delta"].into_iter().chain(std::iter::repeat("Filler")).take(rows).enumerate() {
        let note = if name == "Delta" { V::Null } else { V::Text(format!("note {name}")) };
        ds.push(None, vec![V::Text(name.into()), note, V::Int(i as i64 + 1)]);
    }
    ds
}

fn window(app: RustGisApp) -> Window {
    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).with_max_steps(64).with_step_dt(0.25).build_ui_state(
        |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.run_steps(6);
    h
}

/// A layer's table, or a standalone one, of `ds`, with editing on.
fn shown(ds: Dataset, standalone: bool) -> (Window, ViewKey) {
    let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
    let key = if standalone {
        let id = app.session.project.add_table(ds);
        app.session.table_layer = None;
        app.session.table_standalone = Some(id);
        ViewKey::Table(id)
    } else {
        let id = app.session.map_mut().add_dataset(ds);
        app.session.table_layer = Some(id);
        ViewKey::Layer(app.session.map().layer(id).unwrap().instance_id())
    };
    app.run("edit.enable", json!({"on": true})).unwrap();
    (window(app), key)
}

fn dataset(h: &Window, key: ViewKey) -> &Dataset {
    match key {
        ViewKey::Layer(instance) => &h.state().session.map().layers.iter().find(|l| l.instance_id() == instance).unwrap().dataset,
        ViewKey::Table(id) => &h.state().session.project.table(id).unwrap().dataset,
    }
}

fn values(h: &Window, key: ViewKey, row: usize) -> Vec<String> {
    let ds = dataset(h, key);
    (0..ds.fields.len()).map(|c| ds.value(row, c).to_string()).collect()
}

/// Opens the editor on field `col` of row `row`, as Enter on the cell does.
fn edit(h: &mut Window, key: ViewKey, row: usize, col: usize) {
    let ds = dataset(h, key);
    let (fid, text) = (ds.features.row(row).unwrap().id(), ds.value(row, col));
    let text = if text.is_null() { String::new() } else { text.to_string() };
    let fields = ds.fields.clone();
    let instance = match key {
        ViewKey::Layer(_) => None,
        ViewKey::Table(id) => Some(h.state().session.project.table(id).unwrap().instance_id()),
    };
    h.state_mut().table.editing = Some(CellEdit::new(key, fid, col, text, &fields, instance));
    h.run_steps(3);
}

/// The cell being edited, as (row, field), and what its box holds.
fn editing(h: &Window, key: ViewKey) -> Option<(usize, usize, String)> {
    let e = h.state().table.editing.as_ref()?;
    Some((dataset(h, key).features.rows().position(|r| r.id() == e.fid)?, e.col, e.text.clone()))
}

fn type_text(h: &mut Window, text: &str) {
    h.event(Event::Text(text.into()));
    h.run_steps(2);
}

fn press(h: &mut Window, key: Key) {
    h.key_press(key);
    h.run_steps(4);
}

fn shift_tab(h: &mut Window) {
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_steps(4);
}

/// Puts `events` into the next frame, all of them, or (`at_once` false) a frame each, as
/// [`egui_kittest::Harness::event`] does.
fn send(h: &mut Window, events: Vec<Event>, at_once: bool) {
    if at_once {
        h.input_mut().events.extend(events);
    } else {
        events.into_iter().for_each(|e| h.event(e));
    }
    h.run_steps(8);
}

fn pressed(key: Key, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
}

fn cell(row: usize, col: usize, text: &str) -> Option<(usize, usize, String)> {
    Some((row, col, text.to_string()))
}

#[test]
fn take_tab_splits_the_typing_after_it_from_what_stays() {
    let text = |t: &str| Event::Text(t.into());
    let moved = Event::PointerMoved(egui::pos2(1.0, 2.0));
    let mut events = vec![text("a"), pressed(Key::Tab, Modifiers::NONE), text("b"), moved.clone(), pressed(Key::Tab, Modifiers::SHIFT)];
    let (back, after) = take_tab(&mut events).unwrap();
    assert!(!back);
    assert_eq!(after, vec![text("b"), pressed(Key::Tab, Modifiers::SHIFT)]);
    assert_eq!(events, vec![text("a"), moved]);
    let tab = pressed(Key::Tab, Modifiers::NONE);
    for mut kept in [
        vec![text("a")],
        vec![pressed(Key::Tab, Modifiers::CTRL)],
        vec![pressed(Key::Tab, Modifiers::ALT)],
        vec![pressed(Key::Enter, Modifiers::NONE), tab.clone()],
        vec![pressed(Key::Escape, Modifiers::NONE), tab.clone()],
    ] {
        let before = kept.clone();
        assert!(take_tab(&mut kept).is_none());
        assert_eq!(kept, before);
    }
}

/// Tab keeps the value and opens the cell to the right with its value selected, Shift+Tab the one
/// to the left; a cell only passed over adds no Undo step, and a null stays null.
#[test]
fn tab_keeps_the_value_and_opens_the_next_cell_selected() {
    for standalone in [false, true] {
        let (mut h, key) = shown(data(4), standalone);
        let depth = h.state().session.undo_depth();
        edit(&mut h, key, 0, 0);
        type_text(&mut h, " one");
        press(&mut h, Key::Tab);
        assert_eq!(values(&h, key, 0)[0], "Alpha one");
        assert_eq!(editing(&h, key), cell(0, 1, "note Alpha"));
        assert_eq!(h.state().session.undo_depth(), depth + 1);
        // Selected: typing replaces it.
        type_text(&mut h, "new");
        assert_eq!(editing(&h, key), cell(0, 1, "new"));
        press(&mut h, Key::Tab);
        assert_eq!(editing(&h, key), cell(0, 2, "1"));
        shift_tab(&mut h);
        assert_eq!(editing(&h, key), cell(0, 1, "new"));
        shift_tab(&mut h);
        assert_eq!(editing(&h, key), cell(0, 0, "Alpha one"));
        assert_eq!(h.state().session.undo_depth(), depth + 2, "cells passed over add no step");

        edit(&mut h, key, 3, 0);
        press(&mut h, Key::Tab);
        press(&mut h, Key::Tab);
        assert!(dataset(&h, key).value(3, 1).is_null(), "a null passed over stays null");
        assert_eq!(h.state().session.undo_depth(), depth + 2);
    }
}

/// Nothing typed straight after Tab is lost, whether it all arrives in one frame (the next editor
/// not up yet) or a frame each.
#[test]
fn what_is_typed_right_after_tab_goes_into_the_next_cell() {
    for (standalone, at_once) in [(false, true), (false, false), (true, true), (true, false)] {
        let (mut h, key) = shown(data(4), standalone);
        edit(&mut h, key, 0, 0);
        let events = vec![
            Event::Text(" one".into()),
            pressed(Key::Tab, Modifiers::NONE),
            Event::Text("two".into()),
            pressed(Key::Tab, Modifiers::NONE),
            Event::Text("30".into()),
        ];
        send(&mut h, events, at_once);
        assert_eq!(values(&h, key, 0), ["Alpha one", "two", "1"], "at once: {at_once}");
        assert_eq!(editing(&h, key), cell(0, 2, "30"), "at once: {at_once}");
        send(&mut h, vec![pressed(Key::Enter, Modifiers::NONE)], at_once);
        assert_eq!(values(&h, key, 0), ["Alpha one", "two", "30"]);
    }
}

/// Enter or Escape typed right after Tab act on the next cell, in one frame or a frame each.
#[test]
fn enter_and_escape_right_after_tab_act_on_the_next_cell() {
    for at_once in [true, false] {
        for (leave, note) in [(Key::Enter, "two"), (Key::Escape, "note Alpha")] {
            let (mut h, key) = shown(data(4), false);
            edit(&mut h, key, 0, 0);
            let mut events = vec![pressed(Key::Tab, Modifiers::NONE), Event::Text("two".into()), pressed(leave, Modifiers::NONE)];
            // A Tab after it isn't the closed cell's.
            events.push(pressed(Key::Tab, Modifiers::NONE));
            send(&mut h, events, at_once);
            assert_eq!(values(&h, key, 0), ["Alpha", note, "1"], "at once: {at_once}, {leave:?}");
            assert_eq!(editing(&h, key), None, "at once: {at_once}, {leave:?}");
        }
    }
}

/// At the end of a row the value is kept, the editor closes and the outline stays: the arrow keys
/// and Enter go on from there. Feature ID isn't gone to.
#[test]
fn tab_stops_at_the_ends_of_a_row() {
    let (mut h, key) = shown(data(4), false);
    // Clicked, so the table is the pane whose keys these are.
    h.get_by_label("Alpha").click();
    h.run_steps(3);
    edit(&mut h, key, 1, 2);
    type_text(&mut h, "0");
    press(&mut h, Key::Tab);
    assert_eq!(editing(&h, key), None);
    assert_eq!(values(&h, key, 1)[2], "20");
    press(&mut h, Key::ArrowLeft);
    press(&mut h, Key::Enter);
    assert_eq!(editing(&h, key), cell(1, 1, "note Bravo"), "the arrows went on from Rank");
    press(&mut h, Key::Escape);

    edit(&mut h, key, 2, 0);
    shift_tab(&mut h);
    assert_eq!(editing(&h, key), None);
    press(&mut h, Key::Enter);
    assert_eq!(editing(&h, key), cell(2, 0, "Charlie"), "still on the first column");
}

/// Text typed (including IME commits) in the same frame as a Tab with no next cell has nowhere to
/// go: said, while uncommitted IME preedit text is ignored.
#[test]
fn text_typed_after_the_last_tab_of_a_row_is_said() {
    let (mut h, key) = shown(data(4), false);
    let mark = h.state().session.notice_mark();
    edit(&mut h, key, 0, 2);
    send(
        &mut h,
        vec![
            pressed(Key::Tab, Modifiers::NONE),
            Event::Text("lost".into()),
            Event::Ime(egui::ImeEvent::Preedit { text: "draft".into(), active_range_chars: None }),
            Event::Ime(egui::ImeEvent::Commit("ime".into())),
        ],
        true,
    );
    assert_eq!(editing(&h, key), None);
    let said = h.state().session.notices_since(mark);
    assert_eq!(said.len(), 1);
    assert!(said[0].text.contains("“lostime” wasn't written"), "{}", said[0].text);
}

/// Text typed after Tab when the table switches before the next frame is reported, not dropped.
#[test]
fn text_typed_after_tab_is_said_when_the_table_changes() {
    let (mut h, key) = shown(data(4), false);
    let other = h.state_mut().session.map_mut().add_dataset(data(2));
    let mark = h.state().session.notice_mark();
    edit(&mut h, key, 0, 0);
    h.input_mut().events.extend([pressed(Key::Tab, Modifiers::NONE), Event::Text("typed".into())]);
    h.step();
    // Switch the displayed layer before the next frame opens the next cell.
    h.state_mut().session.table_layer = Some(other);
    h.run_steps(4);
    assert_eq!(editing(&h, key), None);
    let said = h.state().session.notices_since(mark);
    assert_eq!(said.len(), 1);
    assert!(said[0].text.contains("“typed” wasn't written"), "{}", said[0].text);
}

/// Buffered text on a restored editor after a refused Tab is reported if the table switches before
/// the box redraws.
#[test]
fn text_typed_after_refused_tab_is_said_when_the_table_changes() {
    let (mut h, key) = shown(data(4), false);
    let other = h.state_mut().session.map_mut().add_dataset(data(2));
    edit(&mut h, key, 0, 2);
    let mark = h.state().session.notice_mark();
    h.input_mut().events.extend([Event::Text("x".into()), pressed(Key::Tab, Modifiers::NONE), Event::Text("extra".into())]);
    h.step();
    // Refusal restored the editor with "extra" buffered in `CellEdit::typed`; switch views before
    // the next frame draws it.
    h.state_mut().session.table_layer = Some(other);
    h.run_steps(4);
    assert_eq!(editing(&h, key), None);
    let said = h.state().session.notices_since(mark);
    assert!(said.iter().any(|n| n.text.contains("“extra” wasn't written")), "{said:?}");
}

/// Next is the next column as shown: hidden ones are passed over and moved ones count where they
/// are, as are pictures and a column whose name finds another.
#[test]
fn tab_goes_by_the_columns_as_shown_and_passes_what_cant_be_typed_in() {
    let (mut h, key) = shown(data(4), false);
    let fields = dataset(&h, key).fields.clone();
    h.state_mut().table.views.entry(key).or_default().hide(&fields, 1);
    h.run_steps(2);
    edit(&mut h, key, 0, 0);
    press(&mut h, Key::Tab);
    assert_eq!(editing(&h, key), cell(0, 2, "1"));

    let view = h.state_mut().table.views.entry(key).or_default();
    view.show_all();
    view.shift(&fields, 2, true);
    h.run_steps(2);
    edit(&mut h, key, 0, 0);
    press(&mut h, Key::Tab);
    assert_eq!(editing(&h, key), cell(0, 2, "1"), "Rank was moved before Note");

    let schema = ["a", "photo", "A", "b"].map(|n| Field::new(n, FieldType::Text)).to_vec();
    let mut ds = Dataset::new("Odd", GeometryType::None, schema);
    let picture = format!("data:image/png;base64,{}", "A".repeat(64));
    assert!(crate::mapview::is_picture(&picture));
    ds.push(None, ["1", &picture, "3", "4"].map(|v| V::Text(v.into())).to_vec());
    let (mut h, key) = shown(ds, false);
    edit(&mut h, key, 0, 0);
    press(&mut h, Key::Tab);
    assert_eq!(editing(&h, key), cell(0, 3, "4"));
    shift_tab(&mut h);
    assert_eq!(editing(&h, key), cell(0, 0, "1"));
}

/// A value that can't be saved is said, and the editor stays on the cell with what was typed.
#[test]
fn a_refused_value_keeps_the_editor_on_its_cell() {
    for standalone in [false, true] {
        let (mut h, key) = shown(data(4), standalone);
        let depth = h.state().session.undo_depth();
        let mark = h.state().session.notice_mark();
        edit(&mut h, key, 0, 2);
        type_text(&mut h, "x");
        shift_tab(&mut h);
        assert_eq!(editing(&h, key), cell(0, 2, "1x"));
        assert_eq!(h.state().session.notices_since(mark).len(), 1);
        // It takes the typing again, and Escape leaves it.
        type_text(&mut h, "y");
        assert_eq!(editing(&h, key), cell(0, 2, "1xy"));
        press(&mut h, Key::Escape);
        assert_eq!(editing(&h, key), None);
        assert_eq!((values(&h, key, 0)[2].as_str(), h.state().session.undo_depth()), ("1", depth));
    }

    let (mut h, key) = shown(data(4), false);
    h.state_mut().run("edit.enable", json!({"on": false})).unwrap();
    let mark = h.state().session.notice_mark();
    edit(&mut h, key, 0, 0);
    type_text(&mut h, "x");
    press(&mut h, Key::Tab);
    assert_eq!(editing(&h, key), cell(0, 0, "Alphax"));
    assert!(h.state().session.notices_since(mark).iter().any(|n| n.text.contains("editing is turned off")));
    assert_eq!(values(&h, key, 0)[0], "Alpha");
}

/// What is typed right after a refused Tab goes into the editor that stays, however it arrives.
#[test]
fn what_is_typed_right_after_a_refused_tab_stays_with_the_cell() {
    for at_once in [true, false] {
        let (mut h, key) = shown(data(4), false);
        edit(&mut h, key, 0, 2);
        send(&mut h, vec![Event::Text("x".into()), pressed(Key::Tab, Modifiers::NONE), Event::Text("y".into())], at_once);
        assert_eq!(editing(&h, key), cell(0, 2, "1xy"), "at once: {at_once}");
        press(&mut h, Key::Escape);
        edit(&mut h, key, 0, 2);
        send(&mut h, vec![Event::Text("x".into()), pressed(Key::Tab, Modifiers::NONE), pressed(Key::Escape, Modifiers::NONE)], at_once);
        assert_eq!(editing(&h, key), None, "at once: {at_once}");
        assert_eq!(values(&h, key, 0)[2], "1");
    }
}

/// Sorted by the column just typed in, the row moves and the editor goes with it, scrolled to.
#[test]
fn the_editor_goes_with_a_row_the_value_re_sorts() {
    let (mut h, key) = shown(data(60), false);
    h.state_mut().table.sort = Some((2, true));
    h.run_steps(2);
    let fid = dataset(&h, key).features.row(0).unwrap().id();
    edit(&mut h, key, 0, 2);
    type_text(&mut h, "000");
    shift_tab(&mut h);
    assert_eq!(h.state().table.editing.as_ref().map(|e| (e.fid, e.col)), Some((fid, 1)));
    type_text(&mut h, "moved along");
    press(&mut h, Key::Enter);
    assert_eq!(values(&h, key, 0), ["Alpha", "moved along", "1000"]);
    assert!(h.query_by_label("moved along").is_some(), "its row, now last, was scrolled to");
}

/// A value that leaves the row out of the filter ends the editing.
#[test]
fn tab_ends_when_the_filter_now_hides_the_row() {
    let (mut h, key) = shown(data(4), false);
    h.state_mut().table.views.entry(key).or_default().filter = "Alpha".into();
    h.run_steps(2);
    edit(&mut h, key, 0, 0);
    h.event(pressed(Key::A, Modifiers::COMMAND));
    type_text(&mut h, "Zulu");
    // The note still says Alpha: the row stays until that goes too.
    press(&mut h, Key::Tab);
    assert_eq!(editing(&h, key), cell(0, 1, "note Alpha"));
    type_text(&mut h, "gone");
    press(&mut h, Key::Tab);
    assert_eq!(editing(&h, key), None);
    assert_eq!(values(&h, key, 0), ["Zulu", "gone", "1"]);
}

/// A column off to the side is scrolled to.
#[test]
fn tab_scrolls_to_a_column_out_of_sight() {
    let fields: Vec<Field> = (0..30).map(|i| Field::new(format!("f{i}"), FieldType::Text)).collect();
    let mut ds = Dataset::new("Wide", GeometryType::None, fields);
    ds.push(None, (0..30).map(|i| V::Text(format!("v{i}"))).collect());
    let (mut h, key) = shown(ds, false);
    edit(&mut h, key, 0, 0);
    for _ in 0..20 {
        press(&mut h, Key::Tab);
    }
    assert_eq!(editing(&h, key), cell(0, 20, "v20"));
    let focused = h.ctx.memory(|m| m.focused()).expect("the editor has the focus");
    let at = h.ctx.read_response(focused).expect("the editor was drawn");
    let clip = at.interact_rect;
    assert!(clip.width() > 50.0 && clip.right() <= 1200.0, "{:?} {:?}", at.rect, clip);
}

/// The same in the table's own window, drawn inside the app as the browser does.
#[test]
fn tab_works_in_the_tables_own_window() {
    let (mut h, key) = shown(data(4), false);
    h.state_mut().run("ui.table.window", json!({"detached": true})).unwrap();
    h.run_steps(6);
    edit(&mut h, key, 0, 0);
    type_text(&mut h, " one");
    press(&mut h, Key::Tab);
    type_text(&mut h, "two");
    press(&mut h, Key::Enter);
    assert_eq!(values(&h, key, 0), ["Alpha one", "two", "1"]);
}

/// Tab or Shift+Tab pressed in the first frame after Enter opens a cell is the editor's already.
#[test]
fn tab_right_after_enter_opens_the_cell_is_not_lost() {
    for (modifiers, next) in [(Modifiers::NONE, (2, "1")), (Modifiers::SHIFT, (0, "Alpha"))] {
        let (mut h, key) = shown(data(4), false);
        h.get_by_label("Alpha").click();
        h.run_steps(3);
        press(&mut h, Key::ArrowRight);
        // Pressed (the cell opens) and let go (its box is drawn and takes the focus).
        h.key_press(Key::Enter);
        h.step();
        assert_eq!(editing(&h, key), cell(0, 1, "note Alpha"));
        send(&mut h, vec![Event::Text(" one".into()), pressed(Key::Tab, modifiers)], true);
        assert_eq!(values(&h, key, 0)[1], "note Alpha one");
        assert_eq!(editing(&h, key), cell(0, next.0, next.1), "{modifiers:?}");
    }
}

/// Held, Tab goes on cell by cell to the end of the row.
#[test]
fn tabs_in_one_frame_go_on_to_the_end_of_the_row() {
    let (mut h, key) = shown(data(4), false);
    let depth = h.state().session.undo_depth();
    edit(&mut h, key, 0, 0);
    send(&mut h, vec![pressed(Key::Tab, Modifiers::NONE); 5], true);
    h.run_steps(8);
    assert_eq!(editing(&h, key), None);
    assert_eq!((values(&h, key, 0), h.state().session.undo_depth()), (vec!["Alpha".into(), "note Alpha".into(), "1".into()], depth));
}

/// With no cell being edited, Tab still moves the keyboard focus.
#[test]
fn tab_elsewhere_still_moves_the_focus() {
    let (mut h, key) = shown(data(4), false);
    press(&mut h, Key::Tab);
    let first = h.ctx.memory(|m| m.focused()).expect("something has the focus");
    press(&mut h, Key::Tab);
    assert_ne!(h.ctx.memory(|m| m.focused()), Some(first));
    assert_eq!(editing(&h, key), None);
}

#[cfg(not(target_arch = "wasm32"))]
mod saved_in_the_background {
    use super::*;

    fn land(h: &mut Window) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while crate::readjob::busy(h.state()) {
            assert!(std::time::Instant::now() < end, "the writes never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for background write completion
            h.step();
        }
        h.run_steps(4);
    }

    fn queue(h: &mut Window, command: &str, p: serde_json::Value) {
        h.state_mut().run_by_user(command, p).unwrap();
    }

    /// Writes that fail, changing nothing: the table has an edit under way frames on.
    fn queue_failing(h: &mut Window, id: u32) {
        for _ in 0..50 {
            queue(h, "edit.setValue", json!({"table": id, "row": 99, "field": "Rank", "value": "0"}));
        }
    }

    /// Opens the editor without running frames, which would land the writes queued.
    fn edit_now(h: &mut Window, key: ViewKey, row: usize, col: usize) {
        let ds = dataset(h, key);
        let (fid, text) = (ds.features.row(row).unwrap().id(), ds.value(row, col).to_string());
        let fields = ds.fields.clone();
        let ViewKey::Table(id) = key else { panic!() };
        let instance = Some(h.state().session.project.table(id).unwrap().instance_id());
        h.state_mut().table.editing = Some(CellEdit::new(key, fid, col, text, &fields, instance));
        h.step();
    }

    /// A value typed while the last is still being saved isn't written by a row number that may
    /// be stale by then: said, and Tab stays on the cell with it, to be entered once it is.
    #[test]
    fn tab_stays_while_the_last_value_is_still_being_saved() {
        let (mut h, key) = shown(data(4), true);
        let ViewKey::Table(id) = key else { panic!() };
        h.state_mut().reads_off_frame = true;
        queue_failing(&mut h, id);
        edit_now(&mut h, key, 0, 0);
        h.input_mut().events.extend([Event::Text(" one".into()), pressed(Key::Tab, Modifiers::NONE)]);
        h.step();
        assert_eq!(h.state().table.editing.as_ref().map(|e| (e.col, e.text.as_str())), Some((0, "Alpha one")));
        assert!(h.state().session.notices.iter().any(|n| n.text.contains("wasn't written")));
        land(&mut h);
        assert_eq!(values(&h, key, 0)[0], "Alpha");
        press(&mut h, Key::Enter);
        land(&mut h);
        assert_eq!(values(&h, key, 0)[0], "Alpha one");
    }

    /// A value saved after the next cell has opened can re-sort its row away: the editor goes
    /// with it, scrolled to, and what is typed there lands in the same record.
    #[test]
    fn the_editor_follows_its_row_when_a_background_save_re_sorts_it() {
        let (mut h, key) = shown(data(60), true);
        let ViewKey::Table(id) = key else { panic!() };
        h.state_mut().table.sort = Some((2, true));
        h.state_mut().reads_off_frame = true;
        h.run_steps(2);
        let fid = dataset(&h, key).features.row(0).unwrap().id();
        // Writes ahead, so the editor is open on the row before the value that moves it lands.
        queue_failing(&mut h, id);
        queue(&mut h, "edit.setValue", json!({"table": id, "row": 0, "field": "Rank", "value": "1000"}));
        // Tab past an unchanged value writes nothing, and makes the next cell the current one.
        edit_now(&mut h, key, 0, 0);
        h.input_mut().events.push(pressed(Key::Tab, Modifiers::NONE));
        h.step();
        h.step();
        assert_eq!(h.state().table.editing.as_ref().map(|e| (e.fid, e.col)), Some((fid, 1)));
        assert_eq!(values(&h, key, 0)[2], "1", "not saved yet");
        land(&mut h);
        assert_eq!(values(&h, key, 0)[2], "1000");
        assert_eq!(h.state().table.editing.as_ref().map(|e| (e.fid, e.col)), Some((fid, 1)), "still editing");
        h.event(pressed(Key::A, Modifiers::COMMAND));
        type_text(&mut h, "moved along");
        press(&mut h, Key::Enter);
        land(&mut h);
        assert_eq!(values(&h, key, 0), ["Alpha", "moved along", "1000"]);
    }

    /// While a Delete is still to land, row numbers would name other records: the value isn't
    /// written, and Tab stays on the cell with it.
    #[test]
    fn tab_stays_when_a_delete_is_still_being_made() {
        let (mut h, key) = shown(data(4), true);
        let ViewKey::Table(id) = key else { panic!() };
        h.state_mut().reads_off_frame = true;
        // Writes ahead of the Delete that fail, leaving the rows as they are, as a Delete
        // waiting on changed rows is refused. They keep it in the queue past the typing.
        for _ in 0..50 {
            queue(&mut h, "edit.setValue", json!({"table": id, "row": 99, "field": "Rank", "value": "0"}));
        }
        queue(&mut h, "edit.delete", json!({"table": id, "rows": [1]}));
        edit_now(&mut h, key, 2, 0);
        h.input_mut().events.extend([Event::Text(" typed".into()), pressed(Key::Tab, Modifiers::NONE)]);
        h.step();
        assert_eq!(h.state().table.editing.as_ref().map(|e| (e.col, e.text.as_str())), Some((0, "Charlie typed")));
        assert!(h.state().session.notices.iter().any(|n| n.text.contains("wasn't written")));
        land(&mut h);
        let ds = dataset(&h, key);
        assert_eq!((0..ds.features.len()).map(|r| ds.value(r, 0).to_string()).collect::<Vec<_>>(), ["Alpha", "Charlie", "Delta"]);
    }
}
