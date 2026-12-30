//! The pane in use: the part of the window the user last pressed, dragged or scrolled in. A few
//! keys mean different things in different panes (Delete removes a layer in the Layers pane and
//! features on the map), and [`crate::chrome::shortcuts`] routes them by it (#2945).
//!
//! Hovering doesn't count. A dialog over the panes is none of them, and a menu or a pop-up leaves
//! the pane it was opened from in use.

use egui::{Key, LayerId, Modifiers, Order, PointerButton, Pos2, Rect};
use serde_json::Value;

use crate::keymap::Chord;
use crate::{LeftPane, RustGisApp};

/// A part of the window a key can act on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pane {
    /// The map, layout or Model Designer canvas in view. Also before anything was pressed, and in a
    /// shell that draws its own interface: the keys act as they do on the map.
    #[default]
    View,
    /// The tabs of the maps and layouts, above the view.
    Tabs,
    /// The layer list (the Layers pane, under its title).
    Layers,
    /// The attribute table.
    Table,
    /// The open layout in a window of its own: in the browser, the window inside the app.
    Layout,
    /// The rest: the ribbon, the status bar, any other pane.
    Other,
}

/// A key that went down on this frame, or a held key's repeat, and the pane it belongs to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyPress {
    pub key: Key,
    pub modifiers: Modifiers,
    /// A held key's repeat, not a press.
    pub repeat: bool,
    /// A press's is the pane in use as it went down: a press or a wheel turn later on the frame
    /// doesn't change whose key it was. A repeat's is the pane its key went down in, even when the
    /// key is let go later on the frame.
    pub pane: Pane,
    /// Whether a click was under way: a mouse button was down as the frame began, or went down or
    /// up earlier on it. The panes take a click only as they are drawn, after the keys are read.
    pub after_click: bool,
}

/// A key's command kept until the frame's panes and dialogs are drawn
/// ([`crate::chrome::late_keys`]).
pub struct Late {
    pub id: String,
    pub params: Value,
    /// The pane in use as the key went down.
    pub pane: Pane,
    /// The shortcut pressed, or `None` for a key that is no shortcut (Backspace).
    pub chord: Option<Chord>,
}

/// Which pane is in use, and where the panes were drawn.
#[derive(Default)]
pub struct InUse {
    pane: Pane,
    /// Where each pane was drawn on the last frame, and on which layer, in drawing order: a pane
    /// drawn inside another comes after it.
    drawn: Vec<(Pane, Rect, LayerId)>,
    /// The project the pane was pressed in ([`rustgis_engine::Session::opened`]).
    project: u64,
    /// Where the pointer was when the last frame ended.
    pointer: Option<Pos2>,
    /// The mouse buttons that are down by this frame's events, a bit each (a finger is the first).
    down: u8,
    /// Whether a click was under way at some point of this frame: a button was down as it began,
    /// or went down or up on it.
    clicking: bool,
    /// This frame's key presses and repeats, in order, each with whether a consumer has taken it
    /// ([`take_keys`]). The repeats of a key held from a pane since closed aren't among them:
    /// [`follow`] drops them from the frame's events.
    keys: Vec<(KeyPress, std::cell::Cell<bool>)>,
    /// The keys held from a pane that has closed since, or from a table since replaced, or from
    /// another project: no pane is given their repeats until they are let go.
    orphaned: Vec<Key>,
    /// The table shown on the last frame (a layer's, a standalone table's).
    table: (Option<u32>, Option<u32>),
    /// The keys that are down, each with the pane that was in use as it went down: a held key's
    /// repeats are that pane's.
    held: Vec<(Key, Pane)>,
    /// This frame's Copy, Cut and Paste, in order: the pane in use as each came, and whether a
    /// click was under way (as [`KeyPress`] says of a key).
    clipboard: Vec<(Pane, bool)>,
    /// This frame's keys kept until its panes are drawn, and the dialogs that were up as they
    /// were pressed (a number that differs when they do).
    late: Vec<Late>,
    late_dialogs: u64,
}

impl InUse {
    /// Records where `pane` is drawn this frame, and on which layer (`Ui::layer_id`).
    pub fn drawn(&mut self, pane: Pane, layer: LayerId, rect: Rect) {
        self.drawn.push((pane, rect, layer));
    }

    /// Where the view (the map, a layout or Model Designer) is drawn this frame, once it is.
    pub(crate) fn view(&self) -> Option<Rect> {
        self.drawn.iter().find(|(pane, ..)| *pane == Pane::View).map(|(_, rect, _)| *rect)
    }
}

/// A mouse button's bit in [`InUse::down`].
fn bit(button: PointerButton) -> u8 {
    match button {
        PointerButton::Primary => 1,
        PointerButton::Secondary => 2,
        PointerButton::Middle => 4,
        PointerButton::Extra1 => 8,
        PointerButton::Extra2 => 16,
    }
}

/// Takes this frame's presses and scrolling: the pane under the pointer at each is the one in use
/// from there on, for the keys that follow it on the frame too. Called once a frame, before the
/// keys are read and the panes are drawn.
pub fn follow(app: &mut RustGisApp, ctx: &egui::Context) {
    let drawn = std::mem::take(&mut app.ui.in_use.drawn);
    let layout_out = crate::layoutview::detached(app) && app.session.active_layout.is_some();
    let table = (app.session.table_layer, app.session.table_standalone);
    // Only the docked table is behind the points: one in a window of its own (a system window's keys are its own, and the browser's
    // embedded one is drawn apart from the dock) keeps its keys.
    let points_front = crate::table::points_in_front(app) && !app.table.window.out;
    let in_use = &mut app.ui.in_use;
    // Another project is nothing the user has worked in yet: Delete must not remove a layer of it
    // because the last project's layer list was in use.
    let another_project = in_use.project != app.session.opened;
    if another_project {
        in_use.project = app.session.opened;
        in_use.pane = Pane::default();
    }
    let table_replaced = std::mem::replace(&mut in_use.table, table) != table;
    // A pane closed (by a key or a command, with no press elsewhere) is no longer in use, and
    // isn't again when it is opened. Nor is one pressed where it was drawn as it closed. And no
    // pane is drawn behind the File menu's backstage, which a command can open with no press.
    let open = |pane: Pane| {
        !app.ui.backstage
            && match pane {
                Pane::Layers => app.ui.left == Some(LeftPane::Contents),
                // In a system window of its own, the table's keys are that window's.
                Pane::Table => {
                    (app.session.table_layer.is_some() || app.session.table_standalone.is_some())
                        && !(app.table.window.out && !ctx.embed_viewports())
                        // Behind the control points it takes no keys: Delete would act on rows nobody sees (#6340).
                        && !points_front
                }
                // Only in the browser's window inside the app: a system window takes its own keys.
                Pane::Layout => layout_out && ctx.embed_viewports(),
                _ => true,
            }
    };
    if !open(in_use.pane) {
        in_use.pane = Pane::Other;
    }
    // A key held from a pane that closed (or from a table since replaced, or from another project)
    // has its repeats given to no pane until it is let go. "The rest" never closes: behind the
    // File menu's backstage, a dialog's text field keeps the repeats of a key held there.
    let gone = |held: Pane| another_project || (held != Pane::Other && !open(held)) || (table_replaced && held == Pane::Table);
    let orphaned: Vec<Key> = in_use.held.iter().filter(|(_, held)| gone(*held)).map(|(key, _)| *key).collect();
    for key in orphaned {
        if !in_use.orphaned.contains(&key) {
            in_use.orphaned.push(key);
        }
    }
    // Where the pointer was at each press, wheel turn and zoom (not where it is by the end of the
    // frame), and for each key how many of them came before it.
    let mut pointer = in_use.pointer;
    let mut down = in_use.down;
    let mut clicked = down != 0;
    let mut worked: Vec<Pos2> = Vec::new();
    // Each key going down or repeating (with its modifiers, whether it repeats, how many of them
    // came before and whether a click was under way) or up (`None`), in order.
    let mut keys: Vec<(Key, Option<(Modifiers, bool, usize, bool)>)> = Vec::new();
    // Each Copy, Cut and Paste: how many of them came before it, and whether a click was under way.
    let mut clips: Vec<(usize, bool)> = Vec::new();
    ctx.input(|i| {
        for e in &i.events {
            match e {
                egui::Event::PointerMoved(pos) => pointer = Some(*pos),
                egui::Event::PointerButton { pos, button, pressed, .. } => {
                    pointer = Some(*pos);
                    clicked = true;
                    if *pressed {
                        down |= bit(*button);
                        worked.push(*pos);
                    } else {
                        down &= !bit(*button);
                    }
                }
                egui::Event::MouseWheel { .. } | egui::Event::Zoom(_) => worked.extend(pointer),
                egui::Event::PointerGone => pointer = None,
                // The system took the touch away, or the window lost the keyboard (a release
                // elsewhere isn't told): no release will come.
                egui::Event::Touch { phase: egui::TouchPhase::Cancel, .. } | egui::Event::WindowFocused(false) => down = 0,
                egui::Event::Key { key, pressed: true, repeat, modifiers, .. } => {
                    keys.push((*key, Some((*modifiers, *repeat, worked.len(), clicked))));
                }
                egui::Event::Key { key, pressed: false, .. } => keys.push((*key, None)),
                egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_) => clips.push((worked.len(), clicked)),
                _ => {}
            }
        }
    });
    in_use.pointer = pointer;
    in_use.down = down;
    in_use.clicking = clicked;
    // The pane after each of them, in turn.
    let modal = ctx.memory(|m| m.top_modal_layer());
    let mut panes = vec![in_use.pane];
    for at in worked {
        // What floats there over the window's own layer (a dialog, a menu, a pop-up), if anything.
        let over = ctx.layer_id_at(at);
        let hit = drawn
            .iter()
            .rev()
            .find(|(pane, rect, layer)| open(*pane) && rect.contains(at) && over.is_none_or(|o| o == *layer))
            .map(|(pane, ..)| *pane);
        let before = panes.last().copied().unwrap_or_default();
        panes.push(match hit {
            Some(pane) => pane,
            // A modal dialog (Command Search), wherever in the window the press lands.
            None if over.is_some() && over == modal => Pane::Other,
            // A menu or a pop-up that no pane says is its own: the pane it was opened from stays.
            None if over.is_some_and(|o| matches!(o.order, Order::Foreground | Order::Tooltip | Order::Debug)) => before,
            None => Pane::Other,
        });
    }
    in_use.pane = panes.last().copied().unwrap_or_default();
    in_use.clipboard =
        clips.into_iter().map(|(worked, after_click)| (panes.get(worked).copied().unwrap_or(in_use.pane), after_click)).collect();
    // Each key's pane, once, in the order they came: a repeat takes its key's before a release
    // later on the frame forgets it.
    in_use.keys.clear();
    // For each key going down or repeating, in order, whether it is a repeat of a key held from a
    // pane since closed.
    let mut dropped: Vec<bool> = Vec::new();
    for (key, pressed) in keys {
        let Some((modifiers, repeat, worked, after_click)) = pressed else {
            in_use.held.retain(|(held, _)| *held != key);
            in_use.orphaned.retain(|orphan| *orphan != key);
            continue;
        };
        let orphan = repeat && in_use.orphaned.contains(&key);
        dropped.push(orphan);
        if orphan {
            continue;
        }
        if !repeat {
            in_use.orphaned.retain(|orphan| *orphan != key);
        }
        let now = panes.get(worked).copied().unwrap_or(in_use.pane);
        let held = in_use.held.iter().find(|(held, _)| *held == key).map(|(_, pane)| *pane);
        let pane = match held {
            Some(pane) if repeat => pane,
            _ => {
                in_use.held.retain(|(held, _)| *held != key);
                in_use.held.push((key, now));
                now
            }
        };
        in_use.keys.push((KeyPress { key, modifiers, repeat, pane, after_click }, Default::default()));
    }
    // A repeat of a key held from a pane since closed goes to no pane: its key event leaves the
    // frame's events before the app's consumers and egui's widgets read them, Command Search's
    // arrows and a text field focused since too (pressed again, the key is theirs). Releases stay,
    // and so does the text a held letter types. A key held in a dialog's field is dropped only
    // once another project opens: "the rest" never closes.
    if dropped.contains(&true) {
        ctx.input_mut(|i| {
            let mut repeats = dropped.into_iter();
            i.events.retain(|e| {
                let egui::Event::Key { pressed: true, .. } = e else { return true };
                !repeats.next().unwrap_or(false)
            });
        });
    }
}

/// The pane in use.
pub fn pane(app: &RustGisApp) -> Pane {
    app.ui.in_use.pane
}

/// Puts `pane` in use, as a press in it does.
#[cfg(test)]
pub(crate) fn use_for_tests(app: &mut RustGisApp, pane: Pane) {
    app.ui.in_use.pane = pane;
}

/// A turn of the mouse wheel, for tests.
#[cfg(test)]
pub(crate) fn wheel_for_tests() -> egui::Event {
    egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, 1.0),
        modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    }
}

/// Whether a mouse button or a finger is down, by this frame's events.
pub fn down(app: &RustGisApp) -> bool {
    app.ui.in_use.down != 0
}

/// Whether a click was under way at some point of this frame.
pub fn clicking(app: &RustGisApp) -> bool {
    app.ui.in_use.clicking
}

/// The pane that was in use as `key`, still down, was pressed.
pub fn held_in(app: &RustGisApp, key: Key) -> Option<Pane> {
    app.ui.in_use.held.iter().find(|(held, _)| *held == key).map(|(_, pane)| *pane)
}

/// Drops repeats of `key` until it is released or pressed again (for example, when Escape closes a
/// popup so holding the key does not trigger a second Escape action on the next frame).
pub fn drop_repeats(app: &mut RustGisApp, key: Key) {
    if !app.ui.in_use.orphaned.contains(&key) {
        app.ui.in_use.orphaned.push(key);
    }
}

/// Takes from `events` the key presses and repeats that `take` wants, given each with the pane it
/// belongs to, and gives them back in order. In a window of its own (`window`), every key is that
/// window's pane's; otherwise each is matched to its own of this frame's keys ([`follow`]), which
/// is marked as taken so that no later consumer is given it again. A key that came after
/// [`follow`] read them is the pane's in use now (or, repeated, the pane its key is held from).
/// Each event finds its own record as long as any other code that takes key events between
/// [`follow`] and the consumers takes every event of that key at once (as egui's `consume_key`
/// does) or goes through this function.
pub fn take_keys(
    app: &RustGisApp,
    window: Option<Pane>,
    events: &mut Vec<egui::Event>,
    mut take: impl FnMut(&KeyPress) -> bool,
) -> Vec<KeyPress> {
    let recorded = &app.ui.in_use.keys;
    // Where the next event's own key is looked for: the events left are in the order they came,
    // whatever was taken from among them.
    let mut next = 0;
    let mut taken = Vec::new();
    events.retain(|e| {
        let egui::Event::Key { key, pressed: true, repeat, modifiers, .. } = e else { return true };
        let (key, repeat, modifiers) = (*key, *repeat, *modifiers);
        let own = window.is_none().then(|| {
            let found = recorded
                .iter()
                .enumerate()
                .skip(next)
                .find(|(_, (k, gone))| !gone.get() && k.key == key && k.repeat == repeat && k.modifiers == modifiers);
            found.map(|(at, record)| {
                next = at + 1;
                record
            })
        });
        let press = match own.flatten() {
            Some((press, ..)) => *press,
            None => {
                let pane = match window {
                    Some(pane) => pane,
                    None if repeat => held_in(app, key).unwrap_or(app.ui.in_use.pane),
                    None => app.ui.in_use.pane,
                };
                KeyPress { key, modifiers, repeat, pane, after_click: window.is_none() && app.ui.in_use.clicking }
            }
        };
        if !take(&press) {
            return true;
        }
        if let Some(Some((_, gone))) = own {
            gone.set(true);
        }
        taken.push(press);
        false
    });
    taken
}

/// The pane that was in use as this frame's `nth` Copy, Cut or Paste came, and whether a click was
/// under way then.
pub fn clipboard(app: &RustGisApp, nth: usize) -> Option<(Pane, bool)> {
    app.ui.in_use.clipboard.get(nth).copied()
}

/// Keeps this frame's keys that run after its panes are drawn ([`crate::chrome::late_keys`]),
/// with `dialogs`, a number for the dialogs that are up now.
pub fn keep_late(app: &mut RustGisApp, late: Vec<Late>, dialogs: u64) {
    app.ui.in_use.late = late;
    app.ui.in_use.late_dialogs = dialogs;
}

/// The keys kept by [`keep_late`], once, and its `dialogs`.
pub fn take_late(app: &mut RustGisApp) -> (Vec<Late>, u64) {
    (std::mem::take(&mut app.ui.in_use.late), app.ui.in_use.late_dialogs)
}

#[cfg(test)]
mod tests {
    use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, vec2};
    use egui_kittest::kittest::Queryable;
    use serde_json::{Value, json};

    use super::*;

    type Window = egui_kittest::Harness<'static, RustGisApp>;

    /// The whole app as its window runs it, so the panes say where they are and the keys are
    /// read from where a frame reads them. No right pane: a layer's name is only in the list.
    /// Frames a quarter of a second long, so two clicks on a layer are never a double-click.
    fn window(mut app: RustGisApp) -> Window {
        app.ui.right_open.clear();
        app.ui.right = None;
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

    /// Where `pane` was drawn on the last frame.
    fn rect(h: &Window, pane: Pane) -> Rect {
        h.state().ui.in_use.drawn.iter().find(|d| d.0 == pane).map(|d| d.1).unwrap()
    }

    fn button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
    }

    /// A press and release of the mouse at `pos`.
    fn press(h: &mut Window, pos: Pos2) {
        h.event(Event::PointerMoved(pos));
        h.step();
        h.event(button(pos, true));
        h.step();
        h.event(button(pos, false));
        h.run_steps(2);
    }

    /// Events that all arrive in one frame, as on a slow one (the harness otherwise gives each
    /// event a frame of its own); only that frame is run.
    fn one_frame(h: &mut Window, events: impl IntoIterator<Item = Event>) {
        h.input_mut().events.extend(events);
        h.step();
    }

    /// [`one_frame`], and the frames after it in which what it started ends.
    fn in_one_frame(h: &mut Window, events: impl IntoIterator<Item = Event>) {
        one_frame(h, events);
        h.run_steps(2);
    }

    /// The Delete key going down, or up.
    fn delete(pressed: bool) -> Event {
        Event::Key { key: Key::Delete, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE }
    }

    use super::wheel_for_tests as wheel;

    /// A key pressed and let go.
    fn key(h: &mut Window, key: Key) {
        h.key_press(key);
        h.run_steps(2);
    }

    fn layer_names(h: &Window) -> Vec<String> {
        h.state().session.map().layers.iter().map(|l| l.name.clone()).collect()
    }

    fn cities(h: &Window) -> (usize, usize) {
        let l = h.state().session.map().layer_by_name("Cities").unwrap();
        (l.dataset.features.len(), l.selection.len())
    }

    /// Whether a notice with exactly this text shows.
    fn says(h: &Window, text: &str) -> bool {
        h.state().map.toasts.iter().any(|t| t.text == text)
    }

    /// Each key's pane, by event: a press is the pane in use as it goes down, a repeat the pane its
    /// key went down in (across frames, and before a release later on the frame), and taking an
    /// event takes its pane with it.
    #[test]
    fn each_key_event_has_the_pane_it_went_down_in() {
        let mut h = window(RustGisApp::with_sample());
        let (layers, map) = (rect(&h, Pane::Layers).center(), rect(&h, Pane::View).center());
        let k = |key, pressed, repeat| Event::Key { key, physical_key: None, pressed, repeat, modifiers: Modifiers::NONE };
        let (a, b) = (Key::F13, Key::F14);
        let owners = |h: &Window| h.state().ui.in_use.keys.iter().map(|(k, ..)| (k.key, k.repeat, k.pane)).collect::<Vec<_>>();
        one_frame(
            &mut h,
            [
                Event::PointerMoved(layers),
                wheel(),
                k(a, true, false),
                Event::PointerMoved(map),
                wheel(),
                k(b, true, false),
                k(a, true, true),
                k(a, false, false),
            ],
        );
        assert_eq!(owners(&h), [(a, false, Pane::Layers), (b, false, Pane::View), (a, true, Pane::Layers)]);
        let second = [k(b, true, true), Event::PointerMoved(layers), wheel(), k(b, true, true), k(b, false, false), k(b, true, false)];
        one_frame(&mut h, second.clone());
        assert_eq!(owners(&h), [(b, true, Pane::View), (b, true, Pane::View), (b, false, Pane::Layers)]);
        // Taken by the frame's consumers: the press first, then the rest, each with its own pane.
        let mut events: Vec<Event> = second.into_iter().collect();
        let taken = take_keys(h.state(), None, &mut events, |k| !k.repeat);
        assert_eq!(taken.iter().map(|k| (k.repeat, k.pane)).collect::<Vec<_>>(), [(false, Pane::Layers)]);
        let taken = take_keys(h.state(), None, &mut events, |_| true);
        assert_eq!(taken.iter().map(|k| (k.repeat, k.pane)).collect::<Vec<_>>(), [(true, Pane::View), (true, Pane::View)]);
        // Nothing taken is given again: a key no event of the frame matches is the pane's in use.
        use_for_tests(h.state_mut(), Pane::Other);
        let mut again = vec![k(b, true, false)];
        let taken = take_keys(h.state(), None, &mut again, |_| true);
        assert_eq!(taken.first().map(|k| k.pane), Some(Pane::Other));
        // Behind the File menu's backstage, a key held there keeps its repeats.
        h.state_mut().ui.backstage = true;
        one_frame(&mut h, [k(a, true, false)]);
        one_frame(&mut h, [k(a, true, true), k(a, false, false)]);
        let kept = h.state().ui.in_use.keys.iter().map(|(k, _)| (k.key, k.repeat)).collect::<Vec<_>>();
        assert_eq!(kept, [(a, true)]);
        h.state_mut().ui.backstage = false;
        // In a window of its own, every key is its pane's.
        let mut window_keys = vec![k(a, true, false)];
        assert_eq!(take_keys(h.state(), Some(Pane::Layout), &mut window_keys, |_| true).first().map(|k| k.pane), Some(Pane::Layout));
    }

    /// The dialogs with no box to type in open with their button focused, so Backspace and Delete
    /// aren't the layer list's behind them (#6053). Enter runs the dialog, and a refused run
    /// leaves the button the focus.
    #[test]
    fn export_features_takes_the_keys_from_the_layer_list() {
        let mut app = RustGisApp::with_sample();
        app.session.project.add_table(rustgis_data::Dataset::new("T", rustgis_data::GeometryType::None, vec![]));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.gpkg");
        app.run("share.exportLayer", json!({"layer": "Lakes", "path": path})).unwrap();
        app.run("gpkg.addLayer", json!({"path": path})).unwrap();
        let mut h = window(app);
        let before = layer_names(&h);
        let dialogs = [
            ("ui.exportLayer", json!({})),
            ("ui.exportTable", json!({})),
            ("ui.dialog", json!({"name": "gpkgSave"})),
            ("ui.dialog", json!({"name": "gpkgDiscard"})),
        ];
        for (dialog, params) in dialogs {
            for delete in [Key::Delete, Key::Backspace] {
                h.get_by_label("Cities").click();
                h.run_steps(2);
                assert_eq!(pane(h.state()), Pane::Layers);
                h.state_mut().run(dialog, params.clone()).unwrap();
                h.run_steps(3);
                assert!(h.state().dialogs.open.is_some(), "{dialog} {params}");
                key(&mut h, delete);
                assert_eq!(layer_names(&h), before, "{dialog} {params}, {delete:?}");
                key(&mut h, Key::Escape);
                assert_eq!(h.state().dialogs.open, None, "{dialog} {params}: Escape still cancels");
            }
        }
        // Export Features refused, its layer gone: Enter pressed the button, which keeps the focus.
        h.get_by_label("Cities").click();
        h.run_steps(2);
        h.state_mut().run("ui.exportLayer", json!({})).unwrap();
        h.run_steps(3);
        h.state_mut().run("layer.remove", json!({"layer": "Cities"})).unwrap();
        h.run_steps(2);
        let left = layer_names(&h);
        key(&mut h, Key::Enter);
        assert!(h.state().dialogs.error.is_some(), "Enter ran the export");
        key(&mut h, Key::Delete);
        assert_eq!((h.state().dialogs.open, layer_names(&h)), (Some("exportLayer"), left));
        // Into a table of an existing GeoPackage there is a box: a refused export leaves it the
        // focus, to correct the name in.
        h.state_mut().dialogs.mode = "gpkg";
        h.state_mut().dialogs.gpkg_mode = "addTable";
        h.run_steps(3);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Table").click();
        h.run_steps(2);
        key(&mut h, Key::Enter);
        assert!(h.state().dialogs.error.is_some());
        let typed = h.state().dialogs.text.clone();
        h.event(Event::Text("x".into()));
        h.run_steps(2);
        assert_ne!(h.state().dialogs.text, typed, "typing goes on in the table name");
    }

    /// Features selected, then a layer clicked in the list: Delete (and Backspace) removes that
    /// layer in one Undo step and leaves the features. Once the map is scrolled, Delete is for the
    /// features again (#2945).
    #[test]
    fn delete_removes_layers_in_the_layer_list_and_features_on_the_map() {
        let mut app = RustGisApp::with_sample();
        app.run("edit.enable", json!({"on": true})).unwrap();
        app.run("select.all", json!({"layer": "Cities"})).unwrap();
        let mut h = window(app);
        let (before, all) = (layer_names(&h), cities(&h));
        assert!(all.0 > 0 && all.0 == all.1, "every city is selected: {all:?}");
        assert_eq!(pane(h.state()), Pane::View, "nothing pressed yet");

        for delete in [Key::Delete, Key::Backspace] {
            h.get_by_label("Rivers").click();
            h.run_steps(2);
            assert_eq!(pane(h.state()), Pane::Layers);
            key(&mut h, delete);
            assert!(!layer_names(&h).contains(&"Rivers".to_string()), "{delete:?} removed the layer clicked");
            assert_eq!(layer_names(&h).len(), before.len() - 1, "and only that one");
            assert_eq!(cities(&h), all, "the selected features stay");
            h.state_mut().run("edit.undo", Value::Null).unwrap();
            h.run_steps(2);
            assert_eq!(layer_names(&h), before, "one Undo brings the layer back");
        }

        // The key held: its repeats remove nothing more, though the next layer is now the active
        // one. Shift+Backspace is another key.
        h.get_by_label("Rivers").click();
        h.run_steps(2);
        h.key_down(Key::Delete);
        h.run_steps(2);
        assert_eq!(layer_names(&h).len(), before.len() - 1);
        // Down again with no release between: a repeat, as a held key sends.
        h.key_down(Key::Delete);
        h.run_steps(2);
        // Still held, and the wheel turned over the map: the key stays the layer list's, and its
        // repeats don't reach the map's selected features.
        let map = rect(&h, Pane::View).center();
        in_one_frame(&mut h, [Event::PointerMoved(map), wheel()]);
        h.key_down(Key::Delete);
        h.run_steps(2);
        assert_eq!(cities(&h), all, "a key held since the layer list was in use deletes no features");
        h.key_up(Key::Delete);
        h.get_by_label("Cities").click();
        h.run_steps(2);
        h.key_press_modifiers(Modifiers::SHIFT, Key::Backspace);
        h.run_steps(2);
        assert_eq!(layer_names(&h).len(), before.len() - 1, "one press removes one layer: {:?}", layer_names(&h));
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        h.run_steps(2);

        // A click and Delete in one frame: the key waits for the click, and removes the layer it
        // picked, not the one picked before.
        h.get_by_label("Cities").click();
        h.run_steps(2);
        let rivers = h.get_by_label("Rivers").rect().center();
        let only_rivers_went = |h: &mut Window, when: &str| {
            assert!(
                !layer_names(h).contains(&"Rivers".to_string()) && layer_names(h).len() == before.len() - 1,
                "{when}: {:?}",
                layer_names(h)
            );
            assert_eq!(cities(h), all, "{when}: the selected features stay");
            h.state_mut().run("edit.undo", Value::Null).unwrap();
            h.run_steps(2);
            assert_eq!(layer_names(h), before);
            h.get_by_label("Cities").click();
            h.run_steps(2);
        };
        let click_and_delete = [Event::PointerMoved(rivers), button(rivers, true), button(rivers, false), delete(true), delete(false)];
        in_one_frame(&mut h, click_and_delete.clone());
        only_rivers_went(&mut h, "clicked and pressed in one frame");
        // Another layer clicked on the very next frame: the key was for the first click.
        let cities_row = h.get_by_label("Cities").rect().center();
        one_frame(&mut h, click_and_delete);
        in_one_frame(&mut h, [Event::PointerMoved(cities_row), button(cities_row, true), button(cities_row, false)]);
        only_rivers_went(&mut h, "another layer clicked on the next frame");
        // The key first, then the click, in one frame: the key was for the layer picked before.
        in_one_frame(&mut h, [delete(true), delete(false), Event::PointerMoved(rivers), button(rivers, true), button(rivers, false)]);
        assert!(!layer_names(&h).contains(&"Cities".to_string()) && layer_names(&h).len() == before.len() - 1, "{:?}", layer_names(&h));
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        h.run_steps(2);
        h.get_by_label("Cities").click();
        h.run_steps(2);
        // The button still down when the key comes: what the click picks isn't known yet, so the
        // key is dropped, and nothing goes once the button is let go either.
        one_frame(&mut h, [Event::PointerMoved(rivers), button(rivers, true)]);
        // Another button pressed and let go meanwhile leaves the first one down.
        let middle = |pressed| Event::PointerButton { pos: rivers, button: PointerButton::Middle, pressed, modifiers: Modifiers::NONE };
        one_frame(&mut h, [middle(true), middle(false)]);
        in_one_frame(&mut h, [delete(true), delete(false)]);
        assert_eq!(layer_names(&h), before, "nothing is removed while the button is down");
        h.event(button(rivers, false));
        h.run_steps(3);
        assert_eq!(layer_names(&h), before, "nor once it is let go");
        // A touch the system took away: no release comes, and the keys run as before.
        let cancel = Event::Touch {
            device_id: egui::TouchDeviceId(0),
            id: egui::TouchId(0),
            phase: egui::TouchPhase::Cancel,
            pos: rivers,
            force: None,
        };
        in_one_frame(&mut h, [Event::PointerMoved(rivers), button(rivers, true), cancel, Event::PointerGone]);
        key(&mut h, Key::Delete);
        assert_eq!(layer_names(&h).len(), before.len() - 1, "the key runs though no release came: {:?}", layer_names(&h));
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        h.run_steps(2);
        h.get_by_label("Cities").click();
        h.run_steps(2);
        // A click that puts the cursor in the filter box: the key that came with it is the box's.
        let filter = rect(&h, Pane::Layers).center_top() + vec2(0.0, 20.0);
        in_one_frame(&mut h, [Event::PointerMoved(filter), button(filter, true), button(filter, false), delete(true), delete(false)]);
        assert!(h.ctx.egui_wants_keyboard_input(), "the click is in the filter box");
        assert_eq!(layer_names(&h), before, "Delete in a text field removes no layer");
        h.key_press(Key::Escape);
        h.run_steps(2);

        // The wheel over the map: the map is in use, with the layer list's click still the last.
        h.get_by_label("Cities").click();
        h.run_steps(2);
        let at = rect(&h, Pane::View).center();
        h.event(Event::PointerMoved(at));
        h.step();
        h.event(wheel());
        h.run_steps(2);
        assert_eq!(pane(h.state()), Pane::View);
        // Delete, then a layer clicked, in one frame: the key was pressed on the map.
        in_one_frame(&mut h, [delete(true), delete(false), Event::PointerMoved(rivers), button(rivers, true), button(rivers, false)]);
        assert_eq!(pane(h.state()), Pane::Layers);
        assert_eq!(layer_names(&h), before, "Delete on the map removes no layer");
        assert_eq!(cities(&h), (0, 0), "it deletes the selected features");
    }

    /// F2 renames what the pane in use shows: the map or layout on the tabs and in a layout, the
    /// active layer in the layer list and on the map.
    #[test]
    fn f2_renames_the_map_or_layout_on_its_tab_and_the_layer_elsewhere() {
        let mut app = RustGisApp::with_sample();
        app.run("layout.new", json!({"name": "Sheet"})).unwrap();
        app.run("layout.close", Value::Null).unwrap();
        let map = app.session.map().name.clone();
        let mut h = window(app);
        // What F2 opens, and the name it offers; the dialog is closed again.
        let f2 = |h: &mut Window| {
            key(h, Key::F2);
            let asked = (h.state().dialogs.open, h.state().dialogs.text.clone());
            h.state_mut().dialogs.open = None;
            h.run_steps(2);
            asked
        };

        // The first tab is the map in view.
        let tabs = rect(&h, Pane::Tabs);
        press(&mut h, tabs.left_center() + vec2(40.0, 0.0));
        assert_eq!(pane(h.state()), Pane::Tabs);
        assert_eq!(f2(&mut h), (Some("renameMap"), map));

        h.state_mut().run("layout.activate", json!({"name": "Sheet"})).unwrap();
        h.run_steps(2);
        assert_eq!(f2(&mut h), (Some("renameLayout"), "Sheet".to_string()), "on the tabs, with a layout in view");
        let view = rect(&h, Pane::View);
        press(&mut h, view.left_top() + vec2(12.0, 12.0));
        assert_eq!(pane(h.state()), Pane::View);
        assert_eq!(f2(&mut h), (Some("renameLayout"), "Sheet".to_string()), "in the layout");

        h.get_by_label("Rivers").click();
        h.run_steps(2);
        assert_eq!(f2(&mut h), (Some("renameLayer"), "Rivers".to_string()), "in the layer list, with a layout in view");

        h.state_mut().run("layout.close", Value::Null).unwrap();
        h.run_steps(2);
        let view = rect(&h, Pane::View);
        press(&mut h, view.left_top() + vec2(12.0, 12.0));
        assert_eq!(pane(h.state()), Pane::View);
        assert_eq!(f2(&mut h), (Some("renameLayer"), "Rivers".to_string()), "on the map");
    }

    /// However Rename Layer is opened, the keys after it are its box's: Backspace clears the name,
    /// not the layer picked in the layer list, and typing and Enter rename the layer (#5374).
    #[test]
    fn typing_after_opening_rename_is_the_boxs() {
        let mut h = window(RustGisApp::with_sample());
        let id = h.state().session.map().layer_by_name("Cities").unwrap().id;
        // The layer's row: a table's window has its name too.
        let row = |h: &Window| {
            let list = rect(h, Pane::Layers);
            h.get_all_by_label("Cities").map(|n| n.rect().center()).find(|at| list.contains(*at)).unwrap()
        };
        for way in ["F2", "menu", "Command Search", "menu, the table in its own window"] {
            if way == "menu, the table in its own window" {
                // Drawn after the dialogs, in this window, as in the browser.
                h.state_mut().session.table_layer = Some(id);
                h.state_mut().run("ui.table.window", json!({"detached": true})).unwrap();
                h.run_steps(4);
            }
            let at = row(&h);
            press(&mut h, at);
            assert_eq!(pane(h.state()), Pane::Layers, "{way}");
            match way {
                "F2" => key(&mut h, Key::F2),
                "Command Search" => {
                    h.state_mut().ui.command_search = Some("layer.rename".into());
                    h.run_steps(3);
                    key(&mut h, Key::Enter);
                }
                _ => {
                    for pressed in [true, false] {
                        h.event(Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
                    }
                    h.run_steps(3);
                    let rename = h.get_by_label("Rename…").rect().center();
                    press(&mut h, rename);
                }
            }
            assert_eq!(h.state().dialogs.open, Some("renameLayer"), "{way}");
            assert_eq!(h.state().dialogs.text, "Cities", "{way}");
            key(&mut h, Key::Backspace);
            assert!(h.state().session.map().layer(id).is_some(), "{way}: Backspace removed the layer behind the dialog");
            assert_eq!(h.state().dialogs.text, "", "{way}: Backspace clears the name");
            h.event(Event::Text("Towns".into()));
            h.run_steps(2);
            key(&mut h, Key::Enter);
            assert_eq!(h.state().dialogs.open, None, "{way}");
            assert_eq!(h.state().session.map().layer(id).unwrap().name, "Towns", "{way}");
            h.state_mut().run("layer.rename", json!({"layer": id, "name": "Cities"})).unwrap();
            h.run_steps(2);
        }
    }

    /// After a name is refused the keys are still the Rename box's: Backspace doesn't remove the layer
    /// picked in the layer list (#5374).
    #[test]
    fn typing_after_a_refused_rename_is_the_boxs() {
        for button in [false, true] {
            let mut h = window(RustGisApp::with_sample());
            let id = h.state().session.map().layer_by_name("Cities").unwrap().id;
            if button {
                // The table in its own window is drawn after the dialogs, in this window, as in the browser.
                h.state_mut().session.table_layer = Some(id);
                h.state_mut().run("ui.table.window", json!({"detached": true})).unwrap();
                h.run_steps(4);
            }
            let list = rect(&h, Pane::Layers);
            let at = h.get_all_by_label("Cities").map(|n| n.rect().center()).find(|at| list.contains(*at)).unwrap();
            press(&mut h, at);
            key(&mut h, Key::F2);
            key(&mut h, Key::Backspace);
            if button {
                let rename = h.get_by_role_and_label(egui::accesskit::Role::Button, "Rename").rect().center();
                press(&mut h, rename);
            } else {
                // Backspace in the very next frame.
                for k in [Key::Enter, Key::Backspace] {
                    let down = Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
                    h.input_mut().events.push(down);
                    h.step();
                }
                h.key_up(Key::Enter);
                h.key_up(Key::Backspace);
                h.run_steps(2);
            }
            assert_eq!(h.state().dialogs.open, Some("renameLayer"), "button {button}: an empty name is refused");
            key(&mut h, Key::Backspace);
            assert!(h.state().session.map().layer(id).is_some(), "button {button}: Backspace removed the layer behind the dialog");
            h.event(Event::Text("Towns".into()));
            h.run_steps(2);
            key(&mut h, Key::Enter);
            assert_eq!(h.state().dialogs.open, None, "button {button}");
            assert_eq!(h.state().session.map().layer(id).unwrap().name, "Towns", "button {button}");
        }
    }

    /// First-person keys belong to the map: W held walks it only when the map is the pane in use,
    /// and F2 still renames the layout in the layout's window (#4612).
    #[test]
    fn first_person_keys_are_the_maps_alone() {
        let camera = |h: &Window| {
            let c = h.state().session.map().center_lonlat();
            (c.x.to_bits(), c.y.to_bits())
        };
        let walked = |pane: Pane| {
            let mut app = RustGisApp::with_sample();
            app.session.map_mut().view.first_person = true;
            let mut h = window(app);
            let before = camera(&h);
            use_for_tests(h.state_mut(), pane);
            h.key_down(Key::W);
            h.run_steps(4);
            h.key_up(Key::W);
            h.run_steps(2);
            camera(&h) != before
        };
        assert!(walked(Pane::View), "W on the map walks it");
        for pane in [Pane::Layout, Pane::Table, Pane::Layers] {
            assert!(!walked(pane), "W with {pane:?} in use leaves the map");
        }

        // F2 in a layout in view, with the map in first person (run with RUSTGIS_LANGUAGE=en).
        let mut app = RustGisApp::with_sample();
        app.run("layout.new", json!({"name": "Sheet"})).unwrap();
        app.run("layout.activate", json!({"name": "Sheet"})).unwrap();
        app.session.map_mut().view.first_person = true;
        let mut h = window(app);
        use_for_tests(h.state_mut(), Pane::View);
        key(&mut h, Key::F2);
        assert_eq!(h.state().dialogs.open, Some("renameLayout"));
        assert_eq!(h.state().dialogs.text, "Sheet");
    }

    /// Delete with nothing to act on says why, in each pane, and not twice while the notice shows.
    #[test]
    fn delete_with_nothing_to_act_on_says_why() {
        let mut app = RustGisApp::with_sample();
        app.run("edit.enable", json!({"on": false})).unwrap();
        let mut h = window(app);
        key(&mut h, Key::Delete);
        assert!(
            says(&h, "Delete: editing is turned off (Edit › Edit)"),
            "{:?}",
            h.state().map.toasts.iter().map(|t| &t.text).collect::<Vec<_>>()
        );

        h.state_mut().run("edit.enable", json!({"on": true})).unwrap();
        key(&mut h, Key::Delete);
        key(&mut h, Key::Delete);
        assert_eq!(h.state().map.toasts.iter().filter(|t| t.text == "Delete: nothing is selected").count(), 1);

        // The layer list in use, with no layer picked in it.
        h.get_by_label("Rivers").click();
        h.run_steps(2);
        h.state_mut().session.active_layer = None;
        key(&mut h, Key::Backspace);
        assert!(says(&h, "Remove: select a layer in the Layers pane first"));

        h.state_mut().run("layout.new", json!({"name": "Sheet"})).unwrap();
        h.state_mut().layout.selected = None;
        h.run_steps(2);
        let view = rect(&h, Pane::View);
        press(&mut h, view.left_top() + vec2(12.0, 12.0));
        h.state_mut().layout.selected = None;
        key(&mut h, Key::Delete);
        assert!(says(&h, "Delete Element: no element is selected"));
    }

    /// A click that asks a question (a layout tab's close button: Delete Layout?) and Delete in
    /// the same frame: the key is behind the question, and the layout's selected element stays.
    #[test]
    fn delete_with_the_click_that_asks_a_question_is_dropped() {
        let mut app = RustGisApp::with_sample();
        app.run("layout.new", json!({"name": "Sheet"})).unwrap();
        let li = app.session.active_layout.unwrap();
        let title = app.session.project.layouts[li].elements.iter().find(|e| e.name == "Title").unwrap().id;
        app.layout.selected = Some(title);
        let mut h = window(app);
        assert_eq!(h.state().layout.selected, Some(title));
        let close = h.get_by_label("Delete Layout").rect().center();
        in_one_frame(&mut h, [Event::PointerMoved(close), button(close, true), button(close, false), delete(true), delete(false)]);
        assert!(h.state().map.deleting.is_some(), "the click asked whether to delete the layout");
        assert!(h.state().session.project.layouts[li].element(title).is_some(), "Delete didn't reach the element behind the question");
    }

    /// Ctrl+A selects every feature of the active layer; with the attribute table in use, of the
    /// layer it shows. A text field keeps the key for its text, and a layout has nothing to select.
    #[test]
    fn ctrl_a_selects_every_feature_of_the_layer() {
        let mut app = RustGisApp::with_sample();
        app.run("layer.select", json!({"layer": "Rivers"})).unwrap();
        let mut h = window(app);
        let selected = |h: &Window, name: &str| {
            h.state().session.map().layer_by_name(name).map(|l| (l.selection.len(), l.dataset.features.len())).unwrap()
        };
        let all = |h: &Window, name: &str| {
            let (selected, rows) = selected(h, name);
            rows > 0 && selected == rows
        };
        let ctrl_a = |h: &mut Window| {
            h.key_press_modifiers(Modifiers::COMMAND, Key::A);
            h.run_steps(2);
        };
        ctrl_a(&mut h);
        assert!(all(&h, "Rivers"), "every river is selected: {:?}", selected(&h, "Rivers"));

        // A layer clicked and the key pressed in one frame: the key is for the layer clicked.
        h.state_mut().run("select.clear", Value::Null).unwrap();
        h.run_steps(2);
        let a = |pressed| Event::Key { key: Key::A, physical_key: None, pressed, repeat: false, modifiers: Modifiers::COMMAND };
        let lakes = h.get_by_label("Lakes").rect().center();
        in_one_frame(&mut h, [Event::PointerMoved(lakes), button(lakes, true), button(lakes, false), a(true), a(false)]);
        assert!(all(&h, "Lakes"), "every lake is selected: {:?}", selected(&h, "Lakes"));
        assert_eq!(selected(&h, "Rivers").0, 0, "and no river, the layer picked before");

        // The table of another layer, pressed in: the key is for the layer it shows.
        h.state_mut().run("select.clear", Value::Null).unwrap();
        h.state_mut().run("table.open", json!({"layer": "Cities"})).unwrap();
        h.state_mut().run("layer.select", json!({"layer": "Rivers"})).unwrap();
        h.run_steps(3);
        let table = rect(&h, Pane::Table);
        press(&mut h, table.center());
        assert_eq!(pane(h.state()), Pane::Table);
        ctrl_a(&mut h);
        assert!(all(&h, "Cities"), "every city is selected: {:?}", selected(&h, "Cities"));
        assert_eq!(selected(&h, "Rivers").0, 0, "the active layer's features aren't");

        // In a text field the key selects its text.
        h.state_mut().run("select.clear", Value::Null).unwrap();
        h.run_steps(2);
        let filter = rect(&h, Pane::Layers).center_top() + vec2(0.0, 20.0);
        press(&mut h, filter);
        assert!(h.ctx.egui_wants_keyboard_input(), "the click is in the filter box");
        ctrl_a(&mut h);
        assert_eq!((selected(&h, "Cities").0, selected(&h, "Rivers").0), (0, 0), "Ctrl+A in a text field selects no feature");
        h.key_press(Key::Escape);
        h.run_steps(2);
        // Nor with the click that puts the cursor there in the key's own frame.
        let map = rect(&h, Pane::View).center();
        press(&mut h, map);
        in_one_frame(&mut h, [Event::PointerMoved(filter), button(filter, true), button(filter, false), a(true), a(false)]);
        assert!(h.ctx.egui_wants_keyboard_input(), "the click is in the filter box");
        assert_eq!((selected(&h, "Cities").0, selected(&h, "Rivers").0, selected(&h, "Lakes").0), (0, 0, 0));
        h.key_press(Key::Escape);
        h.run_steps(2);

        // A layout has no features to select.
        h.state_mut().run("layout.new", json!({"name": "Sheet"})).unwrap();
        h.run_steps(3);
        ctrl_a(&mut h);
        assert_eq!((selected(&h, "Cities").0, selected(&h, "Rivers").0), (0, 0), "Ctrl+A in a layout selects no feature");
    }

    /// Copy and Paste in the layer list are for the layers picked there, and for features
    /// everywhere else; what was copied after the layers is what Paste takes, in the list too. Cut
    /// in the list cuts nothing, layers or features, and says so.
    #[test]
    fn copy_and_paste_in_the_layer_list_are_for_layers() {
        let mut app = RustGisApp::with_sample();
        app.run("edit.enable", json!({"on": true})).unwrap();
        app.run("select.rows", json!({"layer": "Cities", "rows": [0]})).unwrap();
        let mut h = window(app);
        let before = layer_names(&h);
        let rivers = |h: &Window| layer_names(h).iter().filter(|n| n.starts_with("Rivers")).count();
        let clip = |h: &mut Window, event: Event| {
            h.event(event);
            h.run_steps(2);
        };

        // On the map, Copy is for the selected feature: no layer is copied.
        clip(&mut h, Event::Copy);
        assert!(h.state().session.layer_clipboard.is_none());

        // In the list, Copy copies the layer picked and Paste adds the copy; one Undo takes it out.
        h.get_by_label("Rivers").click();
        h.run_steps(2);
        clip(&mut h, Event::Copy);
        assert!(h.state().session.layer_clipboard.is_some(), "the layer was copied");
        assert_eq!(layer_names(&h), before, "copying changes nothing");
        clip(&mut h, Event::Paste("Rivers".into()));
        assert_eq!((layer_names(&h).len(), rivers(&h)), (before.len() + 1, 2), "{:?}", layer_names(&h));
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        h.run_steps(2);
        assert_eq!(layer_names(&h), before);

        // Text copied elsewhere since: the layers aren't the last thing copied any more.
        clip(&mut h, Event::Paste("something else".into()));
        assert_eq!(layer_names(&h), before, "a stale copy of layers isn't pasted");
        // Another layer copied by a script since: the clipboard still names Rivers, which isn't
        // what a paste would add.
        h.state_mut().run("layer.copy", json!({"layer": "Cities"})).unwrap();
        clip(&mut h, Event::Paste("Rivers".into()));
        assert_eq!(layer_names(&h), before, "the clipboard names other layers than the ones copied");

        // Features copied since: Paste in the list adds them, not the layer copied before.
        let features = h.state_mut().run("edit.copy", Value::Null).unwrap()["text"].as_str().unwrap().to_string();
        assert!(features.trim_start().starts_with('{'));
        h.get_by_label("Cities").click();
        h.run_steps(2);
        let cities = |h: &Window| h.state().session.map().layer_by_name("Cities").unwrap().dataset.features.len();
        let n = cities(&h);
        clip(&mut h, Event::Paste(features));
        assert_eq!(layer_names(&h), before, "no layer is pasted");
        assert_eq!(cities(&h), n + 1, "the copied feature is");

        // Cut in the list removes no layer and cuts no feature, and says why.
        h.get_by_label("Rivers").click();
        h.run_steps(2);
        let n = cities(&h);
        clip(&mut h, Event::Cut);
        assert_eq!((layer_names(&h), cities(&h)), (before.clone(), n));
        assert!(
            says(&h, "Cut: a layer isn't cut: copy it, then remove it with Delete"),
            "{:?}",
            h.state().map.toasts.iter().map(|t| &t.text).collect::<Vec<_>>()
        );

        // A group with no layer in it, copied from its menu: it goes by its own name, so the
        // feature copied before it isn't what Paste takes.
        h.state_mut().run("group.add", json!({"name": "Empty"})).unwrap();
        let groups = |h: &Window| h.state().session.map().groups.len();
        let n = groups(&h);
        crate::panes::copy_layers(h.state_mut(), json!({"group": "Empty"}));
        assert_eq!(h.state().ui.copy_out.as_deref(), Some("Empty"));
        h.run_steps(2);
        clip(&mut h, Event::Paste("Empty".into()));
        assert_eq!(groups(&h), n + 1, "the copied group is pasted");

        // A layer clicked and Copy in one frame: the layer just clicked is the one copied.
        let lakes = h.get_by_label("Lakes").rect().center();
        in_one_frame(&mut h, [Event::PointerMoved(lakes), button(lakes, true), button(lakes, false), Event::Copy]);
        let copied: Vec<String> =
            h.state().session.layer_clipboard.as_ref().map(|c| c.layers.iter().map(|l| l.name.clone()).collect()).unwrap_or_default();
        assert_eq!(copied, ["Lakes"]);
    }

    /// A tile layer added by a raster TileJSON address has Zoom To Layer in its menu (its document
    /// says what it covers, #3760), as an archive does; a plain template, which says nothing, has not.
    #[test]
    fn a_raster_tilejson_layer_menu_offers_zoom_to_layer() {
        // The layers' requests are answered here, not by the network or another test's fetcher.
        let _turn = crate::fetching::turn();
        rustgis_engine::render::rustgis_tiles::cache::set_fetcher(|url, done| {
            done(if url.ends_with("/tilejson.json") {
                Ok(br#"{"tiles": ["https://tilejson-menu.invalid/{z}/{x}/{y}.png"], "bounds": [-10, 40, 20, 60]}"#.to_vec())
            } else {
                Err("no tile".into())
            });
        });
        let mut h = window(RustGisApp::with_sample());
        for (name, url) in
            [("Dynamic", "https://tilejson-menu.invalid/tilejson.json"), ("Plain", "https://tilejson-menu.invalid/{z}/{x}/{y}.png")]
        {
            h.state_mut().run("map.addTiles", json!({"url": url, "kind": "raster", "name": name, "overlay": true})).unwrap();
        }
        h.run_steps(3);
        for (name, offered) in [("Dynamic", true), ("Plain", false)] {
            h.get_by_label(name).click_secondary();
            h.run_steps(3);
            assert_eq!(h.query_by_label("Zoom To Layer").is_some(), offered, "{name}");
            h.key_press(Key::Escape);
            h.run_steps(3);
        }
    }

    /// #6340: a table in a window drawn inside the app (the browser's) keeps its keys while the control points are in the dock.
    #[test]
    fn an_embedded_table_window_keeps_its_keys_with_the_control_points_in_the_dock() {
        let mut app = RustGisApp::with_sample();
        app.run("table.open", json!({"layer": "Cities"})).unwrap();
        app.table.window.out = true;
        let mut h = window(app);
        h.ctx.set_embed_viewports(true);
        let grid = "bmNvbHMgMgpucm93cyAyCnhsbGNvcm5lciAwCnlsbGNvcm5lciAwCmNlbGxzaXplIDEKTk9EQVRBX3ZhbHVlIC05OTk5CjEgMgozIDQK";
        h.state_mut().run("layer.addDataBytes", json!({"fileName": "grid.asc", "data": grid})).unwrap();
        h.state_mut().run_ui("ui.georeference", &json!({"layer": "grid"})).unwrap();
        h.state_mut().workflow.georef.push((true, Default::default()));
        h.run_steps(4);
        assert!(h.state().table.points_seen, "the control points are in the dock");
        h.state_mut().ui.in_use.pane = Pane::Table;
        h.run_steps(2);
        assert_eq!(pane(h.state()), Pane::Table, "the embedded window's table is a pane in use");
    }

    /// #6340: an attribute table behind the control points takes no keys: Delete would act on rows nobody sees.
    #[test]
    fn a_table_behind_the_control_points_is_not_the_pane_in_use() {
        let mut app = RustGisApp::with_sample();
        app.run("table.open", json!({"layer": "Cities"})).unwrap();
        let mut h = window(app);
        h.state_mut().ui.in_use.pane = Pane::Table;
        h.run_steps(2);
        assert_eq!(pane(h.state()), Pane::Table, "with no points in the dock, the table is a pane in use");
        // The Georeference section comes up (a raster to place), and the points come in front of the table.
        let grid = "bmNvbHMgMgpucm93cyAyCnhsbGNvcm5lciAwCnlsbGNvcm5lciAwCmNlbGxzaXplIDEKTk9EQVRBX3ZhbHVlIC05OTk5CjEgMgozIDQK";
        h.state_mut().run("layer.addDataBytes", json!({"fileName": "grid.asc", "data": grid})).unwrap();
        h.state_mut().run_ui("ui.georeference", &json!({"layer": "grid"})).unwrap();
        // With a point: an empty table has no place under the map.
        h.state_mut().workflow.georef.push((true, Default::default()));
        h.run_steps(4);
        assert_eq!(h.state().table.dock_front, crate::table::DockFront::Points);
        h.state_mut().ui.in_use.pane = Pane::Table;
        h.run_steps(2);
        assert_ne!(pane(h.state()), Pane::Table, "behind the points, the table is no pane in use");
    }

    /// What ends the layer list's turn without a press in another pane, and what doesn't: its
    /// own menu keeps it; a dialog, another project and the pane closing end it.
    #[test]
    fn the_layer_list_stays_in_use_only_while_the_user_is_in_it() {
        let mut h = window(RustGisApp::with_sample());
        let list = |h: &mut Window| {
            h.get_by_label("Rivers").click();
            h.run_steps(2);
            assert_eq!(pane(h.state()), Pane::Layers);
        };

        // A row of the layer's own menu, wherever the menu reaches.
        list(&mut h);
        h.get_by_label("Rivers").click_secondary();
        h.run_steps(3);
        h.get_by_label("Zoom To Layer").click();
        h.run_steps(3);
        assert_eq!(pane(h.state()), Pane::Layers, "a menu is its pane's");

        // A dialog's button.
        h.state_mut().run("ui.dialog", json!({"name": "renameLayer"})).unwrap();
        h.run_steps(3);
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        assert_eq!(pane(h.state()), Pane::Other, "a dialog is no pane");

        // A press says where it was, though the pointer is over the list by the end of the frame.
        list(&mut h);
        let (map, layers) = (rect(&h, Pane::View).center(), rect(&h, Pane::Layers).center());
        in_one_frame(&mut h, [Event::PointerMoved(map), button(map, true), button(map, false), Event::PointerMoved(layers)]);
        assert_eq!(pane(h.state()), Pane::View, "pressed on the map, then moved over the list");

        // Command Search closed by a click beside it: a dialog, though the click is over the map.
        list(&mut h);
        h.state_mut().run("ui.commandSearch", Value::Null).unwrap();
        h.run_steps(3);
        press(&mut h, map);
        h.state_mut().ui.command_search = None;
        h.run_steps(2);
        assert_eq!(pane(h.state()), Pane::Other, "a modal dialog is no pane");

        list(&mut h);
        h.state_mut().run("project.new", Value::Null).unwrap();
        h.run_steps(2);
        assert_eq!(pane(h.state()), Pane::View, "another project starts on the map");

        h.state_mut().run("project.sample", Value::Null).unwrap();
        h.run_steps(3);
        list(&mut h);
        // The File menu's backstage opened by a command, with no press: it covers the list.
        h.state_mut().run("ui.backstage", json!({"open": true})).unwrap();
        h.run_steps(2);
        assert_eq!(pane(h.state()), Pane::Other, "the layer list is behind the backstage");
        h.state_mut().run("ui.backstage", json!({"open": false})).unwrap();
        h.run_steps(2);
        // So are the tabs: F2 must not rename the map behind it.
        let tabs = rect(&h, Pane::Tabs);
        press(&mut h, tabs.left_center() + vec2(40.0, 0.0));
        assert_eq!(pane(h.state()), Pane::Tabs);
        h.state_mut().run("ui.backstage", json!({"open": true})).unwrap();
        h.run_steps(2);
        assert_eq!(pane(h.state()), Pane::Other, "the tabs are behind the backstage");
        h.state_mut().run("ui.backstage", json!({"open": false})).unwrap();
        h.run_steps(2);
        list(&mut h);
        // The wheel turned where the pane was drawn as it closed: it isn't there any more.
        h.state_mut().ui.left = None;
        one_frame(&mut h, [Event::PointerMoved(layers), wheel()]);
        assert_eq!(pane(h.state()), Pane::Other, "the Layers pane closed");
        h.run_steps(2);
        assert_eq!(pane(h.state()), Pane::Other);
        h.state_mut().ui.left = Some(LeftPane::Contents);
        h.run_steps(2);
        assert_eq!(pane(h.state()), Pane::Other, "and open again, with no press in it");
    }
}
