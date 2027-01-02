//! The touch interface for phones (#1902, phase 2): the map with a bar of large buttons under it
//! and sheets that rise over it, in place of the desktop's ribbon and panes.
//!
//! It is drawn around the egui front end's own map view and runs the same commands: a shell
//! turns it on with `app.chrome = Some(rustgis_ui_touch::chrome)`, and keeps it in `app.touch` so
//! the desktop interface's View › Touch Interface can bring it back. Dialogs, notices and the
//! Project page stay the front end's.
//!
//! What is here: the map, with a Layers button at its top-right corner; the bar (Add Data,
//! Capture, the Assistant once it is set up, More); the Layers sheet (the
//! project's maps and layouts; show, hide, zoom to, the active layer), the Capture sheet (a
//! point, line or polygon placed by the cross on the map, with a form for its layer's attributes
//! that follows the layer's data design: value lists, ranges and feature templates) and the More
//! sheet (full extent, undo, the project, the device's position, the desktop interface) and the
//! Assistant's sheet (see [`assistant`]). A sheet is lowered by its ×, a swipe down on its heading,
//! a tap on the map above it, or the system's Back. Where a shell reports the device's position
//! (`RustGisApp::position`), it is drawn on the map and the capture cross can be put on it.
//! The form marks the fields the layer's constraint rules require, narrows a field to the values
//! its contingent value sets leave it, has a calendar for dates, and keeps the field being typed
//! in above the soft keyboard (see [`form`]).
//! Its Edit mode picks a feature under the cross and moves, inserts or deletes its vertices, or
//! deletes it; with Snap on, the cross's place snaps to the map's features (see [`edit`]).
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use egui::{Align, Color32, CornerRadius, Key, Layout, Modifiers, Rect, RichText, Sense, Stroke, Ui, Vec2};
use rustgis_ui_egui::rustgis_engine::platform::{TextEntry, TextKind, Typed};
use rustgis_ui_egui::theme::Tokens;
use rustgis_ui_egui::{RustGisApp, i18n, icons, tl};
use serde_json::{Value, json};

mod assistant;
mod copies;
mod edit;
mod form;
#[cfg(all(test, target_os = "linux"))]
mod layout_reach;
mod photos;
mod track;

/// The smallest side of anything a finger taps, in points (Android's guidance is 48).
pub const TARGET: f32 = 48.0;
/// The bar's height: an icon over its label.
const BAR: f32 = 64.0;
/// The most of the window's height a sheet takes, so the map stays in view above it.
const SHEET_SHARE: f32 = 0.55;
/// The most a sheet takes while the soft keyboard is wanted: what is typed in matters more than
/// the map then, and the keyboard has taken much of the window.
const TYPING_SHARE: f32 = 0.9;
/// Below this many rows of room for the Capture sheet's body while a field is typed in, the rows
/// above its fields step aside so the field stays in sight.
const CROWDED_ROWS: f32 = 7.0;
/// The room above and below a sheet's rows.
const SHEET_MARGIN: f32 = 4.0;
/// A heading over a group of the More sheet's rows.
const GROUP: f32 = 28.0;
/// The More sheet's groups: Map, Project, Position and Tools.
const MORE_GROUPS: usize = 4;
/// The More sheet's rows with the position hidden.
const MORE_ROWS: usize = 9;
/// The More sheet's rows shown only with the position on: Go to My Position, and the track.
const MORE_POSITION_ROWS: usize = 2;

/// The sheet risen over the map.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Sheet {
    #[default]
    None,
    Layers,
    /// Capturing a feature where the cross on the map is.
    Capture,
    More,
    /// The AI Assistant's conversation, or its settings until it is set up.
    Assistant,
    /// What needs attention in the project, raised from the map's badge: the phone has no
    /// Messages pane.
    Attention,
}

/// The sheet shown, kept in egui's memory: the interface has no state of its own in the app.
fn sheet(ctx: &egui::Context) -> Sheet {
    ctx.data(|d| d.get_temp(egui::Id::unique("touch_sheet"))).unwrap_or_default()
}

fn set_sheet(ctx: &egui::Context, sheet: Sheet) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("touch_sheet"), sheet));
}

pub use copies::{COPYING, Copying, copy_owner, mark_copying, set_copy_owner};

/// Whether unused copies of picked files are being removed (Remove Unused Copies): a phone's shell
/// holds files sent to the app until it is done, as one could open a project naming a copy the
/// removal has already judged unused.
pub fn removing_copies(ctx: &egui::Context) -> bool {
    copies::removing(ctx)
}

/// Whether the system's Back would lower something here: a sheet of the touch interface that is
/// in view, with no dialog over it. A shell whose system keeps Back unless asked for it (Android
/// 16 on) asks only then, so the rest of the time Back does what the system does with it.
pub fn takes_back(app: &RustGisApp, ctx: &egui::Context) -> bool {
    // A dialog window isn't a modal layer: it is asked for by name.
    app.chrome.is_some()
        && !app.ui.backstage
        && sheet(ctx) != Sheet::None
        && app.dialogs.open.is_none()
        && ctx.memory(|m| m.top_modal_layer().is_none())
}

/// The touch interface (a `rustgis_ui_egui::Chrome`): the bar, the sheet asked for, and the map
/// in what is left.
pub fn chrome(app: &mut RustGisApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let t = Tokens::get(&ctx);
    // Back (Android's key, which a shell also gives for the system's Back) lowers the sheet.
    if takes_back(app, &ctx) && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::BrowserBack)) {
        set_sheet(&ctx, Sheet::None);
    }
    let shown = sheet(&ctx);
    // Each position the shell reported goes to the average and the track being taken; while a
    // track is being recorded, positions keep coming with the app out of sight.
    follow_capture(app, &ctx);
    track::take(app, &ctx);
    // What Remove Unused Copies found or removed, off the window's thread.
    copies::poll(app, &ctx);
    // The Assistant's provider, loaded the first time, says whether it is set up.
    assistant::prepare(app, &ctx);
    // What the system's text field sent back goes in the field it was opened for: the
    // Assistant's, an Exclude's reason in Needs attention, or the Capture form's.
    if !app.typed.is_empty() {
        let typed = std::mem::take(&mut app.typed);
        let typed = assistant::take_typed(app, &ctx, typed);
        let typed = app.take_typed_reason(typed);
        let mut state = form(&ctx);
        if capture_waiting(&state) {
            app.typed.extend(typed);
        } else {
            state.take_typed(app, typed);
        }
        set_form(&ctx, state);
    }
    // With positioning off (Hide My Position, or Android ending it), an average being taken
    // stops: the sheet no longer shows it, and positions from before would mix into the next.
    if !app.locate {
        let mut state = track::field(&ctx);
        if state.averaging.take().is_some() {
            track::set_field(&ctx, state);
        }
    }
    // Only while positioning is on: Android ending it (or Hide) needs no service out of sight.
    // Changed, a frame follows at once, so the phone hears of it before the app leaves sight.
    let keep = app.locate && track::field(&ctx).track.is_some();
    if keep != app.keep_locating {
        app.keep_locating = keep;
        ctx.request_repaint();
    }
    let frame = egui::Frame::NONE.fill(t.pane).stroke(Stroke::new(1.0, t.border));
    egui::Panel::bottom("touch_bar").exact_size(BAR).frame(frame).show(ui, |ui| bar(app, ui, &t, shown));
    // The device's position off while a track is recorded (Android stopped it): the next
    // position starts a run of its own, the track not joined across the gap.
    let mut field = track::field(&ctx);
    if !app.locate
        && let Some(recording) = field.track.as_mut().filter(|t| !t.broken)
    {
        recording.broken = true;
        track::set_field(&ctx, field);
    }
    // A track being recorded says so over the bar, with its Stop, whatever sheet is up.
    if let Some(recording) = track::recording(&ctx) {
        let margin = egui::Margin::symmetric(12, 0);
        egui::Panel::bottom("touch_track").exact_size(TARGET).frame(frame.inner_margin(margin)).show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(
                    RichText::new(if track::saving(&ctx) {
                        tl!("Saving track…").to_string()
                    } else {
                        track::track_text(&recording, app.locate)
                    })
                    .size(14.0)
                    .color(t.text),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if action(ui, &t, tl!("Stop"), 88.0, true, !track::saving(&ctx)) {
                        stop_track(app, &ctx);
                    }
                    if !track::saving(&ctx) && !app.locate && action(ui, &t, tl!("Resume"), 96.0, false, true) {
                        app.locate = true;
                    }
                });
            });
        });
    }
    // Work running off the window's thread (a file being read, an export) shows its progress
    // and Cancel over the bar, where the desktop's status bar would.
    if app.background_busy() {
        let margin = egui::Margin::symmetric(12, 0);
        // A little over a finger tall, so its Cancel stands clear of the strip's edges.
        egui::Panel::bottom("touch_busy").exact_size(TARGET + 8.0).frame(frame.inner_margin(margin)).show(ui, |ui| {
            // Scrolled sideways when it is wider than the phone (a long address); each Cancel
            // comes before its job's words, so the first is in sight without scrolling.
            egui::ScrollArea::horizontal().show(ui, |ui| ui.horizontal_centered(|ui| app.background_status(ui)));
        });
    }
    // The Assistant’s activity or Full access warning with its sheet closed.
    if assistant::strip_shown(app, &ctx) {
        let margin = egui::Margin::symmetric(12, 0);
        egui::Panel::bottom("touch_assistant_strip")
            .exact_size(TARGET + 8.0)
            .frame(frame.inner_margin(margin))
            .show(ui, |ui| assistant::strip(app, ui, &t));
    }
    // Lowered by the strip's Stop or its Show: read again.
    let shown = sheet(&ctx);
    // Open and needs-rechecking rows (the desktop's badge count): seen each frame, as the
    // desktop's status bar sees it, so the sheet's Resolved group knows what was fixed.
    let attention = app.needs_attention_count();
    if shown != Sheet::None {
        // As tall as its rows, up to its share of the window: a longer list scrolls.
        let rows = match shown {
            Sheet::Layers => (app.session.map().layers.len() + app.session.map().tiles.len()).max(1) + usize::from(has_views(app)),
            // Go to My Position is there only while the position is shown.
            // The position rows while it is shown; the track's row alone while one is recorded
            // with it off.
            Sheet::More => {
                MORE_ROWS
                    + if app.locate {
                        MORE_POSITION_ROWS
                    } else if track::recording(&ctx).is_some() {
                        1
                    } else {
                        0
                    }
                    + usize::from(can_send_field_package(app))
                    + usize::from(has_exclusions(app))
                    + copies_rows(&ctx)
                    + usize::from(assistant::setup(app) == assistant::Setup::Missing)
            }
            Sheet::Capture => capture_rows(app, &ctx),
            // A few lines and a row of buttons each: up to its share, then the rows scroll.
            Sheet::Attention => (5 * (attention + usize::from(has_exclusions(app)))).max(2),
            // As tall as its height, not its rows: the conversation scrolls.
            Sheet::Assistant | Sheet::None => 0,
        };
        let spacing = ui.spacing().item_spacing.y;
        let groups = if shown == Sheet::More { MORE_GROUPS } else { 0 };
        let wanted = (rows + 1) as f32 * (TARGET + spacing) + groups as f32 * (GROUP + spacing) + 2.0 * SHEET_MARGIN;
        let share = if ctx.egui_wants_keyboard_input() { TYPING_SHARE } else { SHEET_SHARE };
        let available = ui.available_height();
        let height = match shown {
            Sheet::Assistant => {
                (available * assistant::height(&ctx).share().max(share)).max(assistant::minimum_sheet_height(spacing)).min(available)
            }
            _ => wanted.min(available * share),
        };
        let margin = egui::Margin::symmetric(8, SHEET_MARGIN as i8);
        egui::Panel::bottom("touch_sheet").resizable(false).exact_size(height).frame(frame.inner_margin(margin)).show(
            ui,
            |ui| match shown {
                Sheet::Layers => layers(app, ui, &t),
                Sheet::More => more(app, ui, &t),
                Sheet::Capture => capture(app, ui, &t),
                Sheet::Assistant => assistant::show(app, ui, &t),
                Sheet::Attention => {
                    heading(ui, &t, tl!("Needs attention"));
                    app.needs_attention_sheet(ui, TARGET);
                }
                Sheet::None => {}
            },
        );
    }
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t.canvas)).show(ui, |ui| {
        let above = ui.available_rect_before_wrap();
        // Model Designer, when it is up in the map's place, takes its own taps.
        let map = !app.mb.shown();
        app.map_view(ui);
        // With a sheet up, a tap on the map above it lowers the sheet and does nothing to the
        // map. It senses taps alone, so a drag or a pinch moves the map as ever.
        if shown != Sheet::None && map {
            let pinched = pinched(ui);
            if ui.interact(above, egui::Id::unique("touch_dismiss"), Sense::click()).clicked() && !pinched {
                set_sheet(ui.ctx(), Sheet::None);
            }
        }
        // Layers, at the map's top-right corner (where a desktop's zoom buttons are); on the bar
        // while Model Designer, with its own buttons there, is in the map's place.
        // Not on a strip of map too short for it (a full sheet): it comes back as the sheet lowers.
        let room = above.height() >= TARGET + 16.0;
        if map && room && layers_button(ui, &t, above, shown == Sheet::Layers) {
            set_sheet(ui.ctx(), if shown == Sheet::Layers { Sheet::None } else { Sheet::Layers });
        }
        // What needs attention, at the opposite corner, only while something does: its count
        // changing is the only signal (a problem never toasts).
        if map && room && attention > 0 && attention_badge(ui, &t, above, attention, shown == Sheet::Attention) {
            set_sheet(ui.ctx(), if shown == Sheet::Attention { Sheet::None } else { Sheet::Attention });
        }
        // While capturing, a cross marks the middle of the map: the point goes there, so the
        // map is moved under the cross, which a finger does more exactly than a tap.
        // Where the device is, while its position is shown.
        if let (Some(fix), Some((map, _))) = (app.position, app.map.view_rect) {
            position(app, &ui.painter().with_clip_rect(map), fix, &t);
        }
        // The track being recorded, as it grows.
        if let (Some(recording), Some((map, _))) = (track::recording(&ctx), app.map.view_rect) {
            let painter = ui.painter().with_clip_rect(map);
            // One line for each run of points the view shows (a point behind the globe breaks it,
            // as do a break in the track and a step across the antimeridian, which would be drawn
            // the long way round), a point on the pixel of the last left out: hours of a track
            // stay a few shapes.
            let mut runs: Vec<Vec<egui::Pos2>> = vec![Vec::new()];
            let mut before: Option<f64> = None;
            for (i, f) in recording.points.iter().enumerate() {
                let across = before.is_some_and(|lon| (f.lon - lon).abs() > 180.0);
                before = Some(f.lon);
                if (across || recording.runs.contains(&i)) && runs.last().is_some_and(|r| !r.is_empty()) {
                    runs.push(Vec::new());
                }
                let at = app.lonlat_to_screen(f.lon, f.lat);
                match (at, runs.last_mut()) {
                    (Some(p), Some(run)) if run.last().is_none_or(|q| q.distance(p) >= 1.0) => run.push(p),
                    (Some(_), _) => {}
                    (None, _) => runs.push(Vec::new()),
                }
            }
            for run in runs.into_iter().filter(|r| r.len() > 1) {
                painter.add(egui::Shape::line(run.clone(), Stroke::new(5.0, Color32::WHITE)));
                painter.add(egui::Shape::line(run, Stroke::new(3.0, t.green)));
            }
        }
        if shown == Sheet::Capture
            && let Some((map, _)) = app.map.view_rect
        {
            let painter = ui.painter().with_clip_rect(map);
            // The shape being drawn, kept while Edit is on but drawn only in Add; the feature
            // being edited, and where the cross snapped to.
            let state = form(&ctx);
            // A streamed layer's features put in place by the map view this frame, after the
            // sheet looked for the snap: one more frame looks again, the cross held still.
            // Only while there is a layer to capture into, whose sheet then looks again.
            if capture_layer(app, &state).is_some() && state.snap_for.is_some_and(|f| f.shapes != shapes(app)) {
                ctx.request_repaint();
            }
            if !state.edit_mode {
                sketch(app, &painter, map.center(), &t, &ctx);
            }
            if state.edit_mode
                && let (Some(target), Some(editing)) = (capture_layer(app, &state), state.editing)
                && let Some(shape) = edit::row_of(app, target.id, editing.feature).and_then(|row| edit::shape_ref(app, target.id, row))
            {
                edit::draw(app, &painter, &shape, editing.vertex, &t);
            }
            if let Some(snapped) = state.snap {
                edit::draw_snap(app, &painter, snapped, map.center(), &t);
            }
            cross(ui.painter(), map.center(), &t);
        }
    });
}

/// Whether a second finger has touched since the first one went down. Such a gesture is a
/// pinch, though egui counts the first finger's lift as a tap when that finger stayed still.
/// Read from the touches themselves, as a second finger can come and go between two frames.
/// Looked at every frame it is to be known for.
fn pinched(ui: &Ui) -> bool {
    let id = egui::Id::unique("touch_pinched");
    let began = ui.input(|i| i.pointer.primary_pressed());
    // The first finger down since the press, and whether another has touched since.
    let kept = if began { None } else { ui.data(|d| d.get_temp::<(Option<egui::TouchId>, bool)>(id)) };
    let (mut first, mut pinched) = kept.unwrap_or_default();
    ui.input(|i| {
        for event in &i.events {
            if let egui::Event::Touch { id: finger, .. } = event {
                pinched |= *first.get_or_insert(*finger) != *finger;
            }
        }
    });
    ui.data_mut(|d| d.insert_temp(id, (first, pinched)));
    pinched
}

/// Starts recording a track, turning the device's position on when it is off.
fn start_track(app: &mut RustGisApp, ctx: &egui::Context) {
    if track::saving(ctx) {
        app.session.notify(tl!("Wait for the track to save or press Cancel first."), true);
        return;
    }
    let mut state = track::field(ctx);
    state.track = Some(track::Track::new());
    track::set_field(ctx, state);
    app.locate = true;
    app.session.notify(tl!("Recording a track: its positions are drawn on the map. Stop adds it to the Tracks layer."), false);
}

/// Stops the track being recorded and adds it to the map. A track that couldn't be added is kept
/// being recorded, and that is said, so its positions aren't lost: Stop tries again. Says whether
/// no track is being recorded now.
fn stop_track(app: &mut RustGisApp, ctx: &egui::Context) -> bool {
    if track::saving(ctx) {
        return false;
    }
    let mut state = track::field(ctx);
    let Some(recorded) = state.track.take() else { return true };
    track::set_field(ctx, state);
    let kept = match track::finish(app, recorded) {
        Ok(Some(pending)) => {
            track::keep_save(ctx, pending);
            return false;
        }
        Ok(None) => return true,
        Err(track) => track,
    };
    let mut state = track::field(ctx);
    state.track = Some(kept);
    track::set_field(ctx, state);
    app.session.notify(tl!("The track is kept and still recorded: Stop tries to add it again."), true);
    false
}

/// Field provenance survives a tab rename. Old field packages can still have just the title. A
/// field package goes back with its one map only, so a field project with a map added doesn't
/// offer it (sending would refuse it).
fn can_send_field_package(app: &RustGisApp) -> bool {
    let map = app.session.map();
    let project = &app.session.project;
    if project.field_origin.is_some() {
        return project.maps.len() == 1;
    }
    // An area ID with no area (a damaged file) is no copy to send.
    let area = map.offline_area_id.as_deref().map(|id| project.offline_areas.iter().any(|a| a.id == id));
    area.unwrap_or_else(|| map.name.ends_with(rustgis_ui_egui::rustgis_engine::cmd::field::OFFLINE))
}

/// Draws where the device is: a dot, in a ring as wide as the position is good to.
fn position(app: &RustGisApp, painter: &egui::Painter, fix: rustgis_ui_egui::rustgis_engine::platform::Fix, t: &Tokens) {
    let Some(at) = app.lonlat_to_screen(fix.lon, fix.lat) else { return };
    // The ground a point of the screen covers where the fix is, not at the middle of the view:
    // on a projection whose scale changes with latitude the two differ.
    let map = app.session.map();
    let here = map.to_map(rustgis_ui_egui::rustgis_engine::geom::Coord::new(fix.lon, fix.lat));
    let metres_a_point = here.map_or(0.0, |at| map.camera.res * map.ground_per_unit(at));
    // A ring wider than the view has no edge in it to show, and an accuracy out of all measure
    // (it is the system's to give) would make one of no size a painter can take.
    let widest = painter.clip_rect().size().length();
    if let Some(radius) = fix.accuracy.filter(|_| metres_a_point > 0.0).map(|m| (m / metres_a_point) as f32)
        && radius > 9.0
        && radius <= widest
    {
        painter.circle(at, radius, t.accent.gamma_multiply(0.15), Stroke::new(1.0, t.accent.gamma_multiply(0.6)));
    }
    painter.circle(at, 8.0, Color32::WHITE, Stroke::NONE);
    painter.circle(at, 6.0, t.accent, Stroke::NONE);
}

/// Moves the map so the device's position is in its middle, under the capture cross. Says so
/// when there is no position yet.
fn go_to_position(app: &mut RustGisApp) {
    match app.position {
        Some(fix) => run(app, "map.goToXY", json!({"lon": fix.lon, "lat": fix.lat})),
        None => app.session.notify(tl!("This device's position isn't known yet."), false),
    }
}

/// The capture cross: dark with a light edge, to show over any map.
fn cross(painter: &egui::Painter, at: egui::Pos2, t: &Tokens) {
    let arm = 14.0;
    for (width, ink) in [(4.0, Color32::WHITE), (2.0, t.accent)] {
        let stroke = Stroke::new(width, ink);
        painter.line_segment([at - Vec2::new(arm, 0.0), at + Vec2::new(arm, 0.0)], stroke);
        painter.line_segment([at - Vec2::new(0.0, arm), at + Vec2::new(0.0, arm)], stroke);
    }
}

/// The bar's buttons, in order: Add Data, Capture, the Assistant once it is set up, and More,
/// with Layers first while Model Designer is in the place of the map, which has its button.
fn bar_buttons(app: &RustGisApp) -> Vec<Sheet> {
    let mut buttons = Vec::with_capacity(5);
    if app.mb.shown() {
        buttons.push(Sheet::Layers);
    }
    // Add Data has no sheet of its own.
    buttons.extend([Sheet::None, Sheet::Capture]);
    if assistant::setup(app) == assistant::Setup::Ready {
        buttons.push(Sheet::Assistant);
    }
    buttons.push(Sheet::More);
    buttons
}

/// The bar: one large button for each thing done most, the sheet's own button marked while its
/// sheet is up.
fn bar(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, shown: Sheet) {
    let ctx = ui.ctx().clone();
    let buttons = bar_buttons(app);
    ui.columns(buttons.len(), |cols| {
        for (col, button) in cols.iter_mut().zip(buttons) {
            let (icon, label) = match button {
                Sheet::Layers => ("contents", tl!("Layers")),
                Sheet::None => ("add_data", tl!("Add Data")),
                Sheet::Capture => ("vertices", tl!("Capture")),
                Sheet::Assistant => ("assistant", tl!("Assistant")),
                Sheet::More => ("command", tl!("More")),
                // Raised from the map's badge, never from the bar.
                Sheet::Attention => continue,
            };
            let on = button != Sheet::None && shown == button;
            if !bar_button(col, t, icon, label, on) {
                continue;
            }
            match button {
                Sheet::None => {
                    set_sheet(&ctx, Sheet::None);
                    run(app, "ui.addData", Value::Null);
                }
                _ if on => set_sheet(&ctx, Sheet::None),
                Sheet::Assistant => assistant::raise(&ctx, assistant::height(&ctx)),
                _ => set_sheet(&ctx, button),
            }
        }
    });
}

/// The Layers button at the top-right corner of `map`, a finger's size, marked while its sheet is
/// up. Says whether it was tapped.
fn layers_button(ui: &mut Ui, t: &Tokens, map: Rect, on: bool) -> bool {
    let rect = Rect::from_min_size(egui::pos2(map.max.x - TARGET - 8.0, map.min.y + 8.0), Vec2::splat(TARGET));
    let response = ui.interact(rect, egui::Id::unique("touch_layers_button"), Sense::click());
    // Painted, so named for screen readers (and tests).
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, tl!("Layers")));
    let response = response.on_hover_text(tl!("Layers"));
    let fill = if on {
        t.checked
    } else if response.is_pointer_button_down_on() {
        t.pressed
    } else {
        t.pane
    };
    ui.painter().rect(rect, CornerRadius::same(8), fill, Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
    let ink = if on { t.accent_text } else { t.icon };
    icons::paint(ui.painter(), Rect::from_center_size(rect.center(), Vec2::splat(24.0)), "contents", ink, t.accent);
    response.clicked()
}

/// The badge at the map's top-left corner saying how many rows need attention, which raises their
/// sheet. Says whether it was tapped.
fn attention_badge(ui: &mut Ui, t: &Tokens, map: Rect, count: usize, on: bool) -> bool {
    let label = RustGisApp::needs_attention_label(count);
    let text = ui.painter().layout_no_wrap(label.clone(), egui::FontId::proportional(14.0), if on { t.accent_text } else { t.text });
    // Clear of the Layers button at the other corner, the label cut short on a narrow map.
    let width = (text.size().x + 24.0).max(TARGET).min(map.width() - 2.0 * TARGET - 24.0).max(TARGET);
    let rect = Rect::from_min_size(map.min + Vec2::splat(8.0), Vec2::new(width, TARGET));
    let response = ui.interact(rect, egui::Id::unique("touch_attention_badge"), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, &label));
    let fill = if on {
        t.checked
    } else if response.is_pointer_button_down_on() {
        t.pressed
    } else {
        t.pane
    };
    ui.painter().rect(rect, CornerRadius::same(8), fill, Stroke::new(1.5, t.amber), egui::StrokeKind::Inside);
    let clip = ui.painter().with_clip_rect(rect.shrink2(Vec2::new(12.0, 0.0)));
    clip.galley(egui::pos2(rect.min.x + 12.0, rect.center().y - text.size().y / 2.0), text, t.text);
    response.clicked()
}

/// One of the bar's buttons, as wide as its column: the icon over the label. Says whether it
/// was tapped.
fn bar_button(ui: &mut Ui, t: &Tokens, icon: &str, label: &str, on: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), BAR), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, label));
    let response = response.on_hover_text(label);
    if on || response.is_pointer_button_down_on() {
        ui.painter().rect_filled(rect.shrink(4.0), CornerRadius::same(8), if on { t.checked } else { t.pressed });
    }
    let side = 26.0;
    let at = Rect::from_center_size(rect.center() - Vec2::new(0.0, 9.0), Vec2::splat(side));
    icons::paint(ui.painter(), at, icon, if on { t.accent_text } else { t.icon }, t.accent);
    let ink = if on { t.accent_text } else { t.text };
    ui.painter().text(rect.center() + Vec2::new(0.0, 19.0), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(12.0), ink);
    response.clicked()
}

/// A sheet's heading, with its drag handle and the button that lowers it. A swipe down on the
/// heading lowers the sheet too.
fn heading(ui: &mut Ui, t: &Tokens, title: &str) {
    if heading_row(ui, t, title, |_| {}) == Some(Swipe::Down) {
        set_sheet(ui.ctx(), Sheet::None);
    }
}

/// Which way a finger swiped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Swipe {
    Up,
    Down,
}

/// A sheet's heading: its title, its drag handle, the button that lowers the sheet, and before
/// that the sheet's own `buttons`, laid out right to left. Says which way a swipe on it went.
fn heading_row(ui: &mut Ui, t: &Tokens, title: &str, buttons: impl FnOnce(&mut Ui)) -> Option<Swipe> {
    // The drag is sensed under the heading's widgets, so the buttons still take their taps.
    let row = ui
        .scope_builder(egui::UiBuilder::new().id_salt("touch_heading").sense(Sense::drag()), |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(TARGET);
                // Not selectable, or a drag starting on the title would select it instead.
                ui.add(egui::Label::new(RichText::new(title).size(17.0).strong().color(t.text)).selectable(false));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(ui, t, "close", tl!("Close")) {
                        set_sheet(ui.ctx(), Sheet::None);
                    }
                    buttons(ui);
                });
            });
        })
        .response;
    let handle = Rect::from_center_size(egui::pos2(row.rect.center().x, row.rect.min.y + 4.0), Vec2::new(36.0, 4.0));
    ui.painter().rect_filled(handle, CornerRadius::same(2), t.border_strong);
    swiped(ui, &row)
}

/// Which way a drag on `row` that ended this frame went, when it went a finger's height or more
/// up or down, and further than sideways.
fn swiped(ui: &Ui, row: &egui::Response) -> Option<Swipe> {
    let id = egui::Id::unique("touch_swipe");
    // Where the finger went down on the row, kept from the press: egui lets go of it as the
    // finger lifts. A drag the system takes away (a call, an edge gesture) ends only with the
    // next finger lifted, so each press starts over.
    let (pressed, origin) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.press_origin()));
    if pressed {
        let from = origin.filter(|at| row.interact_rect.contains(*at));
        ui.data_mut(|d| {
            d.remove::<egui::Pos2>(id);
            if let Some(from) = from {
                d.insert_temp(id, from);
            }
        });
    }
    if !row.drag_stopped() {
        return None;
    }
    let from = ui.data_mut(|d| d.remove_temp::<egui::Pos2>(id));
    let moved = from.zip(row.interact_pointer_pos()).map(|(from, to)| to - from)?;
    match moved.y {
        y if y >= TARGET && y > moved.x.abs() => Some(Swipe::Down),
        y if -y >= TARGET && -y > moved.x.abs() => Some(Swipe::Up),
        _ => None,
    }
}

/// A square button of the smallest size a finger taps, showing an icon. Says whether it was
/// tapped.
fn icon_button(ui: &mut Ui, t: &Tokens, icon: &str, hint: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(TARGET), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, hint));
    let response = response.on_hover_text(hint);
    if response.is_pointer_button_down_on() {
        ui.painter().rect_filled(rect.shrink(4.0), CornerRadius::same(8), t.pressed);
    }
    icons::paint(ui.painter(), Rect::from_center_size(rect.center(), Vec2::splat(22.0)), icon, t.icon, t.accent);
    response.clicked()
}

/// A row of the Layers sheet: a feature or raster layer by its id, a tile layer by its place.
#[derive(Clone, Copy)]
enum Row {
    Layer(u32),
    Tile(usize),
}

/// Whether the project has more than one view (maps, layouts and an open Model Designer) to switch
/// between.
fn has_views(app: &RustGisApp) -> bool {
    app.session.project.maps.len() + app.session.project.layouts.len() + usize::from(app.mb.open) > 1
}

/// What a view chip brings into view.
enum View {
    Map,
    Layout,
    /// Model Designer, left open with its model (by Back to the map, say).
    Model,
}

/// The project's views, to switch between them where the desktop's tab strip isn't drawn: a chip
/// for each map, then each layout, then Model Designer while it is open, the one in view marked.
/// Nothing with one map, no layout and no Model Designer.
fn views(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    if !has_views(app) {
        return;
    }
    let (project, layout) = (&app.session.project, app.session.active_layout);
    // Model Designer, when it is up, covers every view: none is in view, so any chip leaves it.
    let covered = app.mb.shown();
    // Each view's name, what it is, and whether it is in view. Read first: a tap runs a command,
    // which changes them.
    let mut views: Vec<(String, View, bool)> = project
        .maps
        .iter()
        .enumerate()
        .map(|(i, m)| (m.name.clone(), View::Map, !covered && layout.is_none() && i == project.active_map))
        .collect();
    views.extend(project.layouts.iter().enumerate().map(|(i, l)| (l.name.clone(), View::Layout, !covered && layout == Some(i))));
    if app.mb.open {
        // As the desktop's tab names it.
        let model = if app.mb.name.trim().is_empty() { tl!("Untitled model").to_string() } else { app.mb.name.trim().to_string() };
        let name = rustgis_ui_egui::i18n::fmt("Model Designer: {name}", &[("name", &model)]);
        views.push((name, View::Model, covered));
    }
    egui::ScrollArea::horizontal().id_salt("touch_views").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.set_min_height(TARGET);
            for (name, view, on) in views {
                let text = RichText::new(i18n::shaped(&name)).size(15.0).color(if on { t.accent_text } else { t.text });
                let chip = egui::Button::new(text).fill(if on { t.checked } else { t.input }).min_size(Vec2::new(TARGET, TARGET - 8.0));
                if !ui.add(chip).clicked() || on {
                    continue;
                }
                // As the desktop's tab row does: the view chosen comes out from under Model Designer,
                // and Model Designer's chip brings its model back as it was left, over the view now
                // in sight (`ui.modelDesigner` with no name).
                app.mb.active = false;
                match view {
                    View::Model => run(app, "ui.modelDesigner", Value::Null),
                    View::Layout => run(app, "layout.activate", json!({"name": name})),
                    View::Map => {
                        if app.session.active_layout.is_some() {
                            run(app, "layout.close", Value::Null);
                        }
                        run(app, "map.activate", json!({"name": name}));
                    }
                }
            }
        });
    });
}

/// The Layers sheet: the project's views ([`views`]), then the active map's layers and its tile
/// layers, each list top first. A row's eye shows or hides its layer, its name makes it the one
/// acted on, and its last button zooms to it.
fn layers(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    heading(ui, t, tl!("Layers"));
    // Read first: a row's button runs a command, which changes the lists it is drawn from.
    let map = app.session.map();
    let active = app.session.active_layer;
    let picked = app.session.selected_tile();
    let mut rows: Vec<(Row, String, bool, bool)> =
        map.layers.iter().map(|l| (Row::Layer(l.id), l.name.clone(), l.visible, active == Some(l.id))).collect();
    rows.extend(map.tiles.iter().enumerate().map(|(i, tile)| (Row::Tile(i), tile.name.clone(), tile.visible, picked == Some(i))));
    if rows.is_empty() {
        views(app, ui, t);
        ui.label(RichText::new(tl!("This map has no layers yet. Add Data puts one on it.")).color(t.text_dim));
        ui.add_space(8.0);
        return;
    }
    // The views scroll with the rows: on a phone on its side the sheet is short, and together they
    // leave the list a finger's height at least.
    egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
        views(app, ui, t);
        for (row, name, visible, chosen) in rows {
            ui.horizontal(|ui| {
                ui.set_min_height(TARGET);
                let eye = if visible { tl!("Hide this layer") } else { tl!("Show this layer") };
                if toggle_button(ui, t, "eye", eye, visible) {
                    match row {
                        Row::Layer(id) => run(app, "layer.visibility", json!({"layer": id, "visible": !visible})),
                        Row::Tile(index) => run(app, "map.setTiles", json!({"index": index, "visible": !visible})),
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(ui, t, "zoom_full", tl!("Zoom to this layer")) {
                        match row {
                            Row::Layer(id) => run(app, "layer.zoomTo", json!({"layer": id})),
                            Row::Tile(index) => run(app, "map.zoomToTiles", json!({"index": index})),
                        }
                    }
                    // The name takes the room between the two buttons, cut short when it is long.
                    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), TARGET), Sense::click());
                    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, chosen, &name));
                    if chosen {
                        ui.painter().rect_filled(rect, CornerRadius::same(6), t.checked);
                    }
                    let ink = if visible { t.text } else { t.text_disabled };
                    let text = ui.painter().layout_no_wrap(rustgis_ui_egui::i18n::shaped(&name), egui::FontId::proportional(15.0), ink);
                    let clip = ui.painter().with_clip_rect(rect.shrink2(Vec2::new(8.0, 0.0)));
                    clip.galley(egui::pos2(rect.min.x + 8.0, rect.center().y - text.size().y / 2.0), text, ink);
                    if response.on_hover_text(rustgis_ui_egui::i18n::shaped(&name)).clicked() {
                        match row {
                            Row::Layer(id) => run(app, "layer.select", json!({"layer": id})),
                            Row::Tile(index) => run(app, "map.selectTiles", json!({"index": index})),
                        }
                    }
                });
            });
        }
    });
}

/// An icon button that shows a state: drawn dim when `on` is false. Says whether it was tapped.
fn toggle_button(ui: &mut Ui, t: &Tokens, icon: &str, hint: &str, on: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(TARGET), Sense::click());
    // Named for what a tap does, which says the state too.
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, hint));
    let response = response.on_hover_text(hint);
    if response.is_pointer_button_down_on() {
        ui.painter().rect_filled(rect.shrink(4.0), CornerRadius::same(8), t.pressed);
    }
    let ink = if on { t.icon } else { t.text_disabled };
    icons::paint(
        ui.painter(),
        Rect::from_center_size(rect.center(), Vec2::splat(22.0)),
        icon,
        ink,
        if on { t.accent } else { Color32::TRANSPARENT },
    );
    response.clicked()
}

/// How many replaced openings the Capture form and the Assistant sheet each keep, to say why their
/// late text isn't kept: an opening further back is said without a cause.
const MAX_OLDER: usize = 8;

/// What the Capture sheet holds between frames: the layer captured into, what is typed for the
/// next feature's fields (by field name), and the vertices placed so far of a line or polygon.
#[derive(Clone, Default)]
struct Form {
    /// The draft stays here, frozen, until the feature's actual result arrives.
    pending: rustgis_ui_egui::Slot<CaptureWrite>,
    /// The layer a chip chose; `None` follows the active layer. A layer is named here by its
    /// `Layer::instance_id`, not its id: ids start again in each map and each project, and a
    /// choice or a draft must never pass to another map's layer of the same id.
    layer: Option<u64>,
    /// The layer the fields were last shown for: what is typed, and what is drawn, belong to
    /// it alone.
    shown: Option<u64>,
    values: std::collections::BTreeMap<String, String>,
    /// The layer's feature template chosen for the next feature, by name: its defaults fill
    /// the fields the form leaves empty.
    template: Option<String>,
    /// The vertices of the line or polygon being drawn, as longitude and latitude, in order.
    vertices: Vec<(f64, f64)>,
    /// The date field whose calendar is open, by name, and the month it shows.
    calendar: Option<(String, form::Month)>,
    /// The sheet edits the shapes on the map instead of adding new ones.
    edit_mode: bool,
    /// The feature being edited, in Edit mode.
    editing: Option<edit::Editing>,
    /// Where the cross's place snapped to on the last frame, with snapping on.
    snap: Option<edit::Snapped>,
    /// The photos taken for the next feature, by where they were written. Kept when the layer
    /// changes: they are of the place, not of a layer.
    photos: Vec<std::path::PathBuf>,
    /// What [`Form::snap`] was found for: it is looked for again only when the cross moved, the
    /// map zoomed, the vertex being moved changed, the session changed or a layer's shapes did
    /// (a streamed layer's features put in place).
    snap_for: Option<SnapFor>,
    /// The height of the window the sheet was last drawn in: when it changes (the soft keyboard
    /// came or went), the field being typed in is scrolled back into view.
    window: f32,
    /// The system's text field open for one of the fields ([`Services::enter_text`]), until it
    /// closes.
    ///
    /// [`Services::enter_text`]: rustgis_ui_egui::Services::enter_text
    entering: Option<Entering>,
    /// The opening [`Form::entering`] replaced while it was still open: its last text can arrive
    /// after the next field was opened, and still belongs in its own field.
    replaced: Option<Entering>,
    /// Whether the opening that replaced [`Form::replaced`] was for the same field.
    replaced_again: bool,
    /// Openings pushed out of [`Form::replaced`] by a newer one, the last [`MAX_OLDER`] of them,
    /// each with whether the opening that replaced it was for the same field and whether its late
    /// text was already reported: their late text is kept out, and the notice names their field
    /// and why once per opening (#4569).
    older: Vec<Older>,
    /// Openings retired when a feature was saved: their late text stays out of the next feature,
    /// and a late change that missed the save is said once.
    retired: Vec<Retired>,
    /// The id of a late opening whose text was said not to be kept: it is said once.
    late_said: Option<String>,
    /// How many times the system's text field was opened: each opening's id is its own.
    entries: u64,
}

struct CaptureWrite {
    done: rustgis_ui_egui::Slot<rustgis_ui_egui::Landed>,
    layer: u32,
    instance: u64,
    opened: u64,
    map: u64,
    kind: GeometryType,
    state: u64,
    photos: Option<(String, bool, usize)>,
}
impl CaptureWrite {
    fn current(&self, app: &RustGisApp) -> bool {
        app.session.opened == self.opened
            && app.session.map().instance_id() == self.map
            && app.session.map().layer(self.layer).is_some_and(|l| l.instance_id() == self.instance)
    }
}
fn capture_slot(ctx: &egui::Context) -> rustgis_ui_egui::Slot<CaptureWrite> {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Form>(egui::Id::unique("touch_capture")).pending.clone())
}
fn capture_waiting(form: &Form) -> bool {
    form.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some()
}
fn follow_capture(app: &mut RustGisApp, ctx: &egui::Context) {
    let slot = capture_slot(ctx);
    let answer = {
        let mut pending = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let answer = pending.as_ref().and_then(|p| p.done.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take());
        if answer.is_some() { pending.take().zip(answer) } else { None }
    };
    let Some((write, answer)) = answer else {
        return;
    };
    let mut state = form(ctx);
    if !std::sync::Arc::ptr_eq(&slot, &state.pending) {
        return;
    }

    let current = write.current(app);
    let saved = capture_completed(app, &write, answer);
    if current && state.shown == Some(write.instance) {
        if saved {
            state.saved();
        } else {
            // Selection may have moved while saving: retain this draft on its own layer.
            state.layer = Some(write.instance);
        }
    }
    set_form(ctx, state);
}
fn capture_completed(app: &mut RustGisApp, write: &CaptureWrite, answer: rustgis_ui_egui::Landed) -> bool {
    if !write.current(app) {
        return false;
    }
    if !matches!(answer, rustgis_ui_egui::Landed::Ran(Ok(_))) {
        // An intervening edit may have used the new field; an older failure must keep it.
        if let Some((field, true, _)) = &write.photos
            && app.session.state() == write.state
            && app.run_by_user("edit.deleteField", json!({"layer":write.layer,"field":field})).is_ok()
        {
            app.session.notify(i18n::fmt("The {field} field added for it was taken away again.", &[("field", field)]), false);
        }
        return false;
    }
    let name = app.session.map().layer(write.layer).map(|l| l.name.as_str()).unwrap_or_default();
    let added = match write.kind {
        GeometryType::Polyline => i18n::fmt("Added a line to {layer}.", &[("layer", name)]),
        GeometryType::Polygon => i18n::fmt("Added a polygon to {layer}.", &[("layer", name)]),
        _ => i18n::fmt("Added a point to {layer}.", &[("layer", name)]),
    };
    let added = match &write.photos {
        Some((field, _, count)) => i18n::fmt(
            "{added} Its {n} photo(s) are named in its {field} field.",
            &[("added", &added), ("n", &count.to_string()), ("field", field)],
        ),
        None => added,
    };
    app.session.notify(added, false);
    true
}

/// The system's text field open for a field of the Capture form.
#[derive(Clone, Debug, PartialEq)]
struct Entering {
    /// The id it was opened with ([`entry_id`]).
    id: String,
    /// The layer whose field it is, by `Layer::instance_id`.
    instance: u64,
    /// The field's name.
    field: String,
}

/// An opening pushed out of [`Form::replaced`]: kept so its late text's notice names its field
/// and why it wasn't kept, at most once per opening (#4569).
#[derive(Clone, Debug, PartialEq)]
struct Older {
    entering: Entering,
    again: bool,
    said: bool,
}

/// A text-field opening retired when a feature was saved: its late text belongs to the saved
/// feature and cannot enter the next one, and a change that missed the save is said once.
#[derive(Clone, Debug, PartialEq)]
struct Retired {
    /// The id it was opened with ([`entry_id`]).
    id: String,
    /// The field's name.
    field: String,
    /// What the form held for `field` when the feature was saved.
    saved: String,
    /// Whether a late change for this opening has already been reported.
    said: bool,
}

impl Form {
    /// The form for the layer `instance`: what was typed or drawn for another layer is dropped,
    /// so one layer's text never goes into another's field of the same name, nor its vertices
    /// into another's feature.
    fn for_layer(mut self, instance: u64) -> Form {
        if self.shown != Some(instance) {
            self.values.clear();
            self.vertices.clear();
            self.template = None;
            self.calendar = None;
            self.editing = None;
            self.snap = None;
            self.snap_for = None;
            self.shown = Some(instance);
        }
        self
    }

    /// Takes what the system's text field sent back: the text of the one this form opened goes
    /// in its field as it changes, until it closes, while Capture still adds to that field's layer
    /// and the layer still has the field. Text that no longer has its field is said, once, and
    /// what follows it let go. What an earlier opening sends (its close, arriving after the field
    /// was opened again) belongs to no field here. The last text of an opening replaced by the
    /// next one goes in its own field when that is another field still there; otherwise, and for
    /// text of an opening this form no longer knows, it is said once. An opening retired when a
    /// feature was saved never fills the next one, and a late change that missed the save is said
    /// once.
    fn take_typed(&mut self, app: &mut RustGisApp, typed: Vec<Typed>) {
        for typed in typed {
            if let Some(pos) =
                self.retired.iter().position(|r| matches!(&typed, Typed::Text { id, .. } | Typed::Closed { id, .. } if *id == r.id))
            {
                match typed {
                    Typed::Text { id, text } => {
                        if let Some(retired) = self.retired.get_mut(pos)
                            && !retired.said
                            && text != retired.saved
                        {
                            retired.said = true;
                            if self.late_said.as_deref() != Some(id.as_str()) {
                                self.late_said = Some(id);
                                app.session.notify(
                                    i18n::fmt(
                                        "What was typed for {field} wasn't kept: the feature was saved while it was typed.",
                                        &[("field", retired.field.as_str())],
                                    ),
                                    true,
                                );
                            }
                        }
                    }
                    Typed::Closed { .. } => {
                        self.retired.remove(pos);
                    }
                }
                continue;
            }
            if let Some(old) =
                self.replaced.clone().filter(|r| matches!(&typed, Typed::Text { id, .. } | Typed::Closed { id, .. } if *id == r.id))
            {
                match typed {
                    Typed::Text { id, text } => {
                        let elsewhere = self.entering.as_ref().is_none_or(|e| e.instance != old.instance || e.field != old.field);
                        if elsewhere && self.has_field(app, &old) {
                            self.values.insert(old.field, text);
                        } else if self.values.get(&old.field).map_or(!text.is_empty(), |v| *v != text) {
                            self.replaced = None;
                            self.late_said = Some(id);
                            let vars = [("field", old.field.as_str())];
                            let said = if elsewhere {
                                i18n::fmt("What was typed for {field} wasn't kept: another field was opened while it was typed.", &vars)
                            } else {
                                i18n::fmt("What was typed for {field} wasn't kept: the field was opened again while it was typed.", &vars)
                            };
                            Self::keep_older(&mut self.older, old, !elsewhere, true);
                            app.session.notify(said, true);
                        }
                    }
                    Typed::Closed { .. } => {
                        // Closed, it is kept with the older openings: text sent after its close is
                        // said for its field too.
                        if let Some(gone) = self.replaced.take() {
                            Self::keep_older(&mut self.older, gone, self.replaced_again, false);
                        }
                    }
                }
                continue;
            }
            // An opening older than the one replaced: its field is named while it is one of the
            // last kept, as for the opening just replaced, whether a field is open or not (#4569).
            if let Some(old) =
                self.older.iter_mut().find(|o| matches!(&typed, Typed::Text { id, .. } | Typed::Closed { id, .. } if *id == o.entering.id))
            {
                if let Typed::Text { id, text } = typed
                    && !text.is_empty()
                    && !old.said
                {
                    old.said = true;
                    self.late_said = Some(id);
                    let vars = [("field", old.entering.field.as_str())];
                    let said = if old.again {
                        i18n::fmt("What was typed for {field} wasn't kept: the field was opened again while it was typed.", &vars)
                    } else {
                        i18n::fmt("What was typed for {field} wasn't kept: another field was opened while it was typed.", &vars)
                    };
                    app.session.notify(said, true);
                }
                continue;
            }
            if let Some(open) =
                self.entering.clone().filter(|e| matches!(&typed, Typed::Text { id, .. } | Typed::Closed { id, .. } if *id == e.id))
            {
                match typed {
                    Typed::Text { id, text } => {
                        if self.has_field(app, &open) {
                            self.values.insert(open.field, text);
                        } else {
                            self.entering = None;
                            // What follows it is let go: not said again once another field is opened.
                            self.late_said = Some(id);
                            app.session.notify(
                                i18n::fmt(
                                    "What was typed for {field} wasn't kept: Capture no longer adds to its layer, or the layer no longer has the field.",
                                    &[("field", &open.field)],
                                ),
                                true,
                            );
                        }
                    }
                    Typed::Closed { .. } => self.entering = None,
                }
                continue;
            }
            // An opening further back than the ones kept: which field it was isn't known, and
            // no cause is named, whether another field is open or not (#4569).
            if let Typed::Text { id, text } = typed
                && !text.is_empty()
                && self.late_said.as_deref() != Some(id.as_str())
            {
                app.session
                    .notify(tl!("What was typed wasn't kept: the field was opened again, or another field was, while it was typed."), true);
                self.late_said = Some(id);
            }
        }
    }

    /// Whether Capture still adds to the layer of the field `opened` was for, and the layer still
    /// has that field.
    fn has_field(&self, app: &RustGisApp, opened: &Entering) -> bool {
        let here = capture_layer(app, self).filter(|t| t.instance == opened.instance && self.shown == Some(t.instance));
        here.and_then(|t| app.session.map().layer(t.id)).is_some_and(|l| l.dataset.field_index(&opened.field).is_some())
    }

    /// Keeps `entering`, an opening no longer open nor the one just replaced, among the last
    /// [`MAX_OLDER`], with whether the opening after it was for the same field and whether its
    /// late text was already reported.
    fn keep_older(older: &mut Vec<Older>, entering: Entering, again: bool, said: bool) {
        if older.len() == MAX_OLDER {
            older.remove(0);
        }
        older.push(Older { entering, again, said });
    }

    /// The form after a feature was saved, however the save was answered: nothing of the saved
    /// feature stays for the next one. The field still open and the ones it replaced are retired so
    /// their late text cannot enter the next feature, and a late change that missed the save is
    /// said once.
    fn saved(&mut self) {
        const MAX_RETIRED: usize = MAX_OLDER + 2;
        let older = std::mem::take(&mut self.older).into_iter().map(|o| (o.entering, o.said));
        let active = [self.entering.take(), self.replaced.take()].into_iter().flatten().map(|e| (e, false));
        for (entry, said) in older.chain(active) {
            let saved =
                if self.shown == Some(entry.instance) { self.values.get(&entry.field).cloned().unwrap_or_default() } else { String::new() };
            self.retired.retain(|r| r.id != entry.id);
            self.retired.push(Retired { id: entry.id, field: entry.field, saved, said });
        }
        if self.retired.len() > MAX_RETIRED {
            let drop_count = self.retired.len() - MAX_RETIRED;
            self.retired.drain(..drop_count);
        }
        self.values.clear();
        self.vertices.clear();
        self.photos.clear();
    }
}

/// The id the system's text field is opened with for the form's field `index` of the layer
/// `instance` (`Layer::instance_id`), the `n`th time it was opened: an answer for one layer's
/// field never fills another's, nor an earlier opening's close ends a later one. No name of the
/// user's goes in it, so it never holds a tab, which would end it on the event's line.
fn entry_id(instance: u64, index: usize, n: u64) -> String {
    format!("capture:{instance}:{index}:{n}")
}

impl Form {
    /// Places a vertex of the shape being drawn at `at`, unless the last one is there already
    /// (the button tapped twice with the map not moved): a vertex on the one before it adds
    /// nothing to the shape, and two of three in one place make a polygon of no area. Says
    /// whether it was placed.
    fn place(&mut self, at: (f64, f64)) -> bool {
        if self.vertices.last() == Some(&at) {
            return false;
        }
        self.vertices.push(at);
        true
    }
}

/// What the cross's place was snapped for: its place, the vertex being moved, the session's
/// revision, the layers' geometry revisions summed (a streamed layer's features are put in place
/// by the map view without a change to the session), the map's resolution and whether snapping
/// was on.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SnapFor {
    at: Option<(f64, f64)>,
    moving: Option<(u32, usize, rustgis_ui_egui::rustgis_engine::data::VertexId)>,
    revision: u64,
    shapes: u64,
    res: f64,
    on: bool,
}

/// The map's layers' geometry revisions, summed: it moves whenever a layer's shapes change.
fn shapes(app: &RustGisApp) -> u64 {
    app.session.map().layers.iter().fold(0u64, |sum, l| sum.wrapping_add(l.geometry_rev))
}

fn form(ctx: &egui::Context) -> Form {
    ctx.data(|d| d.get_temp(egui::Id::unique("touch_capture"))).unwrap_or_default()
}

fn set_form(ctx: &egui::Context, form: Form) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("touch_capture"), form));
}

use rustgis_ui_egui::rustgis_engine::data::GeometryType;

/// A layer a feature can be captured into.
#[derive(Clone)]
struct Target {
    id: u32,
    name: String,
    instance: u64,
    kind: GeometryType,
}

/// The map's point, line and polygon layers, top first: what a feature can be captured into.
fn capture_layers(app: &RustGisApp) -> Vec<Target> {
    app.session
        .map()
        .layers
        .iter()
        .filter(|l| matches!(l.geometry_type(), GeometryType::Point | GeometryType::Polyline | GeometryType::Polygon))
        .map(|l| Target { id: l.id, name: l.name.clone(), instance: l.instance_id(), kind: l.geometry_type() })
        .collect()
}

/// The layer the Capture sheet captures into: the one chosen in it while it is still a layer of
/// this map that takes features, else the active layer when it is one, else the top such layer.
fn capture_layer(app: &RustGisApp, form: &Form) -> Option<Target> {
    let layers = capture_layers(app);
    let pending = form.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().map(|p| p.instance);
    if let Some(instance) = pending {
        return layers.into_iter().find(|l| l.instance == instance);
    }
    let chosen = form.layer.and_then(|instance| layers.iter().find(|l| l.instance == instance));
    let active = app.session.active_layer.and_then(|id| layers.iter().find(|l| l.id == id));
    chosen.or(active).or(layers.first()).cloned()
}

/// The Capture sheet's rows, for its height: its layers, its fields, where the cross is, and
/// its buttons (two rows of them for a line or polygon).
fn capture_rows(app: &RustGisApp, ctx: &egui::Context) -> usize {
    let state = form(ctx);
    let Some(target) = capture_layer(app, &state) else {
        return 2;
    };
    let layer = app.session.map().layer(target.id);
    let fields = layer
        .map_or(0, |l| own_fields(l).count() + usize::from(!l.design.templates.is_empty()) + usize::from(!form::required(l).is_empty()));
    // The mode row, then in Edit mode its words, its buttons and the layers; else the form.
    if state.edit_mode {
        let buttons = match (state.editing, target.kind) {
            (None, _) => 1,
            (Some(_), GeometryType::Point) => 2,
            (Some(_), _) => 3,
        };
        return 4 + buttons + usize::from(app.locate) + usize::from(!state.photos.is_empty());
    }
    // A date and time's calendar has its Now row too.
    let calendar = match (&state.calendar, layer) {
        (Some((name, _)), Some(l)) => {
            let timed =
                l.dataset.fields.iter().any(|f| &f.name == name && f.ty == rustgis_ui_egui::rustgis_engine::data::FieldType::DateTime);
            form::CALENDAR_ROWS + usize::from(timed)
        }
        _ => 0,
    };
    let averaging = usize::from(app.locate && track::field(ctx).averaging.is_some());
    let photo_row = usize::from(app.services.take_photo.is_some() || !state.photos.is_empty());
    1 + averaging + photo_row + fields + calendar + if target.kind == GeometryType::Point { 3 } else { 4 } + usize::from(app.locate)
}

/// A value typed for a field, as the command takes it: a number for a field of numbers, a truth
/// value for a yes/no field, the text otherwise. Nothing typed is no value. Text that isn't a
/// number, in a field of numbers, is an error here: the command would store nothing for it, and
/// the feature would be saved without what was typed.
fn typed(text: &str, ty: rustgis_ui_egui::rustgis_engine::data::FieldType) -> Result<Value, ()> {
    use rustgis_ui_egui::rustgis_engine::data::FieldType;
    let text = text.trim();
    if text.is_empty() {
        return Ok(Value::Null);
    }
    match ty {
        FieldType::Integer => text.parse::<i64>().map(Value::from).map_err(|_| ()),
        FieldType::Double => text.parse::<f64>().ok().filter(|n| n.is_finite()).map(Value::from).ok_or(()),
        FieldType::Boolean => match text {
            "true" => Ok(Value::from(true)),
            "false" => Ok(Value::from(false)),
            _ => Err(()),
        },
        // A date the field can't hold is refused by the command, by name.
        FieldType::Text | FieldType::Date | FieldType::DateTime => Ok(Value::from(text)),
    }
}

/// Where the cross is: the middle of the map, as longitude and latitude. `None` where the map's
/// projection has no such place for it (the middle of the view is off the projected world).
fn cross_place(app: &RustGisApp) -> Option<(f64, f64)> {
    let map = app.session.map();
    map.to_lonlat(map.camera.center).map(|at| (at.x, at.y))
}

/// The fewest vertices a feature of `kind` is drawn with.
fn fewest(kind: GeometryType) -> usize {
    match kind {
        GeometryType::Polygon => 3,
        GeometryType::Polyline => 2,
        _ => 1,
    }
}

/// The GeoJSON geometry of a feature of `kind` through `vertices` (longitude and latitude, in
/// order): a point at the first, a line through them, or a polygon whose ring closes on the
/// first. A polygon closed by hand (its last vertex placed on its first) is not closed twice.
/// `None` with fewer than the kind needs.
fn geometry(kind: GeometryType, vertices: &[(f64, f64)]) -> Option<Value> {
    let vertices = match vertices {
        [first, middle @ .., last] if kind == GeometryType::Polygon && first == last && !middle.is_empty() => {
            &vertices[..vertices.len() - 1]
        }
        _ => vertices,
    };
    if vertices.len() < fewest(kind) {
        return None;
    }
    let at = |(lon, lat): &(f64, f64)| json!([lon, lat]);
    match kind {
        GeometryType::Point => vertices.first().map(|v| json!({"type": "Point", "coordinates": at(v)})),
        GeometryType::Polyline => Some(json!({"type": "LineString", "coordinates": vertices.iter().map(at).collect::<Vec<_>>()})),
        GeometryType::Polygon => {
            let mut ring: Vec<Value> = vertices.iter().map(at).collect();
            ring.push(at(vertices.first()?));
            Some(json!({"type": "Polygon", "coordinates": [ring]}))
        }
        GeometryType::None => None,
    }
}

/// Adds a feature to layer `id` with `geometry` and what the form holds, turning editing on for
/// the map first when it is off (and saying so). Says whether it was added. It isn't, and the
/// reason is said, when a field of numbers holds text that isn't one, or when the command
/// refuses.
fn add_feature(app: &mut RustGisApp, id: u32, form: &Form, geometry: Value) -> bool {
    let Some(layer) = app.session.map().layer(id) else { return false };
    if capture_waiting(form) {
        return false;
    }
    let (instance, kind) = (layer.instance_id(), layer.geometry_type());
    let mut attributes = serde_json::Map::new();
    let mut not_numbers = Vec::new();
    for field in own_fields(layer) {
        let Some(text) = form.values.get(&field.name) else { continue };
        match typed(text, field.ty) {
            Ok(Value::Null) => {}
            Ok(value) => {
                attributes.insert(field.name.clone(), value);
            }
            Err(()) => not_numbers.push(field.name.clone()),
        }
    }
    if !not_numbers.is_empty() {
        let fields = not_numbers.join(", ");
        app.session.notify(
            rustgis_ui_egui::i18n::fmt("Nothing was added. Not a value the field can hold, in: {fields}.", &[("fields", &fields)]),
            true,
        );
        return false;
    }
    // A field a rule requires, left empty and not filled by the template or the subtype chosen,
    // is named here: the rule's own refusal would only quote its expression.
    let empty: Vec<String> = form::required(layer)
        .into_iter()
        .filter(|name| !attributes.contains_key(name) && !defaulted(layer, form, name))
        // The photos taken fill the photos field.
        .filter(|name| form.photos.is_empty() || photos::field(layer).as_deref() != Some(name.as_str()))
        .map(|name| layer.dataset.fields.iter().find(|f| f.name == name).map_or(name.clone(), |f| f.display().to_string()))
        .collect();
    if !empty.is_empty() {
        let fields = empty.join(", ");
        app.session.notify(rustgis_ui_egui::i18n::fmt("Nothing was added. Fill in: {fields}.", &[("fields", &fields)]), true);
        return false;
    }
    if !app.session.map().editing.settings.enabled {
        if app.run_by_user("edit.enable", json!({"on": true})).is_err() {
            return false;
        }
        app.session.notify(tl!("Editing was turned on for this map."), false);
    }
    // The photos taken for it go in the layer's photos field, made when it has none.
    let mut photos_in = None;
    if !form.photos.is_empty() {
        let Some((field, made)) = photos::ensure_field(app, id) else { return false };
        // After what was typed in the field, if it was.
        let typed = attributes.get(&field).and_then(Value::as_str).unwrap_or_default().to_string();
        let (text, count) = photos::joined(&typed, &form.photos);
        attributes.insert(field.clone(), json!(text));
        photos_in = Some((field, made, count));
    }
    let mut feature = json!({"layer": id, "geometry": geometry, "attributes": attributes});
    // A template chosen while the layer still has it: one removed since is not asked for.
    let template = form
        .template
        .as_ref()
        .filter(|name| app.session.map().layer(id).is_some_and(|l| l.design.templates.iter().any(|t| &t.name == *name)));
    if let Some(name) = template {
        feature["template"] = json!(name);
    }
    let done = rustgis_ui_egui::Slot::default();
    let write = CaptureWrite {
        done: done.clone(),
        layer: id,
        instance,
        opened: app.session.opened,
        map: app.session.map().instance_id(),
        kind,
        state: app.session.state(),
        photos: photos_in,
    };
    let result = app.add_map_feature_by_user(feature, done.clone());
    let answer = done.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    if let Some(answer) = answer {
        capture_completed(app, &write, answer)
    } else {
        if result.is_ok() {
            *form.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(write);
        }
        false
    }
}

/// The fields a form asks for: the layer's own, as a joined one is read-only (#4161).
fn own_fields(layer: &rustgis_ui_egui::rustgis_engine::map::Layer) -> impl Iterator<Item = &rustgis_ui_egui::rustgis_engine::data::Field> {
    layer.dataset.fields.iter().filter(|f| layer.joined_by(&f.name).is_none())
}

/// Whether the field `name` of a new feature takes a value from what the form chose: the default
/// of the feature template chosen, or of the subtype its subtype field holds.
fn defaulted(layer: &rustgis_ui_egui::rustgis_engine::map::Layer, form: &Form, name: &str) -> bool {
    let has = |defaults: &[(String, rustgis_ui_egui::rustgis_engine::data::Value)]| {
        defaults.iter().any(|(field, value)| field.eq_ignore_ascii_case(name) && !value.is_null())
    };
    let template = form.template.as_ref().and_then(|t| layer.design.templates.iter().find(|x| &x.name == t));
    // The subtype the form chose, or else the one the template gives, as the engine reads it.
    let subtype = layer.design.subtypes.as_ref().and_then(|s| {
        let typed = form.values.iter().find(|(field, v)| field.eq_ignore_ascii_case(&s.field) && !v.trim().is_empty());
        let code = match typed {
            Some((_, v)) => v.trim().parse::<i64>().ok()?,
            None => template?.defaults.iter().find(|(field, _)| field.eq_ignore_ascii_case(&s.field))?.1.as_f64()? as i64,
        };
        s.subtypes.iter().find(|x| x.code == code)
    });
    template.is_some_and(|t| has(&t.defaults)) || subtype.is_some_and(|s| has(&s.defaults))
}

/// Adds a point to layer `id` where the middle of the map is (where it snapped to, with snapping
/// on), with what the form holds. A cross on no place of the map's projection adds none, and says
/// so.
fn add_point(app: &mut RustGisApp, id: u32, form: &Form) -> bool {
    let Some(at) = form.snap.map(|s| (s.lon, s.lat)).or_else(|| cross_place(app)) else {
        app.session.notify(tl!("Nothing was added: the cross is off the map. Move the map under it."), true);
        return false;
    };
    match geometry(GeometryType::Point, &[at]) {
        Some(point) => add_feature(app, id, form, point),
        None => false,
    }
}

/// The values a field takes from a list, as (what is stored, what is shown): the codes of its
/// coded-value domain, the layer's subtypes for the subtype field, or yes and no for a yes/no
/// field. `None` for a field that is typed into.
fn choices(
    layer: &rustgis_ui_egui::rustgis_engine::map::Layer,
    field: &rustgis_ui_egui::rustgis_engine::data::Field,
) -> Option<Vec<(String, String)>> {
    use rustgis_ui_egui::rustgis_engine::data::FieldType;
    use rustgis_ui_egui::rustgis_engine::map::design::DomainKind;
    let same = |name: &str| name.eq_ignore_ascii_case(&field.name);
    if let Some(subtypes) = layer.design.subtypes.as_ref().filter(|s| same(&s.field)) {
        return Some(subtypes.subtypes.iter().map(|s| (s.code.to_string(), s.name.clone())).collect());
    }
    if let Some(DomainKind::Coded(codes)) = layer.design.domains.iter().find(|d| same(&d.field)).map(|d| &d.kind) {
        // A code of no text is left out: it would be stored as nothing, and its chip would show
        // as chosen whenever nothing is.
        let list: Vec<(String, String)> = codes
            .iter()
            .map(|(code, says)| (code.to_string(), says))
            .filter(|(code, _)| !code.is_empty())
            .map(|(code, says)| if says.trim().is_empty() { (code.clone(), code) } else { (code, says.clone()) })
            .collect();
        // A list with nothing left to offer is no list: the field is typed into.
        if !list.is_empty() {
            return Some(list);
        }
    }
    (field.ty == FieldType::Boolean)
        .then(|| vec![("true".to_string(), tl!("Yes").to_string()), ("false".to_string(), tl!("No").to_string())])
}

/// A coded domain's codes with their descriptions, as (what is stored, what is shown); none for a
/// range.
fn described(domain: &rustgis_ui_egui::rustgis_engine::map::design::Domain) -> Vec<(String, String)> {
    use rustgis_ui_egui::rustgis_engine::map::design::DomainKind;
    match &domain.kind {
        DomainKind::Coded(codes) => codes.iter().map(|(code, says)| (form::stored(code), says.clone())).collect(),
        DomainKind::Range { .. } => Vec::new(),
    }
}

/// The limits of a field's range domain, when it has one.
fn range_of(layer: &rustgis_ui_egui::rustgis_engine::map::Layer, field: &str) -> Option<(f64, f64)> {
    use rustgis_ui_egui::rustgis_engine::map::design::DomainKind;
    layer.design.domains.iter().find(|d| d.field.eq_ignore_ascii_case(field)).and_then(|d| match d.kind {
        DomainKind::Range { min, max } => Some((min, max)),
        DomainKind::Coded(_) => None,
    })
}

/// A row of chips, one for each of `list` (what is stored, what is shown), scrolled sideways when
/// it is wider than the sheet. The one whose stored value is `value` is marked; tapping another
/// makes it the value, and tapping the marked one empties the value, so "nothing chosen" shows
/// as no chip marked.
fn chips(ui: &mut Ui, t: &Tokens, salt: impl egui::AsIdSalt, list: &[(String, String)], value: &mut String) {
    egui::ScrollArea::horizontal().id_salt(salt).show(ui, |ui| {
        ui.horizontal(|ui| {
            for (stored, shown) in list {
                let on = stored == value;
                let text = RichText::new(shown).size(15.0).color(if on { t.accent_text } else { t.text });
                let chip = egui::Button::new(text).fill(if on { t.checked } else { t.input }).min_size(Vec2::new(TARGET, TARGET - 8.0));
                if ui.add(chip).clicked() {
                    *value = if on { String::new() } else { stored.clone() };
                }
            }
        });
    });
}

/// Draws the line or polygon being captured over the map: its vertices, the line through them,
/// and a thinner one on to the cross, where the next vertex would go (and, for a polygon, back to
/// the first).
fn sketch(app: &RustGisApp, painter: &egui::Painter, cross: egui::Pos2, t: &Tokens, ctx: &egui::Context) {
    let state = form(ctx);
    let Some(target) = capture_layer(app, &state) else { return };
    if target.kind == GeometryType::Point || state.vertices.is_empty() {
        return;
    }
    // A vertex the view doesn't show (behind the globe) breaks the line there.
    let placed: Vec<Option<egui::Pos2>> = state.vertices.iter().map(|(lon, lat)| app.lonlat_to_screen(*lon, *lat)).collect();
    for pair in placed.windows(2) {
        if let [Some(a), Some(b)] = pair {
            painter.line_segment([*a, *b], Stroke::new(5.0, Color32::WHITE));
            painter.line_segment([*a, *b], Stroke::new(3.0, t.accent));
        }
    }
    let next = Stroke::new(1.5, t.accent);
    if let Some(Some(last)) = placed.last() {
        painter.line_segment([*last, cross], next);
    }
    if target.kind == GeometryType::Polygon
        && placed.len() > 1
        && let Some(Some(first)) = placed.first()
    {
        painter.line_segment([cross, *first], next);
    }
    for at in placed.into_iter().flatten() {
        painter.circle(at, 5.0, Color32::WHITE, Stroke::new(2.0, t.accent));
    }
}

/// A button of the Capture sheet, `width` wide and a finger tall: filled with the accent when it
/// is the one to tap next. Says whether it was tapped.
fn action(ui: &mut Ui, t: &Tokens, label: &str, width: f32, main: bool, enabled: bool) -> bool {
    let text = RichText::new(label).size(16.0).color(if main { t.on_accent } else { t.text });
    let button = egui::Button::new(text).fill(if main { t.accent } else { t.input }).wrap();
    ui.add_enabled_ui(enabled, |ui| ui.add_sized(Vec2::new(width, TARGET), button)).inner.clicked()
}

/// The Capture sheet: the layer to capture into, where the cross is, the buttons that capture
/// there, and a field for each of the layer's attributes. A point is added where the cross is.
/// A line or polygon is drawn a vertex at a time and added by Finish. Keep the actions pinned
/// while at least one field row fits below them. A shorter sheet scrolls as a single body.
fn capture(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    heading(ui, t, tl!("Capture"));
    let ctx = ui.ctx().clone();
    let waiting = capture_slot(&ctx).lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some();
    if waiting {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tl!("Saving feature… Draft kept until the edit finishes."));
        });
    }
    ui.add_enabled_ui(!waiting, |ui| {
        let available = ui.available_height();
        let crowded = ctx.egui_wants_keyboard_input() && available < CROWDED_ROWS * TARGET;
        // Measure the drawn controls so location, edit mode and wrapped labels all count.
        let layout_id = egui::Id::unique("touch_capture_layout");
        let previous = ctx.data(|data| data.get_temp::<(f32, bool)>(layout_id));
        let form_room = TARGET + ui.spacing().item_spacing.y;
        let fits = |actions_height| actions_height + form_room <= available;
        let scroll_all = crowded || previous.is_none_or(|(height, _)| !fits(height));
        let layout_changed = previous.is_none_or(|(_, scrolled)| scrolled != scroll_all);
        let height = if scroll_all {
            egui::ScrollArea::vertical()
                .auto_shrink([false, true])
                .show(ui, |ui| capture_body(app, ui, t, crowded, true, layout_changed))
                .inner
        } else {
            capture_body(app, ui, t, crowded, false, layout_changed)
        };
        ctx.data_mut(|data| data.insert_temp(layout_id, (height, scroll_all)));
        if scroll_all != (crowded || !fits(height)) {
            ctx.request_repaint();
        }
    });
}

/// Draws the Capture controls and form once, then returns the height needed to pin the controls.
fn capture_body(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, crowded: bool, scroll_all: bool, layout_changed: bool) -> f32 {
    let start = ui.next_widget_position().y;
    let ctx = ui.ctx().clone();
    let mut state = form(&ctx);
    let layers = capture_layers(app);
    let Some(target) = capture_layer(app, &state) else {
        ui.label(RichText::new(tl!("This map has no layer to capture into. Add Data puts one on it.")).color(t.text_dim));
        ui.add_space(8.0);
        return ui.next_widget_position().y - start;
    };
    state = state.for_layer(target.instance);
    // A template chosen and since removed from the layer is let go, and said, before a button can
    // add a feature without the defaults the form still seemed to promise: nothing is added on
    // the frame that finds it, so the next tap is made knowing.
    let on_layer = |name: &String| app.session.map().layer(target.id).is_some_and(|l| l.design.templates.iter().any(|t| &t.name == name));
    let stale = state.template.clone().filter(|name| !on_layer(name));
    if let Some(gone) = &stale {
        state.template = None;
        app.session.notify(rustgis_ui_egui::i18n::fmt("The template {name} is no longer on this layer.", &[("name", gone)]), false);
    }
    let fresh = stale.is_none();
    // The feature being edited, while it is still there (an undo may have taken it away).
    let picked = state.editing.and_then(|e| edit::row_of(app, target.id, e.feature).map(|row| (row, e)));
    // A picked vertex an Undo moved or took away is let go.
    let picked = picked.map(|(row, e)| (row, e.checked(edit::shape_ref(app, target.id, row).as_deref())));
    state.editing = picked.map(|(_, e)| e);
    // Photos the camera took: for the feature being edited, attached to it now; else kept for
    // the next feature.
    if !capture_waiting(&state) && !app.photos.is_empty() {
        let taken = std::mem::take(&mut app.photos);
        match picked.filter(|_| state.edit_mode) {
            Some((row, _)) => {
                // Not attached (the refusal is said): where the photos are kept is said too, and
                // they stay in the form, for the next feature or to try again.
                if !photos::attach(app, target.id, row, &taken) {
                    let kept = taken.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ");
                    app.session.notify(
                        rustgis_ui_egui::i18n::fmt("The photo wasn't attached to the feature. It is kept at {paths}.", &[("paths", &kept)]),
                        true,
                    );
                    state.photos.extend(taken);
                }
            }
            None => state.photos.extend(taken),
        }
    }
    // The cross's place, snapped with snapping on: a vertex being moved doesn't snap to itself.
    let moving = picked.filter(|_| state.edit_mode).and_then(|(row, e)| e.vertex.map(|v| (target.id, row, v)));
    // Snapping looks through every visible layer, so it is done again only when what it depends
    // on changed, not on every frame.
    let at = cross_place(app);
    let map = app.session.map();
    let wants =
        SnapFor { at, moving, revision: app.session.revision, shapes: shapes(app), res: map.camera.res, on: map.editing.snapping.enabled };
    if state.snap_for != Some(wants) {
        state.snap = at.and_then(|at| edit::snap(app, at, moving));
        state.snap_for = Some(wants);
    }
    let cross = state.snap.map(|s| (s.lon, s.lat)).or(at);
    // Typing in a window the soft keyboard leaves short (a phone held sideways), the rows above
    // the fields would take all of it and hide the field: they step aside until the keyboard
    // goes.
    if crowded {
        ui.label(RichText::new(tl!("Close the keyboard for the buttons.")).size(13.0).color(t.text_dim));
    } else {
        let place = match (cross, state.snap) {
            (Some((lon, lat)), Some(snapped)) => rustgis_ui_egui::i18n::fmt(
                "At the cross, {snapped}: {lon}, {lat}",
                &[("snapped", edit::snapped_to(snapped.kind)), ("lon", &format!("{lon:.6}")), ("lat", &format!("{lat:.6}"))],
            ),
            (Some((lon, lat)), None) => {
                rustgis_ui_egui::i18n::fmt("At the cross: {lon}, {lat}", &[("lon", &format!("{lon:.6}")), ("lat", &format!("{lat:.6}"))])
            }
            (None, _) => tl!("The cross is off the map: move the map under it.").to_string(),
        };
        ui.label(RichText::new(place).size(13.0).color(t.text_dim));
        let width = ui.available_width();
        // With the device's position shown, one tap puts the cross on it; or the positions that come
        // while Average runs are averaged, and Use Average puts the cross on their average.
        if app.locate {
            position_buttons(app, ui, t, &ctx, width);
        }
        // Add or Edit, and Snap.
        ui.horizontal(|ui| {
            ui.set_min_height(TARGET);
            let gap = ui.spacing().item_spacing.x;
            let third = (width - 2.0 * gap) / 3.0;
            if toggle_chip(ui, t, tl!("Add"), third, !state.edit_mode) {
                state.edit_mode = false;
                state.editing = None;
            }
            // The vertices drawn so far are kept for Add to go on with.
            if toggle_chip(ui, t, tl!("Edit"), third, state.edit_mode) {
                state.edit_mode = true;
            }
            let snapping = app.session.map().editing.snapping.enabled;
            if toggle_chip(ui, t, tl!("Snap"), third, snapping) {
                run(app, "edit.snapping", json!({"on": !snapping}));
            }
        });
        if state.edit_mode {
            edit_sheet(app, ui, t, &target, &mut state, picked, cross, width);
        } else if target.kind == GeometryType::Point {
            if action(ui, t, tl!("Add Point Here"), width, true, true) && fresh && add_point(app, target.id, &state) {
                state.saved();
            }
        } else {
            let placed = state.vertices.len();
            // Enough, once the vertices make the layer's kind of shape.
            let enough = geometry(target.kind, &state.vertices).is_some();
            if action(ui, t, tl!("Add Vertex Here"), width, !enough, true) {
                match cross {
                    Some(at) if state.place(at) => {}
                    Some(_) => {
                        app.session.notify(tl!("No vertex was added: the cross is where the last one is. Move the map under it."), true)
                    }
                    None => app.session.notify(tl!("No vertex was added: the cross is off the map. Move the map under it."), true),
                }
            }
            ui.horizontal(|ui| {
                let gap = ui.spacing().item_spacing.x;
                let third = (width - 2.0 * gap) / 3.0;
                if action(ui, t, tl!("Undo Vertex"), third, false, placed > 0) {
                    state.vertices.pop();
                }
                if action(ui, t, tl!("Start Over"), third, false, placed > 0) {
                    state.vertices.clear();
                }
                // Finish is the one to tap once the shape has enough vertices.
                let finish = match target.kind {
                    GeometryType::Polygon => tl!("Finish Polygon"),
                    _ => tl!("Finish Line"),
                };
                if action(ui, t, finish, third, enough, enough)
                    && fresh
                    && let Some(shape) = geometry(target.kind, &state.vertices)
                    && add_feature(app, target.id, &state, shape)
                {
                    state.saved();
                }
            });
        }
    }
    if capture_waiting(&state) {
        ui.disable();
    }
    // The layer: one chip for each layer that takes features, in a row that scrolls sideways.
    egui::ScrollArea::horizontal().id_salt("touch_capture_layers").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.set_min_height(TARGET);
            for layer in &layers {
                let on = layer.id == target.id;
                let text =
                    RichText::new(rustgis_ui_egui::i18n::shaped(&layer.name)).size(15.0).color(if on { t.accent_text } else { t.text });
                let chip = egui::Button::new(text).fill(if on { t.checked } else { t.input }).min_size(Vec2::new(TARGET, TARGET - 8.0));
                // The next frame shows the chosen layer's fields, empty (`Form::for_layer`).
                if ui.add(chip).clicked() && !on {
                    state.layer = Some(layer.instance);
                }
            }
        });
    });
    let actions_height = ui.next_widget_position().y - start;
    let mut fields = |ui: &mut Ui| {
        // Keep focused fields and their widget state when the scroll viewport moves.
        ui.scope_builder(egui::UiBuilder::new().scope_id(egui::Id::unique("touch_capture_fields")), |ui| {
            capture_fields(app, ui, t, &target, &mut state, layout_changed);
        });
    };
    if scroll_all {
        fields(ui);
    } else {
        egui::ScrollArea::vertical().id_salt("touch_capture_form").auto_shrink([false, true]).show(ui, fields);
    }
    // The layer is kept only when a chip chose it: until then the sheet follows the active layer.
    set_form(&ctx, state);
    actions_height
}

/// Draws the rows for a new feature, keeping the focused field in view when the viewport changes.
fn capture_fields(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, target: &Target, state: &mut Form, layout_changed: bool) {
    // Edit mode changes shapes, not attributes: the form is for a new feature.
    // Photos for the next feature, where the device has a camera to ask; in Edit mode those
    // already taken stay in sight (a photo for the feature edited is Add Photo's).
    if state.edit_mode {
        if !state.photos.is_empty() {
            photo_row(app, ui, t, &mut state.photos, false);
        }
    } else {
        if app.services.take_photo.is_some() || !state.photos.is_empty() {
            photo_row(app, ui, t, &mut state.photos, true);
        }
        // Read first: the rows change the form, not the layer.
        let layer = app.session.map().layer(target.id);
        // A draft typed for a field a join has since added goes: it has no row now.
        if let Some(l) = layer {
            state.values.retain(|name, _| l.joined_by(name).is_none());
        }
        let (fields, templates, lists, required): (Vec<_>, Vec<String>, Vec<Option<Vec<(String, String)>>>, Vec<String>) = match layer {
            Some(l) => (
                own_fields(l).cloned().collect(),
                l.design.templates.iter().map(|template| template.name.clone()).collect(),
                own_fields(l).map(|f| choices(l, f)).collect(),
                form::required(l),
            ),
            None => Default::default(),
        };
        // What the contingent value sets leave each field, given what the others hold now.
        let left: Vec<Option<Vec<String>>> =
            fields.iter().map(|f| layer.and_then(|l| form::contingent(l, &f.name, &state.values))).collect();
        let ranges: Vec<Option<(f64, f64)>> = fields.iter().map(|f| layer.and_then(|l| range_of(l, &f.name))).collect();
        let described: Vec<Option<Vec<(String, String)>>> =
            fields.iter().map(|f| layer.and_then(|l| l.design.domain(&f.name)).map(described)).collect();
        if !required.is_empty() {
            ui.label(RichText::new(tl!("Fields marked * need a value.")).size(13.0).color(t.text_dim));
        }
        // The layer's feature templates: one fills in its defaults for what the form leaves empty.
        if !templates.is_empty() {
            ui.horizontal(|ui| {
                ui.set_min_height(TARGET);
                ui.add_sized([110.0, TARGET], egui::Label::new(RichText::new(tl!("Template")).size(14.0).color(t.text_dim)).truncate());
                let picked = state.template.clone().unwrap_or_default();
                let list: Vec<(String, String)> = templates.iter().map(|name| (name.clone(), name.clone())).collect();
                let mut chosen = picked.clone();
                chips(ui, t, "touch_capture_templates", &list, &mut chosen);
                if chosen != picked {
                    state.template = Some(chosen).filter(|name| !name.is_empty());
                }
            });
        }
        // The soft keyboard came or went: the field being typed in is brought back into view.
        let window = ui.ctx().content_rect().height();
        let resized = layout_changed || (window - state.window).abs() > 0.5;
        state.window = window;
        for (i, (field, list)) in fields.iter().zip(lists).enumerate() {
            use rustgis_ui_egui::rustgis_engine::data::FieldType;
            let name = field.alias.clone().filter(|a| !a.trim().is_empty()).unwrap_or_else(|| field.name.clone());
            let needed = required.contains(&field.name);
            let label = if needed { format!("{name} *") } else { name };
            let left = left.get(i).cloned().flatten();
            // A list narrowed by the contingent values: what the domain lists and the sets leave,
            // or, with no list of its own, the values the sets leave. The value chosen stays,
            // marked, even when the others no longer fit it, so the conflict shows.
            let list: Option<Vec<(String, String)>> = match (list, left.as_ref()) {
                (Some(list), Some(left)) => Some(list.into_iter().filter(|(stored, _)| left.contains(stored)).collect()),
                (None, Some(left)) => {
                    let said = described.get(i).cloned().flatten().unwrap_or_default();
                    Some(
                        left.iter().map(|v| (v.clone(), said.iter().find(|(c, _)| c == v).map_or(v.clone(), |(_, d)| d.clone()))).collect(),
                    )
                }
                (list, None) => list,
            };
            let chosen_from_list = list.is_some();
            let dated = matches!(field.ty, FieldType::Date | FieldType::DateTime);
            ui.horizontal(|ui| {
                ui.set_min_height(TARGET);
                let ink = if needed { t.text } else { t.text_dim };
                ui.add_sized([110.0, TARGET], egui::Label::new(RichText::new(&label).size(14.0).color(ink)).truncate());
                let value = state.values.entry(field.name.clone()).or_default();
                if let Some(mut list) = list {
                    if !value.is_empty() && !list.iter().any(|(stored, _)| stored == value) {
                        list.insert(0, (value.clone(), value.clone()));
                    }
                    if list.is_empty() {
                        ui.label(RichText::new(tl!("No value fits the others chosen.")).size(13.0).color(t.red));
                    } else {
                        // A list of values: one is tapped, and tapped again to leave the field empty.
                        chips(ui, t, ("touch_capture_values", &field.name), &list, value);
                    }
                } else {
                    let hint = match (field.ty, ranges.get(i).copied().flatten()) {
                        (_, Some((min, max))) => rustgis_ui_egui::i18n::fmt(
                            "a number from {min} to {max}",
                            &[("min", &min.to_string()), ("max", &max.to_string())],
                        ),
                        (FieldType::Integer | FieldType::Double, None) => tl!("a number").to_string(),
                        (FieldType::Date, None) => tl!("a date, as 2026-03-05").to_string(),
                        (FieldType::DateTime, None) => tl!("a date and time").to_string(),
                        _ => String::new(),
                    };
                    // A date field keeps room for the button that opens its calendar.
                    let room = if dated { ui.available_width() - TARGET - ui.spacing().item_spacing.x } else { ui.available_width() };
                    let size = Vec2::new(room.max(TARGET), TARGET - 6.0);
                    if let Some(enter) = &app.services.enter_text {
                        // Typed into the system's own field (a phone's, docked above its keyboard),
                        // which gives its paste, suggestions and dictation: this one shows the value.
                        let open = state.entering.as_ref().is_some_and(|e| e.instance == target.instance && e.field == field.name);
                        if entry_box(ui, t, size, value, &hint, open).clicked() {
                            let id = entry_id(target.instance, i, state.entries);
                            let kind = match field.ty {
                                FieldType::Integer | FieldType::Double => TextKind::Number,
                                _ => TextKind::Plain,
                            };
                            let entry = TextEntry {
                                id: id.clone(),
                                value: value.clone(),
                                label: label.clone(),
                                kind,
                                done: tl!("Done").to_string(),
                            };
                            state.entries += 1;
                            match enter(&entry) {
                                Ok(()) => {
                                    // With no field open, the opening replaced earlier is still the one whose text can come.
                                    let new = Entering { id, instance: target.instance, field: field.name.clone() };
                                    if let Some(old) = state.entering.replace(new) {
                                        let again = old.instance == target.instance && old.field == field.name;
                                        if let Some(gone) = state.replaced.replace(old) {
                                            Form::keep_older(&mut state.older, gone, state.replaced_again, false);
                                        }
                                        state.replaced_again = again;
                                    }
                                }
                                Err(e) => app.session.notify(e, true),
                            }
                        }
                    } else {
                        let edit = egui::TextEdit::singleline(value)
                            .hint_text(hint)
                            .font(egui::FontId::proportional(15.0))
                            .margin(egui::Margin::symmetric(8, 10));
                        let typed = ui.add_sized(size, edit);
                        if typed.gained_focus() || (typed.has_focus() && resized) {
                            typed.scroll_to_me(Some(Align::Center));
                        }
                    }
                    if dated {
                        let open = state.calendar.as_ref().is_some_and(|(name, _)| name == &field.name);
                        let hint = if open { tl!("Close the calendar") } else { tl!("Choose a date") };
                        if toggle_button(ui, t, "calendar", hint, true) {
                            state.calendar = if open {
                                None
                            } else {
                                let day = form::day_of(value).or_else(form::today);
                                // Without a clock, the calendar starts at 1970's first month.
                                let month = day.map_or((1970, 1), |d| {
                                    let (y, m, _) = d.ymd();
                                    (y, m)
                                });
                                Some((field.name.clone(), month))
                            };
                        }
                    }
                }
            });
            // The calendar, under its field, while it is open and the field is typed into: a field
            // the contingent values narrowed to chips (its toggle gone) closes it.
            if chosen_from_list && state.calendar.as_ref().is_some_and(|(name, _)| name == &field.name) {
                state.calendar = None;
            }
            if let Some((name, month)) = state.calendar.as_mut().filter(|(name, _)| name == &field.name) {
                let name = name.clone();
                let value = state.values.entry(name).or_default();
                if field.ty == FieldType::DateTime
                    && let Some(now) = form::now()
                    && action(ui, t, tl!("Now"), ui.available_width(), false, true)
                {
                    *value = now;
                }
                if form::calendar(ui, t, month, value, field.ty) {
                    state.calendar = None;
                }
            }
        }
    }
}

/// A field drawn as a box showing its `value` (or `hint` while it is empty) that is typed into
/// with the system's text field, opened when it is tapped: outlined in the accent colour while
/// that field is `open` for it.
fn entry_box(ui: &mut Ui, t: &Tokens, size: Vec2, value: &str, hint: &str, open: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| egui::WidgetInfo::text_edit(ui.is_enabled(), value, value, hint));
    if ui.is_rect_visible(rect) {
        let stroke = if open { Stroke::new(2.0, t.accent) } else { Stroke::new(1.0, t.input_border) };
        ui.painter().rect(rect, CornerRadius::same(4), t.input, stroke, egui::StrokeKind::Inside);
        let (text, color) = if value.is_empty() { (hint, t.text_dim) } else { (value, t.text) };
        let mut layout = egui::text::LayoutJob::simple_singleline(text.to_owned(), egui::FontId::proportional(15.0), color);
        layout.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - 16.0).max(0.0));
        let galley = ui.painter().layout_job(layout);
        let at = egui::pos2(rect.left() + 8.0, rect.center().y - galley.size().y / 2.0);
        ui.painter().galley(at, galley, color);
    }
    response
}

/// The Capture sheet's buttons for the device's position: Go to My Position and Average, or,
/// while an average is being taken, what it holds, Use Average and Cancel.
fn position_buttons(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, ctx: &egui::Context, width: f32) {
    let mut state = track::field(ctx);
    let half = (width - ui.spacing().item_spacing.x) / 2.0;
    match &state.averaging {
        None => {
            ui.horizontal(|ui| {
                if action(ui, t, tl!("Go to My Position"), half, false, app.position.is_some()) {
                    go_to_position(app);
                }
                if action(ui, t, tl!("Average Position"), half, false, true) {
                    state.averaging = Some(std::sync::Arc::default());
                }
            });
        }
        Some(fixes) => {
            ui.label(RichText::new(track::averaging_text(fixes)).size(14.0).color(t.text));
            let found = track::average(fixes);
            ui.horizontal(|ui| {
                let label = match found {
                    Some(a) => rustgis_ui_egui::i18n::fmt("Use Average ({n})", &[("n", &a.count.to_string())]),
                    None => tl!("Use Average").to_string(),
                };
                if action(ui, t, &label, half, found.is_some(), found.is_some())
                    && let Some(a) = found
                {
                    run(app, "map.goToXY", json!({"lon": a.lon, "lat": a.lat}));
                    state.averaging = None;
                }
                if action(ui, t, tl!("Cancel"), half, false, true) {
                    state.averaging = None;
                }
            });
        }
    }
    track::set_field(ctx, state);
}

/// The row of photos for the next feature: Take Photo (with `camera`), and a chip for each photo
/// taken, which a tap takes off (the file stays in the app's photos folder).
fn photo_row(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, taken: &mut Vec<std::path::PathBuf>, camera: bool) {
    egui::ScrollArea::horizontal().id_salt("touch_capture_photos").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.set_min_height(TARGET);
            if camera && app.services.take_photo.is_some() && action(ui, t, tl!("Take Photo"), 140.0, false, true) {
                take_photo(app);
            }
            let mut gone = None;
            for (i, path) in taken.iter().enumerate() {
                let text = RichText::new(format!("{}  ×", photos::name(path))).size(14.0).color(t.text);
                let chip = egui::Button::new(text).fill(t.checked).min_size(Vec2::new(TARGET, TARGET - 8.0));
                if ui.add(chip).on_hover_text(tl!("Take this photo off the feature")).clicked() {
                    gone = Some(i);
                }
            }
            if let Some(i) = gone {
                taken.remove(i);
            }
        });
    });
}

/// Asks the device's camera for a photo; what it refuses is said.
fn take_photo(app: &mut RustGisApp) {
    let asked = app.services.take_photo.as_ref().map(|take| take());
    if let Some(Err(e)) = asked {
        app.session.notify(e, true);
    }
}

/// A chip a finger's height, `width` wide, marked while `on`. Says whether it was tapped.
fn toggle_chip(ui: &mut Ui, t: &Tokens, label: &str, width: f32, on: bool) -> bool {
    let text = RichText::new(label).size(15.0).color(if on { t.accent_text } else { t.text });
    ui.add(egui::Button::new(text).fill(if on { t.checked } else { t.input }).min_size(Vec2::new(width, TARGET - 8.0))).clicked()
}

/// The Capture sheet in Edit mode: pick the feature under the cross, then a vertex of it near the
/// cross, and move the vertex to where the cross is next, insert one there after it, or delete it;
/// or move a point, or delete the feature. `cross` is the cross's place, snapped with snapping on.
fn edit_sheet(
    app: &mut RustGisApp,
    ui: &mut Ui,
    t: &Tokens,
    target: &Target,
    state: &mut Form,
    picked: Option<(usize, edit::Editing)>,
    cross: Option<(f64, f64)>,
    width: f32,
) {
    let gap = ui.spacing().item_spacing.x;
    let Some((row, editing)) = picked else {
        let says = rustgis_ui_egui::i18n::fmt("Put the cross on a feature of {layer} and pick it.", &[("layer", &target.name)]);
        ui.label(RichText::new(says).size(14.0).color(t.text));
        if action(ui, t, tl!("Pick Feature at Cross"), width, true, true) {
            match edit::feature_at_cross(app, target.id) {
                Some(feature) => state.editing = Some(edit::Editing::feature(feature)),
                None => app
                    .session
                    .notify(rustgis_ui_egui::i18n::fmt("No feature of {layer} is under the cross.", &[("layer", &target.name)]), true),
            }
        }
        return;
    };
    // The shape is borrowed for each look at it, not copied each frame: the buttons change it.
    let Some(status) = edit::shape_ref(app, target.id, row).map(|shape| edit::status(target.kind, &shape, editing.vertex)) else {
        // A feature with a place that can't be given in longitude/latitude (#2032 C2f-4b): drawn
        // on a map in its layer's own system, but shapes are edited here in longitude/latitude.
        // Said, as editing it ends.
        state.editing = None;
        if let Some(why) = edit::unplaced(app, target.id, row) {
            app.session.notify(why, true);
        }
        return;
    };
    ui.label(RichText::new(status).size(14.0).color(t.text));
    let off = || tl!("Nothing was changed: the cross is off the map. Move the map under it.");
    if target.kind == GeometryType::Point {
        if action(ui, t, tl!("Move Point Here"), width, true, true) {
            match cross {
                Some(at) => {
                    edit::move_point(app, target.id, row, at);
                }
                None => app.session.notify(off(), true),
            }
        }
    } else {
        let has = editing.vertex.is_some();
        if action(ui, t, tl!("Pick Vertex at Cross"), width, !has, true) {
            let middle = app.map.view_rect.map(|(rect, _)| rect.center());
            match middle.and_then(|at| edit::vertex_near(app, edit::shape_ref(app, target.id, row)?.as_ref(), at)) {
                Some(v) => state.editing = Some(editing.picking(Some(v), edit::shape_ref(app, target.id, row).as_deref())),
                None => app.session.notify(tl!("No vertex is near the cross. Move the map so the cross is on one."), true),
            }
        }
        ui.horizontal(|ui| {
            let third = (width - 2.0 * gap) / 3.0;
            for (label, act, main) in
                [(tl!("Move Here"), "move", true), (tl!("Add After"), "insert", false), (tl!("Delete Vertex"), "delete", false)]
            {
                if action(ui, t, label, third, main && has, has)
                    && let Some(v) = editing.vertex
                {
                    let at = if act == "delete" { None } else { cross };
                    if act != "delete" && at.is_none() {
                        app.session.notify(off(), true);
                    } else if let Some(at) = at
                        && edit::shape_ref(app, target.id, row).is_some_and(|shape| edit::doubles(app, &shape, v, act, at))
                    {
                        app.session.notify(
                            tl!("Nothing was changed: the cross is on the vertex next to it, and two in one place make an edge of no length. Move the map."),
                            true,
                        );
                    } else if let Some(next) = edit::vertex(app, target.id, row, v, act, at) {
                        state.editing = Some(editing.picking(next, edit::shape_ref(app, target.id, row).as_deref()));
                    }
                }
            }
        });
    }
    ui.horizontal(|ui| {
        // A photo taken now is attached to this feature when it arrives.
        let camera = app.services.take_photo.is_some();
        let share = if camera { (width - 2.0 * gap) / 3.0 } else { (width - gap) / 2.0 };
        if camera && action(ui, t, tl!("Add Photo"), share, false, true) {
            take_photo(app);
        }
        if action(ui, t, tl!("Delete Feature"), share, false, true) && edit::delete_feature(app, target.id, row) {
            state.editing = None;
        }
        if action(ui, t, tl!("Done"), share, false, true) {
            state.editing = None;
        }
    });
}

/// The More sheet: what is done now and then, grouped under headings, each a row as tall as a
/// finger.
fn more(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    heading(ui, t, tl!("More"));
    egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
        group(ui, t, tl!("Map"));
        let map =
            [("zoom_full", tl!("Full Extent"), "map.zoomFull"), ("undo", tl!("Undo"), "edit.undo"), ("redo", tl!("Redo"), "edit.redo")];
        command_rows(app, ui, t, &map);
        group(ui, t, tl!("Project"));
        let project = [
            ("open", tl!("Open Project"), "ui.open"),
            ("save", tl!("Save Project"), "ui.save"),
            // Save writes back where the project came from: this asks where.
            ("save", tl!("Save Project As…"), "ui.saveAs"),
            ("new", tl!("New Project"), "project.new"),
        ];
        command_rows(app, ui, t, &project);
        // A map opened from a field package goes back as one: its edits and photos, for Bring Back
        // on the computer it came from.
        if can_send_field_package(app) && row(ui, t, "package", tl!("Send Field Package")) {
            set_sheet(ui.ctx(), Sheet::None);
            run(app, "ui.saveItem", json!({"kind": "fieldPackage"}));
        }
        // When every flagged feature is excluded or the project just reopened with saved
        // exclusions, the badge stays hidden: More still opens Needs attention so the user can
        // review exclusions, Include, or run Check again.
        if has_exclusions(app) && row(ui, t, "message_log", tl!("Needs Attention")) {
            set_sheet(ui.ctx(), Sheet::Attention);
        }
        group(ui, t, tl!("Position"));
        // The device's position, where the shell can report one (it asks the user's leave first).
        let ctx = ui.ctx().clone();
        let locate = if app.locate { tl!("Hide My Position") } else { tl!("Show My Position") };
        if row(ui, t, "explore", locate) {
            set_sheet(&ctx, Sheet::None);
            // Hidden, no more positions come: a track being recorded is added as it is.
            if app.locate {
                stop_track(app, &ctx);
            }
            app.locate = !app.locate;
        }
        if app.locate && row(ui, t, "zoom_full", tl!("Go to My Position")) {
            set_sheet(&ctx, Sheet::None);
            go_to_position(app);
        }
        // A track: where the device goes, drawn as it goes, and added to the map when stopped.
        let recording = track::recording(&ctx).is_some();
        if app.locate || recording {
            let label = if recording { tl!("Stop the Track") } else { tl!("Record a Track") };
            if row(ui, t, "line_tool", label) {
                set_sheet(&ctx, Sheet::None);
                if recording {
                    stop_track(app, &ctx);
                } else {
                    start_track(app, &ctx);
                }
            }
        }
        group(ui, t, tl!("Tools"));
        // The AI Assistant, until a provider is set up: then the bar has its button.
        if assistant::setup(app) == assistant::Setup::Missing && row(ui, t, "assistant", tl!("Set Up the Assistant")) {
            assistant::raise(&ctx, assistant::Height::Full);
        }
        // The copies of picked files nothing in the project names, removed once agreed.
        if copies::folder().is_some_and(|f| f.is_dir()) {
            copies_row(app, ui, t, &ctx);
        }
        // The whole of RustGIS is still there, for a tablet or a job the touch interface has no
        // button for yet. View › Touch Interface (`ui.touchInterface`) brings this one back.
        if row(ui, t, "pane", tl!("Use the Desktop Interface")) {
            set_sheet(ui.ctx(), Sheet::None);
            // A track being recorded is added before the bar that stops it goes away; one that
            // couldn't be keeps this interface, which can still stop it.
            if stop_track(app, &ctx) {
                app.chrome = None;
                // Nothing to keep positions coming for out of sight now, and no interface that
                // would say so.
                app.keep_locating = false;
                app.session.notify(tl!("The desktop interface is on. View › Touch Interface brings this one back."), false);
            }
        }
    });
}

/// A heading over a group of a sheet's rows.
fn group(ui: &mut Ui, t: &Tokens, title: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), GROUP), Sense::hover());
    ui.painter().text(
        egui::pos2(rect.min.x + 12.0, rect.max.y - 4.0),
        egui::Align2::LEFT_BOTTOM,
        title,
        egui::FontId::proportional(13.0),
        t.text_dim,
    );
}

/// A row for each of `rows` (icon, label, command): tapped, the sheet is lowered and the command
/// run.
fn command_rows(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, rows: &[(&str, &str, &str)]) {
    for &(icon, label, command) in rows {
        if row(ui, t, icon, label) {
            // While unused copies are being removed, nothing may bring back or open a layer
            // reading one: the project was looked at once, as the removal began.
            if copies::removing(ui.ctx()) && ["edit.undo", "edit.redo", "ui.open", "project.new"].contains(&command) {
                app.session.notify(tl!("Wait for the unused copies to be removed."), false);
                continue;
            }
            // Open and New ask first when the project has unsaved changes: the front end's own
            // question, as for the ribbon's buttons.
            set_sheet(ui.ctx(), Sheet::None);
            run(app, command, Value::Null);
        }
    }
}

/// Whether any layer in the project has active Needs attention exclusions.
fn has_exclusions(app: &RustGisApp) -> bool {
    app.session.project.maps.iter().flat_map(|map| &map.layers).any(|layer| layer.exclusions.sizes() != (0, 0))
}

/// How many rows Remove Unused Copies takes in the More sheet: none on a computer, two while it
/// asks.
fn copies_rows(ctx: &egui::Context) -> usize {
    match copies::folder() {
        Some(f) if f.is_dir() => match copies::job(ctx) {
            copies::Job::Asking(_) => 2,
            _ => 1,
        },
        _ => 0,
    }
}

/// Remove Unused Copies: the row that starts it, what it is doing (with Cancel), or what it found
/// (with Remove and Keep).
fn copies_row(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, ctx: &egui::Context) {
    match copies::job(ctx) {
        copies::Job::Idle => {
            if row(ui, t, "delete", tl!("Remove Unused Copies")) {
                copies::start(app, ctx);
            }
        }
        copies::Job::Scanning(..) | copies::Job::Removing(..) => {
            let doing = if matches!(copies::job(ctx), copies::Job::Removing(..)) {
                tl!("Removing the unused copies…")
            } else {
                tl!("Looking for unused copies…")
            };
            ui.horizontal(|ui| {
                ui.set_min_height(TARGET);
                ui.spinner();
                ui.label(RichText::new(doing).size(15.0).color(t.text));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if action(ui, t, tl!("Cancel"), 96.0, false, true) {
                        copies::cancel(ctx);
                    }
                });
            });
        }
        copies::Job::Asking(found) => {
            let (count, size) = (found.files.to_string(), copies::size(found.bytes));
            let template = if found.files == 1 {
                "1 copy of a picked file ({size}) isn't named by this project. A project saved on this phone that names it won't find it, nor will Undo bring back a layer that reads from it."
            } else {
                "{count} copies of picked files ({size}) aren't named by this project. A project saved on this phone that names one won't find it, nor will Undo bring back a layer that reads from one."
            };
            let text = i18n::fmt(template, &[("count", &count), ("size", &size)]);
            ui.label(RichText::new(text).size(14.0).color(t.text));
            ui.horizontal(|ui| {
                if action(ui, t, tl!("Remove Them"), 140.0, true, true) {
                    copies::confirm(app, ctx, found.clone());
                }
                if action(ui, t, tl!("Keep Them"), 120.0, false, true) {
                    copies::cancel(ctx);
                }
            });
        }
    }
}

/// A row of a sheet's list: an icon and a label, as wide as the sheet. Says whether it was tapped.
fn row(ui: &mut Ui, t: &Tokens, icon: &str, label: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), TARGET), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    if response.is_pointer_button_down_on() {
        ui.painter().rect_filled(rect, CornerRadius::same(6), t.pressed);
    }
    icons::paint(
        ui.painter(),
        Rect::from_center_size(egui::pos2(rect.min.x + TARGET / 2.0, rect.center().y), Vec2::splat(22.0)),
        icon,
        t.icon,
        t.accent,
    );
    ui.painter().text(
        egui::pos2(rect.min.x + TARGET + 4.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(15.0),
        t.text,
    );
    response.clicked()
}

/// Runs a command the user tapped for. What it refuses, the front end says in the window itself,
/// as it does for the ribbon's buttons.
fn run(app: &mut RustGisApp, command: &str, params: Value) {
    let _ = app.run_by_user(command, params);
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_ui_egui::rustgis_engine::data::VertexId;

    /// Makes the project need attention: Hydrants, whose file is missing, and Parcels, two of
    /// whose three features Check Geometry flagged (their rings cross themselves).
    pub(crate) fn needing_attention(app: &mut RustGisApp) {
        use rustgis_ui_egui::rustgis_engine::data::{Dataset, Field, FieldType, Geometry, Value as V};
        use rustgis_ui_egui::rustgis_engine::geom::Coord;
        let mut project: Value = serde_json::from_str(include_str!("../../../schema/fixtures/linked_geojson_order.rgis")).unwrap();
        project["maps"][0]["layers"][0]["name"] = json!("Hydrants");
        project["maps"][0]["layers"][0]["source"]["path"] = json!("/no-such-folder/hydrants.geojson");
        app.session.run("project.openText", &json!({"text": project.to_string()})).unwrap();
        let ring = |points: &[(f64, f64)]| Geometry::Polygon(vec![vec![points.iter().map(|&(x, y)| Coord::new(x, y)).collect()]]);
        let mut ds = Dataset::new("Parcels", GeometryType::Polygon, vec![Field::new("n", FieldType::Integer)]);
        for (i, x) in [0.0, 2.0].into_iter().enumerate() {
            ds.push(Some(ring(&[(x, 0.0), (x + 1.0, 1.0), (x + 1.0, 0.0), (x, 1.0), (x, 0.0)])), vec![V::Int(i as i64)]);
        }
        ds.push(Some(ring(&[(4.0, 0.0), (5.0, 0.0), (5.0, 1.0), (4.0, 1.0), (4.0, 0.0)])), vec![V::Int(2)]);
        rustgis_ui_egui::rustgis_engine::cmd::layer::add_dataset(&mut app.session, ds);
        app.session.run("gp.run", &json!({"tool": "checkGeometry", "params": {"input": "Parcels"}})).unwrap();
        assert_eq!(app.session.run("project.needsAttention", &Value::Null).unwrap().as_array().map(Vec::len), Some(2));
    }

    /// The phone's view chips shape a map's and a layout's name in a right-to-left interface, as
    /// the desktop's view tabs do (#5183).
    #[test]
    fn view_chips_shape_names_in_a_right_to_left_interface() {
        let mut app = RustGisApp::with_sample();
        let (map, layout) = ("نقشه GeoPackage", "چیدمان PDF");
        app.session.map_mut().name = map.into();
        app.run("layout.new", json!({"name": layout})).unwrap();
        let fa = || i18n::Lang::from_code("fa").unwrap();
        let before = i18n::current();
        let mut h = egui_kittest::Harness::builder().allow_missing_glyphs().with_size(Vec2::new(360.0, 120.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                i18n::set_current(fa());
                let t = Tokens::get(ui.ctx());
                views(app, ui, &t);
            },
            app,
        );
        h.run();
        let painted: Vec<String> = h
            .output()
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        i18n::set_current(fa());
        let shown = [i18n::shaped(map), i18n::shaped(layout)];
        i18n::set_current(before);
        assert_ne!(shown[0], map);
        for name in &shown {
            assert!(painted.contains(name), "{painted:?}");
        }
    }

    /// The map's badge says how many rows need attention, only while some do, and raises their
    /// sheet, whose actions run as the desktop pane's do, less Repair Geometry's pane.
    #[test]
    fn the_badge_raises_what_needs_attention_and_its_actions_run() {
        let mut held = Held::new();
        // Tall enough for both rows in sight.
        held.screen = Vec2::new(411.0, 1600.0);
        assert!(held.find("2 need attention").is_none() && held.find("1 needs attention").is_none());
        needing_attention(&mut held.app);
        let badge = held.find("2 need attention").expect("the badge, once something needs attention");
        held.touch(&[badge.center()]);
        assert_eq!(sheet(&held.ctx), Sheet::Attention);
        let words: Vec<String> = held.frame(Vec::new()).into_iter().map(|(text, _)| text).collect();
        for word in ["Needs attention", "Couldn't read Hydrants.", "Invalid geometry in Parcels.", "Repair Data Source…", "Check again"] {
            assert!(words.iter().any(|w| w == word), "{word} in {words:?}");
        }
        // Its form is in the Tools pane, which the phone doesn't have.
        assert!(!words.iter().any(|w| w == "Repair Geometry…"), "{words:?}");
        let select = held.find("Select flagged").expect("Select flagged");
        held.touch(&[select.center()]);
        let parcels = held.app.session.map().layer_by_name("Parcels").unwrap();
        assert_eq!(parcels.selection.len(), 2);
        // The badge again lowers the sheet.
        let badge = held.find("2 need attention").expect("the badge stays while the rows do");
        held.touch(&[badge.center()]);
        assert_eq!(sheet(&held.ctx), Sheet::None);
    }

    /// Exclude asks for its reason in the system's text field, opened from the form's box; what is
    /// typed there fills it, and Exclude these runs the pane's command, one Undo step.
    #[test]
    fn the_sheet_excludes_with_a_reason_typed_in_the_systems_field() {
        use std::sync::{Arc, Mutex};
        let mut held = Held::new();
        held.screen = Vec2::new(411.0, 1600.0);
        let opened: Arc<Mutex<Vec<TextEntry>>> = Arc::default();
        let log = opened.clone();
        held.app.services.enter_text = Some(Box::new(move |entry| {
            log.lock().unwrap().push(entry.clone());
            Ok(())
        }));
        needing_attention(&mut held.app);
        let badge = held.find("2 need attention").expect("the badge");
        held.touch(&[badge.center()]);
        held.app.map.toasts.clear();
        let exclude = held.find("Exclude…").expect("the row's Exclude…");
        held.touch(&[exclude.center()]);
        // The form is brought into view as it opens, below the row: let the scroll end.
        for _ in 0..5 {
            held.frame(Vec::new());
        }
        // Nothing to exclude with until a reason is given.
        let go = held.find("Exclude these 2").expect("Exclude these 2");
        held.touch(&[go.center()]);
        assert!(held.app.session.map().layer_by_name("Parcels").unwrap().exclusions.is_empty());
        let field = held.find("Reason, such as: checked on site, drawn this way on purpose").expect("the reason's box");
        held.touch(&[field.center()]);
        let entry = opened.lock().unwrap().last().cloned().expect("the system's field opened");
        assert_eq!((entry.kind, entry.value.as_str()), (TextKind::Plain, ""));
        held.app.typed.push(Typed::Text { id: entry.id.clone(), text: "Checked on site".into() });
        held.app.typed.push(Typed::Closed { id: entry.id.clone(), failed: None });
        held.frame(Vec::new());
        assert!(held.find("Checked on site").is_some(), "the box shows the reason");
        let depth = held.app.session.undo_depth();
        let go = held.find("Exclude these 2").expect("Exclude these 2");
        held.touch(&[go.center()]);
        let groups = held.app.session.run("attention.exclusions", &Value::Null).unwrap();
        assert_eq!(groups[0]["reason"], "Checked on site");
        assert_eq!(held.app.session.undo_depth(), depth + 1, "one Undo step");
        assert!(held.find("Exclude these 2").is_none(), "the form closed");
        // The field sending what was saved again loses nothing; a later change isn't kept, said once.
        let mark = held.app.session.notice_mark();
        held.app.typed.push(Typed::Text { id: entry.id.clone(), text: "Checked on site".into() });
        held.frame(Vec::new());
        assert!(held.app.session.notices_since(mark).is_empty());
        held.app.typed.push(Typed::Text { id: entry.id.clone(), text: "Checked on site!".into() });
        held.app.typed.push(Typed::Text { id: entry.id, text: "Checked on site!!".into() });
        held.frame(Vec::new());
        let said: Vec<String> = held.app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].starts_with("The reason's last change wasn't kept"), "{said:?}");
    }

    /// The box tapped again while its field is open: the field replaced can still send its last
    /// text, which is kept until the new one sends some. A reason too long is cut, which is said
    /// once, and what the field sends after Cancel goes unsaid.
    #[test]
    fn a_reason_field_opened_again_loses_nothing_typed() {
        use std::sync::{Arc, Mutex};
        let mut held = Held::new();
        held.screen = Vec2::new(411.0, 1600.0);
        let opened: Arc<Mutex<Vec<TextEntry>>> = Arc::default();
        let log = opened.clone();
        held.app.services.enter_text = Some(Box::new(move |entry| {
            log.lock().unwrap().push(entry.clone());
            Ok(())
        }));
        needing_attention(&mut held.app);
        let badge = held.find("2 need attention").expect("the badge");
        held.touch(&[badge.center()]);
        held.app.map.toasts.clear();
        held.app.open_exclude_form("Parcels");
        for _ in 0..5 {
            held.frame(Vec::new());
        }
        let hint = "Reason, such as: checked on site, drawn this way on purpose";
        for _ in 0..2 {
            let field = held.find(hint).expect("the reason's box");
            held.touch(&[field.center()]);
        }
        let ids: Vec<String> = opened.lock().unwrap().iter().map(|entry| entry.id.clone()).collect();
        assert_eq!(ids.len(), 2);
        let mark = held.app.session.notice_mark();
        let send = |held: &mut Held, id: &str, text: &str| {
            held.app.typed.push(Typed::Text { id: id.into(), text: text.into() });
            held.frame(Vec::new());
        };
        send(&mut held, &ids[0], "On site");
        assert!(held.find("On site").is_some(), "the replaced field's last text is kept");
        assert!(held.app.session.notices_since(mark).is_empty());
        send(&mut held, &ids[1], "Surveyed");
        send(&mut held, &ids[0], "Old");
        assert!(held.find("Surveyed").is_some(), "newer text isn't replaced by older");
        send(&mut held, &ids[1], &"é".repeat(501));
        send(&mut held, &ids[1], &"é".repeat(502));
        assert!(held.find(&"é".repeat(500)).is_some(), "cut to 500 characters, not bytes");
        let said: Vec<String> = held.app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(said[0].starts_with("What an earlier text field sent"), "{said:?}");
        assert!(said[1].contains("cut to its first 500 characters"), "{said:?}");
        held.app.map.toasts.clear();
        let cancel = held.find("Cancel").expect("Cancel");
        held.touch(&[cancel.center()]);
        let mark = held.app.session.notice_mark();
        send(&mut held, &ids[1], "After Cancel");
        assert!(held.app.session.notices_since(mark).is_empty());
    }

    /// Text the system's field sends for an opening the form no longer holds (what it was for
    /// changed, or another Exclude was opened) isn't kept, and says so once.
    #[test]
    fn a_reason_typed_for_a_form_gone_is_said_once() {
        let mut held = Held::new();
        held.app.services.enter_text = Some(Box::new(|_| Ok(())));
        needing_attention(&mut held.app);
        held.app.open_exclude_form("Parcels");
        let mark = held.app.session.notice_mark();
        held.app.typed.push(Typed::Text { id: "attention:reason:7".into(), text: "Lo".into() });
        held.app.typed.push(Typed::Text { id: "attention:reason:7".into(), text: "Lost".into() });
        held.frame(Vec::new());
        let said: Vec<String> = held.app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].starts_with("The reason typed wasn't kept"), "{said:?}");
    }

    /// A check that ends as the reason is typed closes the form, whose features may have changed:
    /// the reason typed isn't kept, which is said once, even when its field's last text comes in
    /// the same frame.
    #[test]
    fn a_reason_dropped_by_a_new_check_is_said_once() {
        use std::sync::{Arc, Mutex};
        let mut held = Held::new();
        held.screen = Vec2::new(411.0, 1600.0);
        let opened: Arc<Mutex<Vec<TextEntry>>> = Arc::default();
        let log = opened.clone();
        held.app.services.enter_text = Some(Box::new(move |entry| {
            log.lock().unwrap().push(entry.clone());
            Ok(())
        }));
        needing_attention(&mut held.app);
        let badge = held.find("2 need attention").expect("the badge");
        held.touch(&[badge.center()]);
        held.app.map.toasts.clear();
        let exclude = held.find("Exclude…").expect("the row's Exclude…");
        held.touch(&[exclude.center()]);
        for _ in 0..5 {
            held.frame(Vec::new());
        }
        let field = held.find("Reason, such as: checked on site, drawn this way on purpose").expect("the reason's box");
        held.touch(&[field.center()]);
        held.touch(&[field.center()]);
        let ids: Vec<String> = opened.lock().unwrap().iter().map(|entry| entry.id.clone()).collect();
        assert_eq!(ids.len(), 2, "the system's field opened twice");
        let id = ids[1].clone();
        held.app.session.run("gp.run", &json!({"tool": "checkGeometry", "params": {"input": "Parcels"}})).unwrap();
        let mark = held.app.session.notice_mark();
        held.app.typed.push(Typed::Text { id: id.clone(), text: "On site".into() });
        held.app.typed.push(Typed::Closed { id: id.clone(), failed: None });
        held.frame(Vec::new());
        assert!(!held.app.exclude_form_open());
        held.app.typed.push(Typed::Text { id, text: "On site.".into() });
        held.app.typed.push(Typed::Text { id: ids[0].clone(), text: "On".into() });
        held.frame(Vec::new());
        let said = |held: &Held| held.app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<String>>();
        assert_eq!(said(&held).len(), 1, "{:?}", said(&held));
        assert!(said(&held)[0].starts_with("The reason typed wasn't kept"), "{:?}", said(&held));
        // Another project opened in its place drops a reason typed too.
        held.app.map.toasts.clear();
        held.frame(Vec::new());
        let exclude = held.find("Exclude…").expect("the row's Exclude…");
        held.touch(&[exclude.center()]);
        for _ in 0..5 {
            held.frame(Vec::new());
        }
        let field = held.find("Reason, such as: checked on site, drawn this way on purpose").expect("the reason's box");
        held.touch(&[field.center()]);
        let id = opened.lock().unwrap().last().cloned().unwrap().id;
        held.app.typed.push(Typed::Text { id, text: "Surveyed".into() });
        held.frame(Vec::new());
        let mark = held.app.session.notice_mark();
        needing_attention(&mut held.app);
        held.frame(Vec::new());
        let said: Vec<String> = held.app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(said.iter().filter(|text| text.starts_with("The reason typed wasn't kept")).count(), 1, "{said:?}");
    }

    /// What is excluded is listed with Include, which takes it back.
    #[test]
    fn the_sheet_lists_exclusions_and_takes_them_back() {
        let mut held = Held::new();
        held.screen = Vec2::new(411.0, 1600.0);
        needing_attention(&mut held.app);
        let page = held.app.session.run("attention.features", &json!({"layer": "Parcels", "kind": "geometry-invalid"})).unwrap();
        let fingerprint = page["features"][0]["subject"]["fingerprint"].clone();
        let p = json!({"layer": "Parcels", "kind": "geometry-invalid", "scope": "feature", "fingerprints": [fingerprint], "reason": "Surveyed"});
        held.app.session.run("attention.exclude", &p).unwrap();
        let badge = held.find("2 need attention").expect("the badge: one feature is still flagged");
        held.touch(&[badge.center()]);
        // The check's and the open's toasts lie over the sheet's foot, where this is.
        held.app.map.toasts.clear();
        // It is at the sheet's foot: a finger scrolls it up first.
        let row = held.find("Invalid geometry in Parcels.").expect("the row");
        held.touch(&[row.center(), row.center() - Vec2::new(0.0, 200.0), row.center() - Vec2::new(0.0, 400.0)]);
        let header = held.find("Show excluded (1)").expect("what is excluded");
        held.touch(&[header.center()]);
        // Scrolled up until Include, at the foot, is in reach.
        let mut include = None;
        for _ in 0..8 {
            include = held.find("Include");
            if include.is_some() {
                break;
            }
            let at = held.find("Needs attention").expect("the sheet's heading").center() + Vec2::new(0.0, 300.0);
            held.touch(&[at, at - Vec2::new(0.0, 150.0), at - Vec2::new(0.0, 300.0)]);
        }
        let shown: Vec<String> = held.frame(Vec::new()).into_iter().map(|(text, _)| text).collect();
        let include = include.unwrap_or_else(|| panic!("Include, once shown: {shown:?}"));
        held.touch(&[include.center()]);
        assert!(held.app.session.map().layer_by_name("Parcels").unwrap().exclusions.is_empty());
    }

    /// When all flagged items are excluded (or reopened as Not checked) and the badge count is
    /// zero, More still opens Needs attention so exclusions remain reachable.
    #[test]
    fn exclusions_stay_reachable_from_more_when_badge_is_hidden() {
        use rustgis_ui_egui::rustgis_engine::data::{Dataset, Field, FieldType, Geometry, Value as V};
        use rustgis_ui_egui::rustgis_engine::geom::Coord;
        let mut held = Held::new();
        held.screen = Vec2::new(411.0, 1600.0);
        // Only one geometry problem, then exclude it so the badge count drops to zero.
        let ring = [(0.0, 0.0), (1.0, 1.0), (1.0, 0.0), (0.0, 1.0), (0.0, 0.0)].into_iter().map(|(x, y)| Coord::new(x, y)).collect();
        let mut ds = Dataset::new("Parcels", GeometryType::Polygon, vec![Field::new("n", FieldType::Integer)]);
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![V::Int(1)]);
        rustgis_ui_egui::rustgis_engine::cmd::layer::add_dataset(&mut held.app.session, ds);
        held.app.session.run("gp.run", &json!({"tool": "checkGeometry", "params": {"input": "Parcels"}})).unwrap();
        let page = held.app.session.run("attention.features", &json!({"layer": "Parcels", "kind": "geometry-invalid"})).unwrap();
        let fp = page["features"][0]["subject"]["fingerprint"].clone();
        held.app
            .session
            .run(
                "attention.exclude",
                &json!({"layer": "Parcels", "kind": "geometry-invalid", "scope": "feature", "fingerprints": [fp], "reason": "Surveyed"}),
            )
            .unwrap();
        held.app.map.toasts.clear();
        assert_eq!(held.app.needs_attention_count(), 0);
        let more_btn = held.find("More").expect("More tab");
        held.touch(&[more_btn.center()]);
        let attention_row = held.find("Needs Attention").expect("Needs Attention row in More");
        held.touch(&[attention_row.center()]);
        assert_eq!(sheet(&held.ctx), Sheet::Attention);
        let header = held.find("Show excluded (1)").expect("Show excluded header");
        held.touch(&[header.center()]);
        let include = held.find("Include").expect("Include button");
        held.touch(&[include.center()]);
        assert!(held.app.session.map().layer_by_name("Parcels").unwrap().exclusions.is_empty());
    }

    /// Draws a frame of the interface for a phone's window with `shown` up.
    fn frame(app: &mut RustGisApp, ctx: &egui::Context, shown: Sheet) {
        set_sheet(ctx, shown);
        let input =
            egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(411.0, 914.0))), ..Default::default() };
        ctx.run_ui(input, |ui| chrome(app, ui)).drop_without_applying_deltas();
    }

    /// The polygon actions, layer chip and first field can all scroll through the short sheet.
    #[test]
    fn landscape_capture_scrolls_actions_and_form_into_view() {
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        app.chrome = Some(chrome);
        let target = target(&mut app, GeometryType::Polygon);
        let field = &app.session.map().layer(target.id).unwrap().dataset.fields[0];
        let field_label = field.alias.as_ref().unwrap_or(&field.name).clone();
        set_sheet(&ctx, Sheet::Capture);
        let mut seen = [false; 4];
        let labels = ["Undo Vertex", "Finish Polygon", &target.name, &field_label];
        for step in 0..44 {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(800.0, 360.0))),
                time: Some(f64::from(step) * 0.1),
                ..Default::default()
            };
            if step >= 4 {
                use egui::TouchPhase::{End, Move, Start};
                let (phase, y) = match step % 4 {
                    0 => (Start, 271.0),
                    1 => (Move, 241.0),
                    2 => (Move, 211.0),
                    _ => (End, 211.0),
                };
                let pos = egui::pos2(400.0, y);
                input.events.push(egui::Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId(0), phase, pos, force: None });
                if phase != End {
                    input.events.push(egui::Event::PointerMoved(pos));
                }
                if matches!(phase, Start | End) {
                    input.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: phase == Start,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                if phase == End {
                    input.events.push(egui::Event::PointerGone);
                }
            }
            let output = ctx.run_ui(input, |ui| {
                app.logic(&ctx);
                app.ui(ui);
            });
            for painted in &output.shapes {
                if let egui::epaint::Shape::Text(text) = &painted.shape
                    && painted.clip_rect.contains_rect(text.visual_bounding_rect())
                {
                    for (visible, label) in seen.iter_mut().zip(labels) {
                        *visible |= text.galley.text() == label;
                    }
                }
            }
            output.drop_without_applying_deltas();
            if seen.iter().all(|visible| *visible) {
                return;
            }
        }
        assert!(seen.iter().all(|visible| *visible), "visibility for {labels:?}: {seen:?}");
    }

    #[test]
    fn portrait_capture_keeps_finish_visible_while_the_form_scrolls() {
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        app.chrome = Some(chrome);
        let target = target(&mut app, GeometryType::Polygon);
        for i in 0..8 {
            app.session.run("edit.addField", &json!({"layer": target.id, "name": format!("Extra_{i}"), "type": "text"})).unwrap();
        }
        set_sheet(&ctx, Sheet::Capture);
        set_form(&ctx, Form { shown: Some(target.instance), vertices: vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)], ..Form::default() });
        let pos = egui::pos2(190.0, 660.0);
        let mut last_field_visible = false;
        for step in 0..18 {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(360.0, 760.0))),
                time: Some(f64::from(step) * 0.1),
                events: vec![egui::Event::PointerMoved(pos)],
                ..Default::default()
            };
            if step >= 5 {
                input.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, -160.0),
                    modifiers: egui::Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                });
            }
            let output = ctx.run_ui(input, |ui| {
                app.logic(&ctx);
                app.ui(ui);
            });
            let visible = |label| {
                output.shapes.iter().any(|painted| {
                    matches!(&painted.shape, egui::epaint::Shape::Text(text)
                        if text.galley.text() == label && painted.clip_rect.contains_rect(text.visual_bounding_rect()))
                })
            };
            let (finish, layer, last_field) = (visible("Finish Polygon"), visible(&target.name), visible("Extra_7"));
            output.drop_without_applying_deltas();
            if step == 4 {
                assert!(!last_field, "last field starts below the scroll viewport");
            }
            if step >= 4 {
                assert!(finish, "Finish went out of view on frame {step}");
                assert!(layer, "layer choice went out of view on frame {step}");
            }
            last_field_visible |= last_field;
        }
        assert!(last_field_visible, "the form scrolled to the last field");
    }

    #[test]
    fn every_sheet_draws_for_the_sample_and_for_an_empty_map() {
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        for shown in [Sheet::None, Sheet::Layers, Sheet::Capture, Sheet::More, Sheet::Assistant, Sheet::Attention] {
            frame(&mut app, &ctx, shown);
            assert_eq!(sheet(&ctx), shown);
        }
        // No layers: the sheet says so instead of listing.
        let ids: Vec<u32> = app.session.map().layers.iter().map(|l| l.id).collect();
        for id in ids {
            run(&mut app, "layer.remove", json!({"layer": id}));
        }
        assert!(app.session.map().layers.is_empty());
        frame(&mut app, &ctx, Sheet::Layers);
    }

    #[test]
    fn a_map_with_a_tile_layer_draws_its_sheet_and_takes_the_rows_commands() {
        let mut app = RustGisApp::with_sample();
        run(&mut app, "map.addTiles", json!({"url": "https://tiles.example.com/{z}/{x}/{y}.png", "name": "Imagery"}));
        assert_eq!(app.session.map().tiles.len(), 1);
        frame(&mut app, &egui::Context::default(), Sheet::Layers);
        run(&mut app, "map.setTiles", json!({"index": 0, "visible": false}));
        assert!(!app.session.map().tiles[0].visible);
    }

    #[test]
    fn a_project_with_unsaved_changes_is_kept_until_the_user_answers() {
        let mut app = RustGisApp::with_sample();
        app.session.mark_saved();
        let layers = app.session.map().layers.len();
        assert!(layers > 0);
        // Unsaved: New Project waits for the front end's question, and the project stays.
        let first = app.session.map().layers.first().map(|l| l.id);
        run(&mut app, "layer.rename", json!({"layer": first, "name": "Renamed"}));
        assert!(app.session.dirty());
        run(&mut app, "project.new", Value::Null);
        assert_eq!(app.session.map().layers.len(), layers);
    }

    #[test]
    fn a_saved_project_is_replaced_without_a_question() {
        let mut app = RustGisApp::with_sample();
        app.session.mark_saved();
        run(&mut app, "project.new", Value::Null);
        assert!(app.session.map().layers.is_empty());
    }

    /// Desktop drops and files picked on a phone reach the same command through egui.
    #[test]
    fn arcgis_review_desktop_drop() {
        check_arcgis_file("MAPX");
    }

    #[test]
    fn arcgis_review_phone_pick() {
        check_arcgis_file("lyrx");
    }

    fn check_arcgis_file(ext: &str) {
        use rustgis_ui_egui::rustgis_engine::data::loss::LossCode;

        #[derive(Debug)]
        struct File(std::path::PathBuf);
        impl egui::DroppedFile for File {
            fn path(&self) -> &std::path::Path {
                &self.0
            }
            fn bytes(&self) -> Result<Vec<u8>, String> {
                std::fs::read(&self.0).map_err(|e| e.to_string())
            }
        }

        let layer = json!({"type":"CIMFeatureLayer","name":"Ports","uRI":"a","featureTable":{"type":"CIMFeatureTable"}});
        let doc = if ext == "MAPX" {
            json!({"type":"CIMMapDocument","mapDefinition":{"type":"CIMMap","layers":["a"]},"layerDefinitions":[layer]})
        } else {
            json!({"type":"CIMLayerDocument","layerDefinitions":[layer]})
        };
        let mut held = Held::new();
        if ext == "MAPX" {
            held.app.chrome = None;
            held.screen = Vec2::new(1280., 800.);
        }
        let path = std::env::temp_dir().join(format!("rustgis-picked-{}.{}", std::process::id(), ext));
        std::fs::write(&path, doc.to_string()).unwrap();
        let maps = held.app.session.project.maps.len();
        let mut files: Vec<std::sync::Arc<dyn egui::DroppedFile + Send + Sync>> = vec![std::sync::Arc::new(File(path.clone()))];
        let start = std::time::Instant::now();
        while held.app.session.project.maps.len() == maps && start.elapsed().as_secs() < 20 {
            held.frame_with_files(Vec::new(), std::mem::take(&mut files));
        }
        std::fs::remove_file(path).unwrap();
        let s = &mut held.app.session;
        assert_eq!(s.project.maps.len(), maps + 1, "{ext} {:?}", s.notices);
        assert!(s.map().layer_by_name("Ports").is_some());
        assert!(s.notices.iter().any(|n| n.loss() == Some(LossCode::DroppedArcgisLayer)));
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.project.maps.len(), maps);
    }

    /// The whole app in the touch interface, in a phone's window, worked by one finger.
    pub(crate) struct Held {
        pub(crate) app: RustGisApp,
        pub(crate) ctx: egui::Context,
        time: f64,
        /// The window's size.
        pub(crate) screen: Vec2,
    }

    impl Held {
        pub(crate) fn new() -> Held {
            let mut held =
                Held { app: RustGisApp::with_sample(), ctx: egui::Context::default(), time: 0.0, screen: Vec2::new(411.0, 800.0) };
            held.app.chrome = Some(chrome);
            // The fonts and the panels take a few frames to settle.
            for _ in 0..5 {
                held.frame(Vec::new());
            }
            held
        }

        /// Runs a frame with `events`, returning the words painted in sight, each with its place.
        pub(crate) fn frame(&mut self, events: Vec<egui::Event>) -> Vec<(String, Rect)> {
            self.frame_with_files(events, Vec::new())
        }

        fn frame_with_files(
            &mut self,
            events: Vec<egui::Event>,
            dropped_files: Vec<std::sync::Arc<dyn egui::DroppedFile + Send + Sync>>,
        ) -> Vec<(String, Rect)> {
            self.time += 0.1;
            let screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, self.screen));
            let input = egui::RawInput { screen_rect, time: Some(self.time), events, dropped_files, ..Default::default() };
            let app = &mut self.app;
            let output = self.ctx.run_ui(input, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            let words = output
                .shapes
                .iter()
                .filter_map(|painted| match &painted.shape {
                    egui::epaint::Shape::Text(text) => {
                        let at = text.visual_bounding_rect();
                        painted.clip_rect.intersects(at).then(|| (text.galley.text().to_string(), at))
                    }
                    _ => None,
                })
                .collect();
            output.drop_without_applying_deltas();
            words
        }

        /// A finger put down at the first of `path`, moved through the rest and lifted, a frame
        /// for each step.
        pub(crate) fn touch(&mut self, path: &[egui::Pos2]) {
            use egui::TouchPhase::{End, Move, Start};
            let Some((&first, &last)) = path.first().zip(path.last()) else { return };
            let touch =
                |phase, pos| egui::Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId(0), phase, pos, force: None };
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            self.frame(vec![touch(Start, first), egui::Event::PointerMoved(first), button(first, true)]);
            for &pos in path.iter().skip(1) {
                self.frame(vec![touch(Move, pos), egui::Event::PointerMoved(pos)]);
            }
            self.frame(vec![touch(End, last), button(last, false), egui::Event::PointerGone]);
            // What the tap did is drawn, and past the time of a double tap.
            self.time += 1.0;
            self.frame(Vec::new());
        }

        /// Two fingers: the first, which egui takes for the pointer, stays at `still` while a
        /// second moves from `from` to `to`; then both lift, the first one first.
        fn pinch(&mut self, still: egui::Pos2, from: egui::Pos2, to: egui::Pos2) {
            use egui::TouchPhase::{End, Move, Start};
            let touch =
                |id, phase, pos| egui::Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId(id), phase, pos, force: None };
            let button = |pressed| egui::Event::PointerButton {
                pos: still,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            self.frame(vec![touch(0, Start, still), egui::Event::PointerMoved(still), button(true)]);
            self.frame(vec![touch(1, Start, from)]);
            self.frame(vec![touch(1, Move, from.lerp(to, 0.5))]);
            self.frame(vec![touch(1, Move, to)]);
            self.frame(vec![touch(0, End, still), button(false), egui::Event::PointerGone]);
            self.frame(vec![touch(1, End, to)]);
            self.time += 1.0;
            self.frame(Vec::new());
        }

        /// A finger moved along `path` and then taken away by the system, not lifted.
        fn cancelled(&mut self, path: &[egui::Pos2]) {
            use egui::TouchPhase::{Cancel, Move, Start};
            let Some((&first, &last)) = path.first().zip(path.last()) else { return };
            let touch =
                |phase, pos| egui::Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId(0), phase, pos, force: None };
            let press = egui::Event::PointerButton {
                pos: first,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            };
            self.frame(vec![touch(Start, first), egui::Event::PointerMoved(first), press]);
            for &pos in path.iter().skip(1) {
                self.frame(vec![touch(Move, pos), egui::Event::PointerMoved(pos)]);
            }
            // As egui-winit reports it: the touch cancelled and the pointer gone.
            self.frame(vec![touch(Cancel, last), egui::Event::PointerGone]);
            self.time += 1.0;
            self.frame(Vec::new());
        }

        /// A finger held at `still` and lifted, with `second` arriving in one frame between.
        fn quick_second_finger(&mut self, still: egui::Pos2, second: Vec<egui::Event>) {
            use egui::TouchPhase::{End, Start};
            let touch =
                |phase| egui::Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId(0), phase, pos: still, force: None };
            let button = |pressed| egui::Event::PointerButton {
                pos: still,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            self.frame(vec![touch(Start), egui::Event::PointerMoved(still), button(true)]);
            self.frame(second);
            self.frame(vec![touch(End), button(false), egui::Event::PointerGone]);
            self.time += 1.0;
            self.frame(Vec::new());
        }

        /// Where `word` is painted.
        pub(crate) fn find(&mut self, word: &str) -> Option<Rect> {
            self.frame(Vec::new()).into_iter().find(|(text, _)| text == word).map(|(_, at)| at)
        }

        /// Raises `to` and returns the middle of its heading's title.
        pub(crate) fn raise(&mut self, to: Sheet, title: &str) -> egui::Pos2 {
            set_sheet(&self.ctx, to);
            // The bar has a button of the same word, below the heading: the heading comes first.
            self.frame(Vec::new());
            let words = self.frame(Vec::new());
            let heading = words.iter().filter(|(text, _)| text == title).map(|(_, at)| at.center());
            heading.min_by(|a, b| a.y.total_cmp(&b.y)).unwrap()
        }
    }

    #[test]
    fn a_swipe_down_on_a_sheets_heading_lowers_it() {
        let mut held = Held::new();
        for (sheet_up, title) in [(Sheet::Layers, "Layers"), (Sheet::Capture, "Capture"), (Sheet::More, "More")] {
            let title_at = held.raise(sheet_up, title);
            // The title itself, and the bare heading beside it.
            for from in [title_at, egui::pos2(205.0, title_at.y)] {
                held.raise(sheet_up, title);
                let to = |dx: f32, dy: f32| [from, from + Vec2::new(dx / 2.0, dy / 2.0), from + Vec2::new(dx, dy)];
                // Short, sideways or upward is no swipe down.
                for (dx, dy) in [(0.0, 30.0), (150.0, 60.0), (0.0, -120.0)] {
                    held.touch(&to(dx, dy));
                    assert_eq!(sheet(&held.ctx), sheet_up, "{title}: {dx}, {dy}");
                }
                // Taken away by the system, however far it had gone, it is none either, nor
                // does it make one of a tap further down afterwards.
                held.cancelled(&to(0.0, 20.0));
                // (At the sheet's edge, where no row takes the tap.)
                held.touch(&[egui::pos2(1.0, from.y + 120.0)]);
                assert_eq!(sheet(&held.ctx), sheet_up, "{title}: cancelled");
                held.touch(&to(10.0, 120.0));
                assert_eq!(sheet(&held.ctx), Sheet::None, "{title}");
            }
        }
    }

    #[test]
    fn a_tap_on_the_map_lowers_the_sheet_and_a_drag_or_a_pinch_moves_the_map() {
        let mut held = Held::new();
        run(&mut held.app, "tool.set", json!({"tool": "measure"}));
        held.raise(Sheet::Layers, "Layers");
        let at = egui::pos2(200.0, 150.0);
        let before = held.app.session.map().camera;
        held.touch(&[at, at + Vec2::new(30.0, 20.0), at + Vec2::new(60.0, 40.0)]);
        let dragged = held.app.session.map().camera;
        assert_ne!(dragged.center, before.center, "the drag panned the map");
        held.pinch(at, at + Vec2::new(40.0, 40.0), at + Vec2::new(120.0, 120.0));
        assert!(held.app.session.map().camera.res < dragged.res, "the pinch zoomed the map");
        assert_eq!(sheet(&held.ctx), Sheet::Layers);
        // Nor is a second finger that comes and goes between two frames a tap.
        let other = |phase| egui::Event::Touch {
            device_id: egui::TouchDeviceId(0),
            id: egui::TouchId(1),
            phase,
            pos: at + Vec2::new(60.0, 60.0),
            force: None,
        };
        use egui::TouchPhase::{End, Start};
        held.quick_second_finger(at, vec![other(Start), other(End)]);
        assert_eq!(sheet(&held.ctx), Sheet::Layers);
        // The tap only lowers the sheet: no point is measured from it. The next one is.
        held.touch(&[at]);
        assert_eq!(sheet(&held.ctx), Sheet::None);
        assert_eq!(held.app.map.sketch_len(), 0);
        held.touch(&[at]);
        assert_eq!(held.app.map.sketch_len(), 1);
    }

    #[test]
    fn back_lowers_a_sheet_and_is_not_taken_without_one() {
        let mut held = Held::new();
        let back =
            || egui::Event::Key { key: Key::BrowserBack, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        assert!(!takes_back(&held.app, &held.ctx));
        held.raise(Sheet::More, "More");
        assert!(takes_back(&held.app, &held.ctx));
        held.frame(vec![back()]);
        assert_eq!(sheet(&held.ctx), Sheet::None);
        assert!(!takes_back(&held.app, &held.ctx));
        // Nor with a dialog over the sheet.
        held.raise(Sheet::More, "More");
        run(&mut held.app, "ui.dialog", json!({"name": "addService"}));
        held.frame(Vec::new());
        assert!(!takes_back(&held.app, &held.ctx));
        held.frame(vec![back()]);
        assert_eq!(sheet(&held.ctx), Sheet::More);
        held.app.dialogs.open = None;
        held.frame(vec![back()]);
        assert_eq!(sheet(&held.ctx), Sheet::None);
        // With a question up, Back is not the sheet's.
        held.raise(Sheet::More, "More");
        let first = held.app.session.map().layers.first().map(|l| l.id);
        run(&mut held.app, "layer.rename", json!({"layer": first, "name": "Renamed"}));
        run(&mut held.app, "project.new", Value::Null);
        held.frame(Vec::new());
        held.frame(Vec::new());
        assert!(!takes_back(&held.app, &held.ctx));
        held.frame(vec![back()]);
        assert_eq!(sheet(&held.ctx), Sheet::More);
        assert!(held.app.session.dirty(), "the changes are kept");
    }

    #[test]
    fn the_touch_map_has_no_tabs_or_zoom_buttons_and_the_layers_sheet_switches_views() {
        let mut held = Held::new();
        let first = held.app.session.map().name.clone();
        assert_eq!(held.find(&first), None, "no view tab");
        // Where the desktop's Zoom In button is.
        let res = held.app.session.map().camera.res;
        held.touch(&[egui::pos2(411.0 - 28.0, 28.0)]);
        assert_eq!(held.app.session.map().camera.res, res);
        run(&mut held.app, "map.new", json!({"name": "Second"}));
        run(&mut held.app, "layout.new", json!({"name": "Sheet A"}));
        run(&mut held.app, "layout.close", Value::Null);
        held.raise(Sheet::Layers, "Layers");
        for (name, map, layout) in [(first.as_str(), 0, None), ("Sheet A", 0, Some(0)), ("Second", 1, None)] {
            let chip = held.find(name).unwrap().center();
            held.touch(&[chip]);
            assert_eq!((held.app.session.project.active_map, held.app.session.active_layout), (map, layout), "{name}");
            assert_eq!(sheet(&held.ctx), Sheet::Layers);
        }
        // Over Model Designer, the map in view's own chip brings it back out.
        run(&mut held.app, "ui.modelDesigner", json!({}));
        held.raise(Sheet::Layers, "Layers");
        let chip = held.find("Second").unwrap().center();
        held.touch(&[chip]);
        assert!(!held.app.mb.shown(), "the map is in view again");
        assert_eq!((held.app.session.project.active_map, held.app.session.active_layout), (1, None));
    }

    #[test]
    fn coded_toasts_keep_the_original_diagnostic_reachable() {
        use egui_kittest::kittest::Queryable;
        for (size, touch_shell) in [(Vec2::new(360.0, 760.0), true), (Vec2::new(800.0, 360.0), true), (Vec2::new(1280.0, 720.0), false)] {
            let mut app = RustGisApp::with_sample();
            app.chrome = touch_shell.then_some(chrome);
            let original = format!(
                "[error.memory-budget-exceeded] The output grid is too large.\n\nline 2: original input and workspace details\n{}",
                "Retained diagnostic context\n".repeat(100) + "Unique diagnostic tail beyond the history limit"
            );
            let copied = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let captured = copied.clone();
            assert!(original.len() > rustgis_data::diagnostics::MAX_MESSAGE_BYTES);
            app.session.notify(original.clone(), true);
            app.session.notify("A later informational notice", false);
            assert!(app.session.diagnostics.records().iter().all(|r| !r.message.contains("Unique diagnostic tail")));
            let mut h = egui_kittest::Harness::builder().with_size(size).with_max_steps(12).build_ui_state(
                move |ui, app: &mut RustGisApp| {
                    app.logic(ui.ctx());
                    app.ui(ui);
                    ui.ctx().output(|output| {
                        for command in &output.commands {
                            if let egui::OutputCommand::CopyText(text) = command {
                                captured.borrow_mut().push(text.clone());
                            }
                        }
                    });
                },
                app,
            );
            h.run();
            h.get_by_label("The output grid is too large.");
            assert!(h.query_by_label_contains("original input and workspace details").is_none());
            if !touch_shell {
                // The desktop leads to Messages, which cuts a message this long.
                h.get_by_label("Show in Messages");
                assert!(h.query_by_label("Technical details").is_none());
                h.get_by_label("Copy whole message").click();
                h.run();
                assert!(copied.borrow().iter().any(|text| text == &original), "copy keeps the complete original diagnostic");
                continue;
            }
            assert!(h.query_by_label("Show in Messages").is_none());
            assert!(h.get_by_label("Technical details").rect().height() >= TARGET);
            h.get_by_label("Technical details").click();
            h.run();
            h.get_by_label(original.as_str());
            let copy = h.get_by_label("Copy diagnostics").rect();
            assert!(copy.height() >= TARGET);
            let map = h.state().map.view_rect.unwrap().0;
            assert!(map.contains_rect(copy), "copy control {copy:?} must stay over the map {map:?}");
            h.get_by_label("Copy diagnostics").click();
            h.run();
            assert!(copied.borrow().iter().any(|text| text == &original), "copy keeps the complete original diagnostic");
            // An expanded toast remains available after the ordinary six-second expiry.
            h.remove_cursor();
            h.run_steps(30);
            h.get_by_label(original.as_str());
        }
    }

    #[test]
    fn expanded_toast_survives_a_rendering_pause_until_collapsed() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.chrome = Some(chrome);
        app.session.notify("[error.memory-budget-exceeded] The output grid is too large.\n\nOriginal diagnostic", true);
        let mut h = egui_kittest::Harness::builder().with_size(Vec2::new(360.0, 760.0)).with_max_steps(12).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run();
        h.get_by_label("Technical details").click();
        h.run();
        h.get_by_label("Copy diagnostics");
        h.remove_cursor();
        let resumed = h.ctx.input(|i| i.time) + 10.0;
        h.input_mut().time = Some(resumed);
        h.run();
        h.get_by_label("Copy diagnostics");
        h.get_by_label("Technical details").click();
        h.run();
        h.remove_cursor();
        h.input_mut().time = Some(h.ctx.input(|i| i.time) + 10.0);
        h.run();
        assert!(h.query_by_label("Technical details").is_none());
    }

    #[test]
    fn expanded_toast_ownership_is_bounded_without_losing_kept_details() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.chrome = Some(chrome);
        let mut h = egui_kittest::Harness::builder().with_size(Vec2::new(360.0, 760.0)).with_max_steps(12).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run();
        for n in 0..8 {
            h.state_mut().session.notify(
                format!("[error.memory-budget-exceeded] Output {n} is too large.\n\n{}", "Original diagnostic context\n".repeat(100)),
                true,
            );
            h.run();
            h.get_all_by_label("Technical details").next().unwrap().click();
            h.run();
            h.remove_cursor();
            h.input_mut().time = Some(h.ctx.input(|i| i.time) + 10.0);
            h.run();
            assert_eq!(h.state().map.toasts.len(), (n + 1).min(3), "expired owners must release their full strings");
            assert!(h.state().map.toasts.iter().all(|t| t.details_open && t.details.is_some()));
            assert!(h.state().map.toasts.iter().filter_map(|t| t.details.as_ref()).map(String::len).sum::<usize>() <= 3 * 8192);
        }
        assert_eq!(h.state().map.toasts.first().unwrap().text, "Output 5 is too large.");
        let kept: Vec<u64> = h.state().map.toasts.iter().map(|t| t.id).collect();
        for n in 0..3 {
            h.state_mut().session.notify(format!("Later information {n}"), false);
        }
        h.run();
        h.input_mut().time = Some(h.ctx.input(|i| i.time) + 10.0);
        h.run();
        assert_eq!(h.state().map.toasts.iter().map(|t| t.id).collect::<Vec<_>>(), kept);
        h.get_by_label("Copy diagnostics");
        for _ in 0..3 {
            h.get_all_by_label("Technical details").next().unwrap().click();
            h.run();
            h.remove_cursor();
            h.input_mut().time = Some(h.ctx.input(|i| i.time) + 10.0);
            h.run();
        }
        assert!(h.state().map.toasts.is_empty());
    }

    /// Toasts stand above the map's foot, as many of them as fit there, never over the sheet.
    #[test]
    fn toasts_stand_over_the_map_and_off_the_sheet() {
        let mut held = Held::new();
        held.raise(Sheet::Layers, "Layers");
        for i in 0..3 {
            // Several lines each: taller than a one-line toast.
            held.app.session.notify(format!("Toast {i}\nline 2\nline 3\nline 4"), false);
        }
        // A toast's first frame measures it, unseen.
        held.frame(Vec::new());
        let words = held.frame(Vec::new());
        let foot = held.app.map.view_rect.unwrap().0.max.y;
        let toasts: Vec<Rect> = words.iter().filter(|(text, _)| text.starts_with("Toast ")).map(|(_, at)| *at).collect();
        assert!(toasts.len() > 1, "the map above the sheet has room for more than one: {toasts:?}");
        for (i, at) in toasts.iter().enumerate() {
            assert!(at.max.y <= foot, "{at:?} is over the sheet, below {foot}");
            assert!(toasts[i + 1..].iter().all(|other| !other.intersects(*at)), "{at:?} overlaps another");
        }
    }

    /// An older toast too tall for the room left above the newer ones waits, rather than being
    /// pushed down over them.
    #[test]
    fn a_toast_too_tall_for_the_room_left_waits() {
        let mut held = Held::new();
        held.raise(Sheet::Layers, "Layers");
        let tall: Vec<String> = (0..30).map(|i| format!("line {i}")).collect();
        held.app.session.notify(format!("Toast tall\n{}", tall.join("\n")), false);
        held.app.session.notify("Toast short 1", false);
        held.app.session.notify("Toast short 2", false);
        for _ in 0..3 {
            held.frame(Vec::new());
        }
        let words = held.frame(Vec::new());
        let toasts: Vec<(String, Rect)> = words.into_iter().filter(|(text, _)| text.starts_with("Toast ")).collect();
        assert!(toasts.iter().any(|(text, _)| text.starts_with("Toast short 2")), "the newest is shown: {toasts:?}");
        for (i, (_, at)) in toasts.iter().enumerate() {
            assert!(at.min.y >= 0.0, "{at:?} runs off the top");
            assert!(toasts[i + 1..].iter().all(|(_, other)| !other.intersects(*at)), "{at:?} overlaps another");
        }
    }

    /// Model Designer, left open in the desktop interface, has no tab here: its own button leaves it.
    #[test]
    fn model_designer_is_left_for_the_map_by_a_button_in_sight() {
        let mut held = Held::new();
        run(&mut held.app, "ui.modelDesigner", json!({}));
        // A model on the canvas, never saved: every way back keeps it.
        held.app.mb.graph = serde_json::from_value(json!({"nodes": [{"id": "in", "kind": "input", "layer": "Cities"}]})).unwrap();
        held.frame(Vec::new());
        assert_eq!(held.find("France"), None, "the model is in view, not the map");
        let back = held.find("Back to the map").unwrap();
        assert!(back.max.x <= 411.0, "{back:?}");
        held.touch(&[back.center()]);
        assert!(held.find("France").is_some());
        // Left open, its model is a view in the Layers sheet, which brings it back as it was.
        held.raise(Sheet::Layers, "Layers");
        let chip = held.find("Model Designer: Model").unwrap().center();
        held.touch(&[chip]);
        assert!(held.app.mb.shown());
        // With the sheet still up, Back to the map takes the first tap.
        assert_eq!(sheet(&held.ctx), Sheet::Layers);
        let back = held.find("Back to the map").unwrap();
        held.touch(&[back.center()]);
        assert!(!held.app.mb.shown(), "one tap goes back to the map");
        // Opened over a layout, it still goes back to the map.
        run(&mut held.app, "layout.new", json!({"name": "Sheet A"}));
        run(&mut held.app, "ui.modelDesigner", json!({}));
        held.frame(Vec::new());
        let back = held.find("Back to the map").unwrap();
        held.touch(&[back.center()]);
        assert_eq!(held.app.session.active_layout, None);
        assert!(held.find("France").is_some());
        // The layout it was opened over is gone, and the chip still brings it back to stay.
        held.raise(Sheet::Layers, "Layers");
        let chip = held.find("Model Designer: Model").unwrap().center();
        held.touch(&[chip]);
        held.frame(Vec::new());
        held.frame(Vec::new());
        assert!(held.app.mb.shown());
        assert_eq!(held.find("France"), None, "the model is in view, not the map");
        let nodes: Vec<_> = held.app.mb.graph.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(nodes, ["in"]);
    }

    #[test]
    fn a_finger_above_the_words_of_cancel_stops_a_download() {
        // Never answered, so the download stays under way until it is cancelled.
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/pin.geojson", server.local_addr().unwrap());
        let mut held = Held::new();
        run(&mut held.app, "ui.addUrl", json!({"url": url}));
        assert!(held.app.background_busy());
        let words = held.find("Cancel").unwrap();
        // Well outside a desktop button around the words, inside a finger's.
        held.touch(&[words.center() - Vec2::new(0.0, 19.0)]);
        assert!(!held.app.background_busy());
    }

    /// The sample's layer of `kind`, made the active one, as the sheet resolves it.
    fn target(app: &mut RustGisApp, kind: GeometryType) -> Target {
        let id = app.session.map().layers.iter().find(|l| l.geometry_type() == kind).map(|l| l.id).unwrap();
        run(app, "layer.select", json!({"layer": id}));
        let target = capture_layer(app, &Form::default()).unwrap();
        assert_eq!(target.id, id);
        target
    }

    fn count(app: &RustGisApp, id: u32) -> usize {
        app.session.map().layer(id).unwrap().dataset.features.len()
    }

    #[test]
    fn a_point_is_captured_where_the_map_is_centred_with_what_the_form_holds() {
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        // The sample's Cities are points.
        let cities = target(&mut app, GeometryType::Point);
        assert_eq!(cities.name, "Cities");
        let before = count(&app, cities.id);
        let layer = app.session.map().layer(cities.id).unwrap();
        let text = layer
            .dataset
            .fields
            .iter()
            .find(|f| f.ty == rustgis_ui_egui::rustgis_engine::data::FieldType::Text)
            .map(|f| f.name.clone())
            .unwrap();
        let mut state = Form { layer: Some(cities.instance), ..Form::default() };
        state.values.insert(text.clone(), "Field Camp".into());
        // With editing off, capturing turns it on, and says so.
        run(&mut app, "edit.enable", json!({"on": false}));
        assert!(!app.session.map().editing.settings.enabled);
        let mark = app.session.notice_mark();
        assert!(add_point(&mut app, cities.id, &state));
        assert!(app.session.map().editing.settings.enabled);
        assert!(app.session.notices_since(mark).iter().all(|n| !n.error));
        assert_eq!(app.session.notices_since(mark).len(), 2);
        assert_eq!(count(&app, cities.id), before + 1);
        // The sheet draws with the new point's layer, and for a map with nothing to capture into.
        frame(&mut app, &ctx, Sheet::Capture);
        let ids: Vec<u32> = app.session.map().layers.iter().map(|l| l.id).collect();
        for id in ids {
            run(&mut app, "layer.remove", json!({"layer": id}));
        }
        assert!(capture_layer(&app, &Form { layer: Some(cities.instance), ..Form::default() }).is_none());
        frame(&mut app, &ctx, Sheet::Capture);
    }

    #[test]
    fn a_line_and_a_polygon_are_captured_through_their_vertices() {
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        // Too few vertices make no geometry; enough make the kind's own.
        let square = [(10.0, 10.0), (11.0, 10.0), (11.0, 11.0), (10.0, 11.0)];
        assert_eq!(geometry(GeometryType::Polyline, &square[..1]), None);
        assert_eq!(geometry(GeometryType::Polygon, &square[..2]), None);
        let line = geometry(GeometryType::Polyline, &square[..2]).unwrap();
        assert_eq!(line, json!({"type": "LineString", "coordinates": [[10.0, 10.0], [11.0, 10.0]]}));
        // A polygon's ring closes on its first vertex.
        let ring = geometry(GeometryType::Polygon, &square).unwrap();
        assert_eq!(ring["coordinates"][0].as_array().unwrap().len(), 5);
        assert_eq!(ring["coordinates"][0][0], ring["coordinates"][0][4]);
        for (kind, shape, word) in [(GeometryType::Polyline, line, "line"), (GeometryType::Polygon, ring, "polygon")] {
            let layer = target(&mut app, kind);
            let before = count(&app, layer.id);
            let mark = app.session.notice_mark();
            assert!(add_feature(&mut app, layer.id, &Form::default(), shape));
            assert_eq!(count(&app, layer.id), before + 1);
            let said: Vec<_> = app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
            assert!(said.iter().any(|text| text.contains(word)), "{said:?}");
            // The sheet draws for the layer with a shape half drawn, its sketch over the map.
            set_form(&ctx, Form { vertices: square[..3].to_vec(), shown: Some(layer.instance), ..Form::default() });
            frame(&mut app, &ctx, Sheet::Capture);
            assert_eq!(form(&ctx).vertices.len(), 3);
        }
        // Closed by hand, on its first vertex: the ring is the same, and three in all are too few.
        let by_hand = [square[0], square[1], square[2], square[3], square[0]];
        assert_eq!(geometry(GeometryType::Polygon, &by_hand), geometry(GeometryType::Polygon, &square));
        assert_eq!(geometry(GeometryType::Polygon, &[square[0], square[1], square[0]]), None);
        // A line may come back to where it began.
        assert!(geometry(GeometryType::Polyline, &[square[0], square[1], square[0]]).is_some());
        // A vertex where the last one is isn't placed; one anywhere else is.
        let mut drawing = Form::default();
        assert!(drawing.place(square[0]));
        assert!(!drawing.place(square[0]));
        assert!(drawing.place(square[1]));
        assert_eq!(drawing.vertices, square[..2]);
        // A shape of the wrong kind for its layer is refused, and said.
        let cities = target(&mut app, GeometryType::Point);
        let before = count(&app, cities.id);
        let mark = app.session.notice_mark();
        assert!(!add_feature(&mut app, cities.id, &Form::default(), geometry(GeometryType::Polyline, &square).unwrap()));
        assert_eq!(count(&app, cities.id), before);
        assert_eq!(app.session.notices_since(mark).iter().filter(|n| n.error).count(), 1);
    }

    #[test]
    fn the_sheet_follows_the_active_layer_until_a_chip_chooses_another() {
        let mut app = RustGisApp::with_sample();
        let cities = target(&mut app, GeometryType::Point);
        let rivers = target(&mut app, GeometryType::Polyline);
        // Nothing chosen: the active layer, whichever it is, and it is followed as it changes.
        for layer in [&cities, &rivers] {
            run(&mut app, "layer.select", json!({"layer": layer.id}));
            assert_eq!(capture_layer(&app, &Form::default()).map(|l| l.id), Some(layer.id));
        }
        // Drawing the sheet doesn't choose: the next frame still follows the active layer.
        let ctx = egui::Context::default();
        frame(&mut app, &ctx, Sheet::Capture);
        assert_eq!(form(&ctx).layer, None);
        // A chip's choice wins over the active layer.
        run(&mut app, "layer.select", json!({"layer": cities.id}));
        assert_eq!(capture_layer(&app, &Form { layer: Some(rivers.instance), ..Form::default() }).map(|l| l.id), Some(rivers.id));
        // A choice made for another map's or project's layer is no choice here, whatever its id.
        assert_eq!(capture_layer(&app, &Form { layer: Some(u64::MAX), ..Form::default() }).map(|l| l.id), Some(cities.id));
        // The sample opened again: its Cities is another layer, though its id is the same.
        app.session.mark_saved();
        run(&mut app, "project.sample", Value::Null);
        let again = capture_layers(&app).into_iter().find(|l| l.id == cities.id).map(|l| l.instance);
        assert!(again.is_some() && again != Some(cities.instance), "{again:?}");
    }

    /// A draft typed for a field a join has since added isn't submitted, and is dropped (#4161).
    #[test]
    fn a_draft_of_a_joined_field_is_neither_submitted_nor_kept() {
        let mut app = RustGisApp::with_sample();
        let id = target(&mut app, GeometryType::Point).id;
        let layer = app.session.map().layer(id).unwrap();
        let key = layer.dataset.fields[0].name.clone();
        let instance = layer.instance_id();
        let csv = serde_json::json!({"fileName": "notes.csv", "text": "k,note\nx,a\n", "name": "notes"});
        app.session.run("layer.addDataText", &csv).unwrap();
        let join = serde_json::json!({"layer": id, "field": key, "joinTable": "notes", "joinField": "k"});
        app.session.run("layer.addJoin", &join).unwrap();
        app.session.active_layer = Some(id);
        let draft = || Form { shown: Some(instance), values: [("notes.note".to_string(), "b".to_string())].into(), ..Form::default() };
        let before = count(&app, id);
        assert!(
            add_point(&mut app, id, &draft()),
            "{:?}",
            app.session.notices_since(0).iter().map(|n| n.text.to_string()).collect::<Vec<_>>()
        );
        assert_eq!(count(&app, id), before + 1);

        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(411., 914.))
            .build_ui_state(|ui, app: &mut RustGisApp| chrome(app, ui), app);
        let ctx = h.ctx.clone();
        set_sheet(&ctx, Sheet::Capture);
        set_form(&ctx, draft());
        h.run_steps(2);
        assert!(!form(&ctx).values.contains_key("notes.note"), "{:?}", form(&ctx).values);
    }

    #[test]
    fn text_in_a_field_of_numbers_keeps_the_point_from_being_added_and_is_said() {
        use rustgis_ui_egui::rustgis_engine::data::FieldType;
        let mut app = RustGisApp::with_sample();
        let id = target(&mut app, GeometryType::Point).id;
        let layer = app.session.map().layer(id).unwrap();
        let before = layer.dataset.features.len();
        let number =
            layer.dataset.fields.iter().find(|f| matches!(f.ty, FieldType::Integer | FieldType::Double)).map(|f| f.name.clone()).unwrap();
        let mut state = Form::default();
        state.values.insert(number.clone(), "many".into());
        let mark = app.session.notice_mark();
        assert!(!add_point(&mut app, id, &state));
        assert_eq!(count(&app, id), before);
        let said: Vec<_> = app.session.notices_since(mark).iter().filter(|n| n.error).collect();
        assert_eq!(said.len(), 1);
        assert!(said[0].text.contains(&number), "{}", said[0].text);
        // A number there goes in, with no error.
        state.values.insert(number, "12".into());
        let mark = app.session.notice_mark();
        assert!(add_point(&mut app, id, &state));
        assert!(app.session.notices_since(mark).iter().all(|n| !n.error));
    }

    #[test]
    fn a_fields_list_range_and_template_come_from_the_layers_design() {
        use rustgis_ui_egui::rustgis_engine::data::{Field, FieldType};
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        let cities = target(&mut app, GeometryType::Point);
        let fields = app.session.map().layer(cities.id).unwrap().dataset.fields.clone();
        let text = fields.iter().find(|f| f.ty == FieldType::Text).unwrap().clone();
        let number = fields.iter().find(|f| matches!(f.ty, FieldType::Integer | FieldType::Double)).unwrap().clone();
        // No design yet: both are typed into. A yes/no field always has its two values.
        let layer = app.session.map().layer(cities.id).unwrap();
        assert_eq!(choices(layer, &text), None);
        assert_eq!(range_of(layer, &number.name), None);
        let yes_no = choices(layer, &Field::new("surveyed", FieldType::Boolean)).unwrap();
        assert_eq!(yes_no.iter().map(|(stored, _)| stored.as_str()).collect::<Vec<_>>(), ["true", "false"]);
        // A coded domain gives the field a list, shown by description; a range gives its limits.
        let coded = json!({"layer": cities.id, "field": text.name, "coded": [["cap", "Capital"], ["town", ""]], "force": true});
        run(&mut app, "data.domain", coded);
        run(&mut app, "data.domain", json!({"layer": cities.id, "field": number.name, "min": 0, "max": 10, "force": true}));
        let layer = app.session.map().layer(cities.id).unwrap();
        assert_eq!(choices(layer, &text), Some(vec![("cap".into(), "Capital".into()), ("town".into(), "town".into())]));
        assert_eq!(range_of(layer, &number.name), Some((0.0, 10.0)));
        assert_eq!(choices(layer, &number), None);
        // A template's defaults fill what the form leaves empty.
        run(&mut app, "edit.template", json!({"layer": cities.id, "name": "Capital", "defaults": {text.name.clone(): "cap"}}));
        let state = Form { template: Some("Capital".into()), ..Form::default() };
        assert!(add_point(&mut app, cities.id, &state));
        let layer = app.session.map().layer(cities.id).unwrap();
        let column = layer.dataset.fields.iter().position(|f| f.name == text.name).unwrap();
        assert_eq!(layer.dataset.features.last().unwrap().attrs[column].to_string(), "cap");
        // A template the layer no longer has is not asked for: the point is still added.
        let before = count(&app, cities.id);
        assert!(add_point(&mut app, cities.id, &Form { template: Some("Gone".into()), ..Form::default() }));
        assert_eq!(count(&app, cities.id), before + 1);
        // A value outside the list is refused by the command, and said.
        let mut state = Form::default();
        state.values.insert(text.name.clone(), "village".into());
        let mark = app.session.notice_mark();
        assert!(!add_point(&mut app, cities.id, &state));
        assert!(app.session.notices_since(mark).iter().any(|n| n.error));
        // A code of no text is not offered: it would show as chosen whenever nothing is. The
        // command refuses one; a design read from a project may still hold one.
        let coded = json!({"layer": cities.id, "field": text.name, "coded": [["", "None"], ["cap", "Capital"]], "force": true});
        assert!(app.session.run("data.domain", &coded).is_err());
        use rustgis_ui_egui::rustgis_engine::data::Value as Stored;
        use rustgis_ui_egui::rustgis_engine::map::design::{Domain, DomainKind};
        let none = (Stored::Text(String::new()), "None".to_string());
        let mut copy = app.session.map().layer(cities.id).unwrap().clone();
        copy.design.domains = vec![Domain {
            field: text.name.clone(),
            kind: DomainKind::Coded(vec![none.clone(), (Stored::Text("cap".into()), "Capital".into())]),
        }];
        assert_eq!(choices(&copy, &text), Some(vec![("cap".into(), "Capital".into())]));
        // With no code left to offer, the field is typed into, as one without a list is.
        copy.design.domains = vec![Domain { field: text.name.clone(), kind: DomainKind::Coded(vec![none]) }];
        assert_eq!(choices(&copy, &text), None);
        // A template chosen and since removed is let go by the sheet, with a notice.
        set_form(&ctx, Form { shown: Some(cities.instance), template: Some("Gone".into()), ..Form::default() });
        let mark = app.session.notice_mark();
        frame(&mut app, &ctx, Sheet::Capture);
        assert_eq!(form(&ctx).template, None);
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("Gone")));
        // The sheet draws the lists, the range hint and the templates.
        set_form(&ctx, Form { shown: Some(cities.instance), template: Some("Capital".into()), ..Form::default() });
        frame(&mut app, &ctx, Sheet::Capture);
        assert_eq!(form(&ctx).template.as_deref(), Some("Capital"));
    }

    #[test]
    fn the_devices_position_is_drawn_and_the_map_goes_to_it() {
        use rustgis_ui_egui::rustgis_engine::platform::Fix;
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        // No position yet: going to it says so, and the map stays.
        let before = cross_place(&app);
        let mark = app.session.notice_mark();
        go_to_position(&mut app);
        assert_eq!(cross_place(&app), before);
        assert_eq!(app.session.notices_since(mark).len(), 1);
        // With one, the map's middle (the capture cross) goes to it.
        app.locate = true;
        app.position = Some(Fix { lon: 30.0, lat: -2.0, accuracy: Some(5.0), time: None, elapsed_realtime_nanos: None });
        go_to_position(&mut app);
        let (lon, lat) = cross_place(&app).unwrap();
        assert!((lon - 30.0).abs() < 1e-6 && (lat + 2.0).abs() < 1e-6, "{lon} {lat}");
        // Every sheet draws with the position on the map, its ring too (a wide one, to be drawn).
        // An accuracy out of all measure draws too, without its ring.
        for accuracy in [500_000.0, 1e300, f64::INFINITY] {
            app.position = Some(Fix { lon: 30.0, lat: -2.0, accuracy: Some(accuracy), time: None, elapsed_realtime_nanos: None });
            for shown in [Sheet::None, Sheet::Capture, Sheet::More] {
                frame(&mut app, &ctx, shown);
            }
        }
    }

    #[test]
    fn a_map_naming_a_missing_area_is_not_offered_for_sending() {
        let mut app = RustGisApp::with_sample();
        app.session.map_mut().offline_area_id = Some("gone".into());
        assert!(!can_send_field_package(&app));
    }

    #[test]
    fn live_position_prefers_a_recent_accurate_android_fix() {
        use rustgis_ui_egui::rustgis_engine::platform::Event;

        let mut app = RustGisApp::with_sample();
        app.locate = true;
        let mut received = Vec::new();
        for (line, expected_lat) in [
            ("position\t2.2945\t48.85840\t5\t10000\t1000000000", 48.85840),
            // One second later, the network fix is 150 m north. The wall clock jumped ahead.
            ("position\t2.2945\t48.85975\t150\t20000\t2000000000", 48.85840),
            // Exactly five seconds after the GPS fix, the network fix can replace it.
            ("position\t2.2945\t48.85975\t150\t24000\t6000000000", 48.85975),
            // A newer, better fix replaces the network fix even if the wall clock went back.
            ("position\t2.2945\t48.85850\t4\t8000\t7000000000", 48.85850),
            // A late GPS fix is older, even though its wall clock time and accuracy look better.
            ("position\t2.2945\t48.85830\t3\t30000\t6999999999", 48.85850),
        ] {
            let Event::Position(fix) = Event::parse(line) else { panic!("invalid position event: {line}") };
            received.push(fix);
            app.report_position(fix);
            assert_eq!(app.position.unwrap().lat, expected_lat);
            go_to_position(&mut app);
            let (_, lat) = cross_place(&app).unwrap();
            assert!((lat - expected_lat).abs() < 1e-6, "{lat}");
        }
        // Track recording and averaging still receive every fix in arrival order.
        assert_eq!(app.fixes.into_iter().collect::<Vec<_>>(), received);
    }

    #[test]
    fn live_position_uses_the_fix_timestamp_without_a_monotonic_clock() {
        use rustgis_ui_egui::rustgis_engine::platform::Fix;

        let mut app = RustGisApp::with_sample();
        let current = Fix { lon: 30.0, lat: -2.0, accuracy: Some(5.0), time: Some(10_000), elapsed_realtime_nanos: None };
        app.report_position(current);
        // A little less accurate: GPS jitter still moves the marker.
        let jitter = Fix { accuracy: Some(8.0), time: Some(11_000), ..current };
        app.report_position(jitter);
        assert_eq!(app.position, Some(jitter));
        // Much less accurate and recent: held back until five seconds have passed.
        app.report_position(Fix { accuracy: None, time: Some(15_999), ..jitter });
        assert_eq!(app.position, Some(jitter));
        let stale = Fix { accuracy: None, time: Some(16_000), ..jitter };
        app.report_position(stale);
        assert_eq!(app.position, Some(stale));
        // A late fix, a little older than the shown one, is dropped even though it is better.
        app.report_position(Fix { accuracy: Some(1.0), time: Some(15_999), ..current });
        assert_eq!(app.position, Some(stale));
        // The clock set back: the fix is taken instead of freezing the position.
        let after_step = Fix { accuracy: Some(5.0), time: Some(1_000), ..current };
        app.report_position(after_step);
        assert_eq!(app.position, Some(after_step));
        let next = Fix { accuracy: Some(5.0), time: Some(2_000), ..current };
        app.report_position(next);
        assert_eq!(app.position, Some(next));
    }

    #[test]
    fn a_required_field_left_empty_is_named_and_a_default_fills_it() {
        use rustgis_ui_egui::rustgis_engine::data::FieldType;
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        let cities = target(&mut app, GeometryType::Point);
        let text =
            app.session.map().layer(cities.id).unwrap().dataset.fields.iter().find(|f| f.ty == FieldType::Text).unwrap().name.clone();
        let rule = json!({"layer": cities.id, "name": "named", "kind": "constraint", "expression": format!("{text} IS NOT NULL")});
        run(&mut app, "data.attributeRule", rule);
        assert_eq!(form::required(app.session.map().layer(cities.id).unwrap()), std::slice::from_ref(&text));
        // Empty: nothing is added, and the field is named.
        let before = count(&app, cities.id);
        let mark = app.session.notice_mark();
        assert!(!add_point(&mut app, cities.id, &Form::default()));
        assert_eq!(count(&app, cities.id), before);
        let said: Vec<_> = app.session.notices_since(mark).iter().filter(|n| n.error).map(|n| n.text.clone()).collect();
        assert!(said.len() == 1 && said[0].contains(&text), "{said:?}");
        // Filled, or filled by the template chosen: added.
        let mut state = Form::default();
        state.values.insert(text.clone(), "Camp".into());
        assert!(add_point(&mut app, cities.id, &state));
        run(&mut app, "edit.template", json!({"layer": cities.id, "name": "Camp", "defaults": {text.clone(): "Camp"}}));
        assert!(add_point(&mut app, cities.id, &Form { template: Some("Camp".into()), ..Form::default() }));
        assert_eq!(count(&app, cities.id), before + 2);
        // The sheet draws the marked field, a contingent set's chips and an open calendar.
        let number =
            app.session.map().layer(cities.id).unwrap().dataset.fields.iter().find(|f| f.ty != FieldType::Text).unwrap().name.clone();
        let set = json!({"layer": cities.id, "name": "pair", "fields": [text, number], "combos": [["Camp", 1], ["Town", 2]]});
        run(&mut app, "data.contingentValues", set);
        assert_eq!(form::contingent(app.session.map().layer(cities.id).unwrap(), &text, &state.values).map(|v| v.len()), Some(2));
        // A calendar open on a field the contingent values narrow to chips closes: its toggle is
        // gone with the text box.
        set_form(&ctx, Form { shown: Some(cities.instance), calendar: Some((text, (2026, 3))), ..Form::default() });
        frame(&mut app, &ctx, Sheet::Capture);
        assert!(form(&ctx).calendar.is_none());
        // On a date field typed into, it stays open and draws.
        run(&mut app, "edit.addField", json!({"layer": cities.id, "name": "seen", "type": "date"}));
        set_form(&ctx, Form { shown: Some(cities.instance), calendar: Some(("seen".into(), (2026, 3))), ..Form::default() });
        frame(&mut app, &ctx, Sheet::Capture);
        assert!(form(&ctx).calendar.is_some());
    }

    #[test]
    fn the_snap_is_looked_for_again_once_a_layers_shapes_change() {
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        target(&mut app, GeometryType::Polyline);
        frame(&mut app, &ctx, Sheet::Capture);
        assert!(form(&ctx).snap_for.is_some());
        // A stale snap the cache holds, then features read in the background: it is let go.
        let stale = edit::Snapped { lon: 1.0, lat: 2.0, kind: "vertex" };
        set_form(&ctx, Form { snap: Some(stale), ..form(&ctx) });
        frame(&mut app, &ctx, Sheet::Capture);
        // Nothing changed since the snap was found: the one held is kept.
        assert_eq!(form(&ctx).snap, Some(stale));
        // A layer's shapes put in place, as the map view does with a streamed layer's features.
        let id = app.session.map().layers[0].id;
        app.session.map_mut().layer_mut(id).unwrap().touch_geometry();
        frame(&mut app, &ctx, Sheet::Capture);
        assert_ne!(form(&ctx).snap, Some(stale));
    }

    #[test]
    fn a_vertex_put_on_the_one_next_to_it_is_found_and_a_place_apart_is_not() {
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        let rivers = target(&mut app, GeometryType::Polyline);
        let shape = app.session.map().layer(rivers.id).unwrap().dataset.features[0].geometry.clone().unwrap();
        let vertices = shape.vertices();
        let ((first, a), (second, b), (_, c)) = (vertices[0], vertices[1], vertices[2]);
        run(&mut app, "map.goToXY", json!({"lon": b.x, "lat": b.y, "scale": 50_000}));
        frame(&mut app, &ctx, Sheet::Capture);
        // Moved onto the vertex before or after it, or one added after it on itself or the next.
        assert!(edit::doubles(&app, &shape, second, "move", (a.x, a.y)));
        assert!(edit::doubles(&app, &shape, second, "move", (c.x, c.y)));
        assert!(edit::doubles(&app, &shape, second, "insert", (b.x, b.y)));
        assert!(edit::doubles(&app, &shape, second, "insert", (c.x, c.y)));
        assert!(edit::doubles(&app, &shape, first, "insert", (b.x, b.y)));
        // A place between them is fine, and so is moving a vertex where it already is.
        let between = ((b.x + c.x) / 2.0, (b.y + c.y) / 2.0);
        assert!(!edit::doubles(&app, &shape, second, "move", between));
        assert!(!edit::doubles(&app, &shape, second, "insert", between));
        assert!(!edit::doubles(&app, &shape, second, "move", (b.x, b.y)));
        assert!(!edit::doubles(&app, &shape, second, "delete", (a.x, a.y)));
    }

    #[test]
    fn a_feature_under_the_cross_is_picked_and_its_vertices_moved_inserted_and_deleted() {
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        let rivers = target(&mut app, GeometryType::Polyline);
        let shape = app.session.map().layer(rivers.id).unwrap().dataset.features[0].geometry.clone().unwrap();
        let feature = app.session.map().layer(rivers.id).unwrap().dataset.features[0].id;
        let (first, at) = shape.vertices()[1];
        // The cross on the river's second vertex, close in.
        run(&mut app, "map.goToXY", json!({"lon": at.x, "lat": at.y, "scale": 50_000}));
        frame(&mut app, &ctx, Sheet::Capture);
        assert_eq!(edit::feature_at_cross(&mut app, rivers.id), Some(feature));
        let row = edit::row_of(&app, rivers.id, feature).unwrap();
        let middle = app.map.view_rect.unwrap().0.center();
        assert_eq!(edit::vertex_near(&app, &shape, middle), Some(first));
        let vertices = shape.vertices().len();
        // Moved, then a vertex inserted after it (and picked), then that one deleted.
        let moved = (at.x + 0.001, at.y + 0.001);
        assert_eq!(edit::vertex(&mut app, rivers.id, row, first, "move", Some(moved)), Some(Some(first)));
        let now = edit::shape(&app, rivers.id, row).unwrap();
        assert_eq!(now.vertex(first).map(|c| (c.x, c.y)), Some(moved));
        let inserted = edit::vertex(&mut app, rivers.id, row, first, "insert", Some((at.x, at.y))).unwrap();
        assert_eq!(inserted, Some(VertexId::new(first.part, first.ring, first.index + 1)));
        assert_eq!(edit::shape(&app, rivers.id, row).unwrap().vertices().len(), vertices + 1);
        assert_eq!(edit::vertex(&mut app, rivers.id, row, inserted.unwrap(), "delete", None), Some(None));
        assert_eq!(edit::shape(&app, rivers.id, row).unwrap().vertices().len(), vertices);
        // The sheet draws in Edit mode with the feature and its vertex picked.
        set_form(
            &ctx,
            Form {
                shown: Some(rivers.instance),
                edit_mode: true,
                editing: Some(edit::Editing::feature(feature).picking(Some(first), edit::shape(&app, rivers.id, row).as_ref())),
                ..Form::default()
            },
        );
        frame(&mut app, &ctx, Sheet::Capture);
        assert_eq!(form(&ctx).editing.map(|e| e.feature), Some(feature));
        // Deleted, only it: the sheet lets it go.
        // With nothing selected anywhere it is deleted too (Pick Feature selects nothing).
        let cities = app.session.map().layers.iter().find(|l| l.geometry_type() == GeometryType::Point).unwrap().id;
        let before = count(&app, rivers.id);
        let last = before - 1;
        assert!(app.session.map().layers.iter().all(|l| l.selection.is_empty()));
        assert!(edit::delete_feature(&mut app, rivers.id, last));
        assert_eq!(count(&app, rivers.id), before - 1);
        run(&mut app, "edit.undo", Value::Null);
        assert_eq!(count(&app, rivers.id), before);
        // A selection on another layer is left as it was.
        run(&mut app, "select.rows", json!({"layer": cities, "rows": [0, 2]}));
        let cities_before = count(&app, cities);
        assert!(edit::delete_feature(&mut app, rivers.id, row));
        assert_eq!(count(&app, rivers.id), before - 1);
        assert_eq!(count(&app, cities), cities_before);
        assert_eq!(app.session.map().layer(cities).unwrap().selection, [0, 2]);
        assert_eq!(edit::row_of(&app, rivers.id, feature), None);
        frame(&mut app, &ctx, Sheet::Capture);
        assert_eq!(form(&ctx).editing, None);
        // Undone: it comes back.
        run(&mut app, "edit.undo", Value::Null);
        assert_eq!(count(&app, rivers.id), before);
    }

    #[test]
    fn with_snapping_on_the_cross_snaps_to_a_feature_in_reach() {
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        let cities = target(&mut app, GeometryType::Point);
        let at = match app.session.map().layer(cities.id).unwrap().dataset.features[0].geometry.clone().unwrap() {
            rustgis_ui_egui::rustgis_engine::data::Geometry::Point(c) => c,
            other => panic!("{other:?}"),
        };
        run(&mut app, "map.goToXY", json!({"lon": at.x + 0.0005, "lat": at.y, "scale": 50_000}));
        frame(&mut app, &ctx, Sheet::Capture);
        let near = cross_place(&app).unwrap();
        // Off: no snapping. On: the city's place.
        run(&mut app, "edit.snapping", json!({"on": false}));
        assert_eq!(edit::snap(&mut app, near, None), None);
        run(&mut app, "edit.snapping", json!({"on": true}));
        let snapped = edit::snap(&mut app, near, None).unwrap();
        assert!((snapped.lon - at.x).abs() < 1e-9 && (snapped.lat - at.y).abs() < 1e-9, "{snapped:?}");
        // A point added then is where it snapped, and the sheet shows it snapped.
        frame(&mut app, &ctx, Sheet::Capture);
        let state = form(&ctx);
        assert!(state.snap.is_some());
        assert!(add_point(&mut app, cities.id, &state));
        // There to within a round trip through the map's projection.
        match app.session.map().layer(cities.id).unwrap().dataset.features.last().unwrap().geometry.clone() {
            Some(rustgis_ui_egui::rustgis_engine::data::Geometry::Point(c)) => {
                assert!((c.x - at.x).abs() < 1e-9 && (c.y - at.y).abs() < 1e-9)
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn positions_are_kept_coming_out_of_sight_while_a_track_is_recorded() {
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        frame(&mut app, &ctx, Sheet::None);
        assert!(!app.keep_locating);
        start_track(&mut app, &ctx);
        assert!(app.locate);
        frame(&mut app, &ctx, Sheet::None);
        assert!(app.keep_locating);
        // Positioning ended by Android, the track still recording: no service out of sight.
        app.locate = false;
        frame(&mut app, &ctx, Sheet::None);
        assert!(!app.keep_locating);
        app.locate = true;
        frame(&mut app, &ctx, Sheet::None);
        assert!(app.keep_locating);
        // Stopped: no longer, and the track (too short here) is said, not kept.
        stop_track(&mut app, &ctx);
        frame(&mut app, &ctx, Sheet::None);
        assert!(!app.keep_locating);
    }

    /// On a phone with text fields of its own, a Capture field is a box that opens one when
    /// tapped, with the field's value, label and kind; what is typed there fills the field as it
    /// changes, and goes with the feature added. An answer for another field, or an earlier
    /// opening's close arriving after the field was opened again, fills or ends nothing; text for
    /// a field whose layer Capture no longer adds to is said, not kept.
    #[test]
    fn a_field_typed_into_with_the_systems_text_field_fills_the_feature() {
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        let cities = target(&mut app, GeometryType::Point);
        run(&mut app, "edit.addField", json!({"layer": cities.id, "name": "note", "type": "text"}));
        let index = app.session.map().layer(cities.id).unwrap().dataset.field_index("note").unwrap();
        let asked: std::rc::Rc<std::cell::RefCell<Vec<TextEntry>>> = Default::default();
        let asking = asked.clone();
        app.services.enter_text = Some(Box::new(move |entry| {
            asking.borrow_mut().push(entry.clone());
            Ok(())
        }));
        set_form(&ctx, Form { shown: Some(cities.instance), values: [("note".to_string(), "Old".to_string())].into(), ..Form::default() });
        // The field's box is beside its label, which says where it is: on a tall window, as the
        // field added comes after the layer's own.
        let screen = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(411.0, 2400.0));
        set_sheet(&ctx, Sheet::Capture);
        let mut label = None;
        for _ in 0..3 {
            let output = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| chrome(&mut app, ui));
            label = label.or_else(|| {
                output.shapes.iter().find_map(|painted| match &painted.shape {
                    egui::epaint::Shape::Text(text) if text.galley.text() == "note" => Some(text.visual_bounding_rect()),
                    _ => None,
                })
            });
            output.drop_without_applying_deltas();
        }
        let label = label.expect("the field's label is drawn");
        // Every frame on the same window: egui finds what a press is on by the frame before it.
        let draw = |app: &mut RustGisApp| {
            ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| chrome(app, ui))
                .drop_without_applying_deltas();
        };
        let tap = |app: &mut RustGisApp| {
            draw(app);
            let at = egui::pos2(label.left() + 160.0, label.center().y);
            for pressed in [true, false] {
                let events = vec![
                    egui::Event::PointerMoved(at),
                    egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE },
                ];
                let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
                ctx.run_ui(input, |ui| chrome(app, ui)).drop_without_applying_deltas();
            }
        };
        tap(&mut app);
        let first = entry_id(cities.instance, index, 0);
        assert_eq!(
            *asked.borrow(),
            vec![TextEntry { id: first.clone(), value: "Old".into(), label: "note".into(), kind: TextKind::Plain, done: "Done".into() }]
        );
        assert_eq!(form(&ctx).entering.map(|e| e.id), Some(first.clone()));
        // Typed: each change fills the field; another field's answer fills nothing.
        app.typed.push(Typed::Text { id: first.clone(), text: "Lan".into() });
        app.typed.push(Typed::Text { id: entry_id(cities.instance + 1, index, 0), text: "Elsewhere".into() });
        draw(&mut app);
        assert_eq!(form(&ctx).values.get("note").map(String::as_str), Some("Lan"));
        // Opened again before the first one's close arrived: that close ends nothing, and the
        // second one's text still fills the field.
        tap(&mut app);
        let second = entry_id(cities.instance, index, 1);
        assert_eq!(asked.borrow().last().map(|e| (e.id.clone(), e.value.clone())), Some((second.clone(), "Lan".into())));
        app.typed.push(Typed::Closed { id: first, failed: None });
        app.typed.push(Typed::Text { id: second.clone(), text: "Lantern\tpost".into() });
        app.typed.push(Typed::Closed { id: second.clone(), failed: None });
        app.typed.push(Typed::Text { id: second, text: "After it closed".into() });
        draw(&mut app);
        let state = form(&ctx);
        assert!(app.typed.is_empty());
        assert_eq!(state.entering, None);
        assert_eq!(state.values.get("note").map(String::as_str), Some("Lantern\tpost"));
        assert!(add_point(&mut app, cities.id, &state));
        let layer = app.session.map().layer(cities.id).unwrap();
        assert_eq!(layer.dataset.value(layer.dataset.features.len() - 1, index).to_string(), "Lantern\tpost");
        // Capture adds to another layer while the box is open: what is typed is said, not kept.
        tap(&mut app);
        let third = asked.borrow().last().unwrap().id.clone();
        let polygons = target(&mut app, GeometryType::Polygon);
        let mark = app.session.notice_mark();
        app.typed.push(Typed::Text { id: third, text: "Lost".into() });
        draw(&mut app);
        let state = form(&ctx);
        assert_eq!(state.shown, Some(polygons.instance));
        assert!(!state.values.values().any(|v| v == "Lost"));
        assert_eq!(state.entering, None);
        let said: Vec<String> = app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].starts_with("What was typed for note wasn't kept: Capture no longer adds to its layer"), "{said:?}");
    }

    /// A feature saved at once leaves the form as one saved later does: the late text of the
    /// field still open (or replaced) is not put in the next feature, unchanged late text stays
    /// quiet, and changed late text is reported once.
    #[test]
    fn late_text_after_a_feature_saved_at_once_is_not_kept_for_the_next() {
        use egui_kittest::kittest::Queryable;

        // 1. Add Point Here (immediate point save) with an open field and a replaced field.
        let mut app = RustGisApp::with_sample();
        let cities = target(&mut app, GeometryType::Point);
        run(&mut app, "edit.addField", json!({"layer": cities.id, "name": "note", "type": "text"}));
        run(&mut app, "edit.addField", json!({"layer": cities.id, "name": "memo", "type": "text"}));
        let open = Entering { id: entry_id(cities.instance, 0, 0), instance: cities.instance, field: "note".into() };
        let prev = Entering { id: entry_id(cities.instance, 1, 1), instance: cities.instance, field: "memo".into() };
        let before = app.session.map().layer(cities.id).unwrap().dataset.features.len();
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(411., 914.))
            .build_ui_state(|ui, app: &mut RustGisApp| chrome(app, ui), app);
        let ctx = h.ctx.clone();
        set_sheet(&ctx, Sheet::Capture);
        set_form(
            &ctx,
            Form {
                shown: Some(cities.instance),
                entering: Some(open.clone()),
                replaced: Some(prev.clone()),
                values: [("note".into(), "Lan".into()), ("memo".into(), "M1".into())].into(),
                ..Form::default()
            },
        );
        h.run_steps(2);
        h.get_by_label("Add Point Here").click();
        h.run_steps(1);
        assert_eq!(h.state().session.map().layer(cities.id).unwrap().dataset.features.len(), before + 1);
        let state = form(&ctx);
        assert!(state.values.values().all(String::is_empty) && state.vertices.is_empty() && state.photos.is_empty());
        assert!(state.entering.is_none() && state.replaced.is_none());

        // Unchanged late text stays quiet and does not enter the next draft.
        let mark = h.state().session.notice_mark();
        h.state_mut().typed.push(Typed::Text { id: open.id.clone(), text: "Lan".into() });
        h.run_steps(1);
        assert!(form(&ctx).values.values().all(String::is_empty));
        assert!(h.state().session.notices_since(mark).is_empty());

        // Changed late text for the open field is reported once, even across multiple events.
        let mark = h.state().session.notice_mark();
        h.state_mut().typed.push(Typed::Text { id: open.id.clone(), text: "Lantern".into() });
        h.state_mut().typed.push(Typed::Text { id: open.id.clone(), text: "Lantern!".into() });
        h.run_steps(1);
        assert!(form(&ctx).values.values().all(String::is_empty));
        let said: Vec<String> = h.state().session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0], "What was typed for note wasn't kept: the feature was saved while it was typed.");

        // Changed late text for the replaced field is also reported once and kept out of the draft.
        let mark = h.state().session.notice_mark();
        h.state_mut().typed.push(Typed::Text { id: prev.id.clone(), text: "M2".into() });
        h.state_mut().typed.push(Typed::Closed { id: open.id, failed: None });
        h.state_mut().typed.push(Typed::Closed { id: prev.id, failed: None });
        h.run_steps(1);
        assert!(form(&ctx).values.values().all(String::is_empty));
        assert!(form(&ctx).retired.is_empty());
        let said: Vec<String> = h.state().session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0], "What was typed for memo wasn't kept: the feature was saved while it was typed.");

        // 2. Finish Line (immediate line save) also retires the open text field and reports late text.
        let mut app = RustGisApp::with_sample();
        let rivers = target(&mut app, GeometryType::Polyline);
        run(&mut app, "edit.addField", json!({"layer": rivers.id, "name": "note", "type": "text"}));
        app.session.active_layer = Some(rivers.id);
        let open = Entering { id: entry_id(rivers.instance, 0, 0), instance: rivers.instance, field: "note".into() };
        let before = app.session.map().layer(rivers.id).unwrap().dataset.features.len();
        let mut h = egui_kittest::Harness::builder()
            .allow_missing_glyphs()
            .with_size(egui::vec2(411., 914.))
            .build_ui_state(|ui, app: &mut RustGisApp| chrome(app, ui), app);
        let ctx = h.ctx.clone();
        set_sheet(&ctx, Sheet::Capture);
        set_form(
            &ctx,
            Form {
                shown: Some(rivers.instance),
                vertices: vec![(10.0, 45.0), (10.1, 45.1)],
                entering: Some(open.clone()),
                values: [("note".into(), "Lan".into())].into(),
                ..Form::default()
            },
        );
        h.run_steps(2);
        h.get_by_label("Finish Line").click();
        h.run_steps(1);
        assert_eq!(h.state().session.map().layer(rivers.id).unwrap().dataset.features.len(), before + 1);
        assert!(form(&ctx).vertices.is_empty() && form(&ctx).entering.is_none());

        let mark = h.state().session.notice_mark();
        h.state_mut().typed.push(Typed::Text { id: open.id, text: "Lantern".into() });
        h.run_steps(1);
        assert!(form(&ctx).values.values().all(String::is_empty));
        let said: Vec<String> = h.state().session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0], "What was typed for note wasn't kept: the feature was saved while it was typed.");
    }

    /// The system's text field sends its last text after the next field was opened in its place:
    /// that text goes in its own field; once that field is open again, an older opening's text
    /// can't be, and is said once.
    #[test]
    fn late_text_of_a_replaced_opening_fills_its_field_or_is_said() {
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        let cities = target(&mut app, GeometryType::Point);
        for name in ["note", "memo", "size"] {
            run(&mut app, "edit.addField", json!({"layer": cities.id, "name": name, "type": "text"}));
        }
        let fields = &app.session.map().layer(cities.id).unwrap().dataset;
        let (note, memo) = (fields.field_index("note").unwrap(), fields.field_index("memo").unwrap());
        app.services.enter_text = Some(Box::new(|_| Ok(())));
        set_form(&ctx, Form { shown: Some(cities.instance), ..Form::default() });
        let screen = Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(411.0, 2400.0));
        set_sheet(&ctx, Sheet::Capture);
        let mut labels = std::collections::BTreeMap::new();
        for _ in 0..3 {
            let output = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| chrome(&mut app, ui));
            for painted in &output.shapes {
                if let egui::epaint::Shape::Text(text) = &painted.shape
                    && ["note", "memo", "size"].contains(&text.galley.text())
                {
                    labels.entry(text.galley.text().to_string()).or_insert(text.visual_bounding_rect());
                }
            }
            output.drop_without_applying_deltas();
        }
        let draw = |app: &mut RustGisApp| {
            ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| chrome(app, ui))
                .drop_without_applying_deltas();
        };
        let tap = |app: &mut RustGisApp, name: &str| {
            draw(app);
            let label = labels[name];
            let at = egui::pos2(label.left() + 160.0, label.center().y);
            for pressed in [true, false] {
                let events = vec![
                    egui::Event::PointerMoved(at),
                    egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE },
                ];
                let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
                ctx.run_ui(input, |ui| chrome(app, ui)).drop_without_applying_deltas();
            }
        };
        // Note opened and typed into, then memo opened before note's last text arrived.
        tap(&mut app, "note");
        let first = entry_id(cities.instance, note, 0);
        app.typed.push(Typed::Text { id: first.clone(), text: "Lan".into() });
        draw(&mut app);
        tap(&mut app, "memo");
        assert_eq!(form(&ctx).entering.map(|e| e.id), Some(entry_id(cities.instance, memo, 1)));
        let mark = app.session.notice_mark();
        app.typed.push(Typed::Text { id: first.clone(), text: "Lantern".into() });
        app.typed.push(Typed::Closed { id: first.clone(), failed: None });
        draw(&mut app);
        assert_eq!(form(&ctx).values.get("note").map(String::as_str), Some("Lantern"));
        assert!(app.session.notices_since(mark).is_empty());
        // Note open again: what the first opening sends now is said once, and not kept.
        tap(&mut app, "note");
        let mark = app.session.notice_mark();
        app.typed.push(Typed::Text { id: first.clone(), text: "Lanterns".into() });
        app.typed.push(Typed::Text { id: first, text: "Lanterns!".into() });
        draw(&mut app);
        assert_eq!(form(&ctx).values.get("note").map(String::as_str), Some("Lantern"));
        let said: Vec<String> = app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].starts_with("What was typed for note wasn't kept: another field was opened"), "{said:?}");
        // Note replaced by memo, memo closed, then size opened: note's late text still fills note.
        let replaced = form(&ctx).entering.map(|e| e.id).unwrap();
        tap(&mut app, "memo");
        let closed = form(&ctx).entering.map(|e| e.id).unwrap();
        app.typed.push(Typed::Closed { id: closed, failed: None });
        draw(&mut app);
        tap(&mut app, "size");
        let mark = app.session.notice_mark();
        app.typed.push(Typed::Text { id: replaced, text: "Lamp".into() });
        draw(&mut app);
        assert_eq!(form(&ctx).values.get("note").map(String::as_str), Some("Lamp"));
        assert!(app.session.notices_since(mark).is_empty());
        // Note opened, then opened again before its text arrived: that is what is said.
        tap(&mut app, "note");
        let again = form(&ctx).entering.map(|e| e.id).unwrap();
        tap(&mut app, "note");
        let mark = app.session.notice_mark();
        app.typed.push(Typed::Text { id: again, text: "Lampshade".into() });
        draw(&mut app);
        let said: Vec<String> = app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].starts_with("What was typed for note wasn't kept: the field was opened again"), "{said:?}");
        // Note opened three times in a row: the first opening, older than the one replaced, is
        // said as the field opened again, not as another field (#4569).
        let kept = form(&ctx).values.get("note").cloned();
        tap(&mut app, "note");
        let thrice = form(&ctx).entering.map(|e| e.id).unwrap();
        tap(&mut app, "note");
        tap(&mut app, "note");
        let mark = app.session.notice_mark();
        app.typed.push(Typed::Text { id: thrice.clone(), text: "Lampost".into() });
        app.typed.push(Typed::Text { id: thrice, text: "Lamppost".into() });
        draw(&mut app);
        assert_eq!(form(&ctx).values.get("note").cloned(), kept);
        let said: Vec<String> = app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(
            said,
            ["What was typed for note wasn't kept: the field was opened again while it was typed."],
            "said once, for its field"
        );
        // Note opened twice, the second closed, then the first: with no field open, the first's
        // late text is still said, for its field, as opened again (not as another field).
        tap(&mut app, "note");
        let one = form(&ctx).entering.map(|e| e.id).unwrap();
        tap(&mut app, "note");
        let two = form(&ctx).entering.map(|e| e.id).unwrap();
        app.typed.push(Typed::Closed { id: two, failed: None });
        app.typed.push(Typed::Closed { id: one.clone(), failed: None });
        draw(&mut app);
        assert!(form(&ctx).entering.is_none());
        let mark = app.session.notice_mark();
        app.typed.push(Typed::Text { id: one, text: "Lamp post".into() });
        draw(&mut app);
        assert_eq!(form(&ctx).values.get("note").cloned(), kept);
        let said: Vec<String> = app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(said, ["What was typed for note wasn't kept: the field was opened again while it was typed."]);
        // Interleaved late text for two retained older openings with no field open reports each
        // at most once, without falling through to the generic notice.
        tap(&mut app, "note");
        let a = form(&ctx).entering.map(|e| e.id).unwrap();
        tap(&mut app, "memo");
        let b = form(&ctx).entering.map(|e| e.id).unwrap();
        tap(&mut app, "size");
        let c = form(&ctx).entering.map(|e| e.id).unwrap();
        app.typed.push(Typed::Closed { id: c, failed: None });
        app.typed.push(Typed::Closed { id: b.clone(), failed: None });
        draw(&mut app);
        assert!(form(&ctx).entering.is_none());
        let mark = app.session.notice_mark();
        app.typed.push(Typed::Text { id: a.clone(), text: "A1".into() });
        app.typed.push(Typed::Text { id: b.clone(), text: "B1".into() });
        app.typed.push(Typed::Text { id: a, text: "A2".into() });
        draw(&mut app);
        let said: Vec<String> = app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(
            said,
            [
                "What was typed for note wasn't kept: another field was opened while it was typed.",
                "What was typed for memo wasn't kept: another field was opened while it was typed.",
            ],
            "each retained opening reported once"
        );
        // An opening pushed out beyond MAX_OLDER still gets the neutral notice with no field open.
        let mut pushed = Vec::new();
        for _ in 0..=MAX_OLDER + 2 {
            tap(&mut app, "note");
            pushed.push(form(&ctx).entering.map(|e| e.id).unwrap());
        }
        let last = pushed.last().unwrap().clone();
        app.typed.push(Typed::Closed { id: last, failed: None });
        draw(&mut app);
        assert!(form(&ctx).entering.is_none());
        let mark = app.session.notice_mark();
        app.typed.push(Typed::Text { id: pushed[0].clone(), text: "Evicted".into() });
        app.typed.push(Typed::Text { id: pushed[0].clone(), text: "Evicted again".into() });
        draw(&mut app);
        let said: Vec<String> = app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(said, ["What was typed wasn't kept: the field was opened again, or another field was, while it was typed."]);
        // Saving with MAX_OLDER older openings plus replaced and entering keeps all 10 retired.
        let mut batch = Vec::new();
        for _ in 0..MAX_OLDER + 2 {
            tap(&mut app, "memo");
            batch.push(form(&ctx).entering.map(|e| e.id).unwrap());
        }
        let mut state = form(&ctx);
        assert_eq!(state.older.len(), MAX_OLDER);
        assert!(state.replaced.is_some() && state.entering.is_some());
        state.saved();
        assert_eq!(state.retired.len(), MAX_OLDER + 2);
        set_form(&ctx, state);
        let mark = app.session.notice_mark();
        app.typed.push(Typed::Text { id: batch[0].clone(), text: "Missed save".into() });
        draw(&mut app);
        let said: Vec<String> = app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert_eq!(said, ["What was typed for memo wasn't kept: the feature was saved while it was typed."]);
    }

    #[test]
    fn a_photo_taken_goes_with_the_next_feature_or_to_the_feature_being_edited() {
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        let cities = target(&mut app, GeometryType::Point);
        assert!(photos::field(app.session.map().layer(cities.id).unwrap()).is_none());
        // A photo arrives while the sheet is up: kept for the next feature.
        app.photos.push("/data/photos/a.jpg".into());
        set_form(&ctx, Form { shown: Some(cities.instance), ..Form::default() });
        frame(&mut app, &ctx, Sheet::Capture);
        assert!(app.photos.is_empty());
        let state = form(&ctx);
        assert_eq!(state.photos.len(), 1);
        // Added with it: the layer gets a photos field, and the point names the photo.
        let mark = app.session.notice_mark();
        assert!(add_point(&mut app, cities.id, &state));
        let layer = app.session.map().layer(cities.id).unwrap();
        let field = photos::field(layer).unwrap();
        let row = layer.dataset.features.len() - 1;
        let column = layer.dataset.field_index(&field).unwrap();
        assert_eq!(layer.dataset.value(row, column).to_string(), "/data/photos/a.jpg");
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("photos field")));
        // In Edit mode, a photo arriving goes to the feature picked, after the one it has.
        let feature = layer.dataset.features[row].id;
        set_form(
            &ctx,
            Form { shown: Some(cities.instance), edit_mode: true, editing: Some(edit::Editing::feature(feature)), ..Form::default() },
        );
        app.photos.push("/data/photos/b.jpg".into());
        frame(&mut app, &ctx, Sheet::Capture);
        let layer = app.session.map().layer(cities.id).unwrap();
        assert_eq!(layer.dataset.value(row, column).to_string(), "/data/photos/a.jpg;/data/photos/b.jpg");
        assert!(form(&ctx).photos.is_empty());
        // One edit: Undo takes the second photo off again.
        run(&mut app, "edit.undo", Value::Null);
        let layer = app.session.map().layer(cities.id).unwrap();
        assert_eq!(layer.dataset.value(row, column).to_string(), "/data/photos/a.jpg");
    }

    #[test]
    fn a_subtype_the_template_chooses_fills_a_required_field_with_its_default() {
        let mut app = RustGisApp::with_sample();
        let cities = target(&mut app, GeometryType::Point);
        run(&mut app, "edit.addField", json!({"layer": cities.id, "name": "kind", "type": "long"}));
        run(&mut app, "edit.addField", json!({"layer": cities.id, "name": "status", "type": "text"}));
        let subtypes =
            json!({"layer": cities.id, "field": "kind", "subtypes": [{"code": 1, "name": "Well", "defaults": {"status": "active"}}]});
        run(&mut app, "data.subtypes", subtypes);
        run(
            &mut app,
            "data.attributeRule",
            json!({"layer": cities.id, "name": "status", "kind": "constraint", "expression": "status IS NOT NULL"}),
        );
        run(&mut app, "edit.template", json!({"layer": cities.id, "name": "Well", "defaults": {"kind": 1}}));
        let layer = app.session.map().layer(cities.id).unwrap();
        // The template gives the subtype, whose default fills the required field.
        let state = Form { template: Some("Well".into()), ..Form::default() };
        assert!(defaulted(layer, &state, "status"));
        assert!(!defaulted(layer, &Form::default(), "status"));
        assert!(add_point(&mut app, cities.id, &state));
    }

    #[test]
    fn an_average_being_taken_stops_with_the_position() {
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        app.locate = true;
        track::set_field(&ctx, track::Field { averaging: Some(std::sync::Arc::default()), ..Default::default() });
        frame(&mut app, &ctx, Sheet::Capture);
        assert!(track::field(&ctx).averaging.is_some());
        // Hidden (or ended by the system): the average goes with it.
        app.locate = false;
        frame(&mut app, &ctx, Sheet::Capture);
        assert!(track::field(&ctx).averaging.is_none());
    }

    #[test]
    fn a_photos_field_made_for_a_feature_refused_is_taken_away_again() {
        let mut app = RustGisApp::with_sample();
        let cities = target(&mut app, GeometryType::Point);
        let fields = app.session.map().layer(cities.id).unwrap().dataset.fields.len();
        // A line into a point layer: refused, after the photos field was made for it.
        let line = geometry(GeometryType::Polyline, &[(1.0, 1.0), (2.0, 2.0)]).unwrap();
        let form = Form { photos: vec!["/data/photos/c.jpg".into()], ..Form::default() };
        let mark = app.session.notice_mark();
        assert!(!add_feature(&mut app, cities.id, &form, line));
        assert_eq!(app.session.map().layer(cities.id).unwrap().dataset.fields.len(), fields);
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.contains("taken away again")));
        // Added, the field stays and the photo is counted once.
        let mark = app.session.notice_mark();
        assert!(add_point(&mut app, cities.id, &form));
        assert_eq!(app.session.map().layer(cities.id).unwrap().dataset.fields.len(), fields + 1);
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.ends_with("Its 1 photo(s) are named in its photos field.")));
    }

    #[test]
    fn capture_cleanup_keeps_a_photo_field_changed_while_reading() {
        let mut app = RustGisApp::with_sample();
        let id = target(&mut app, GeometryType::Point).id;
        app.run_by_user("edit.enable", json!({"on":true})).unwrap();
        let (field, made) = photos::ensure_field(&mut app, id).unwrap();
        assert!(made);
        let write = CaptureWrite {
            done: rustgis_ui_egui::Slot::default(),
            layer: id,
            instance: app.session.map().layer(id).unwrap().instance_id(),
            opened: app.session.opened,
            map: app.session.map().instance_id(),
            kind: GeometryType::Point,
            state: app.session.state(),
            photos: Some((field.clone(), true, 1)),
        };
        app.run_by_user("edit.setValue", json!({"layer":id,"row":0,"field":field,"value":"newer.jpg"})).unwrap();
        assert!(!capture_completed(&mut app, &write, rustgis_ui_egui::Landed::NotRun("cancelled".into())));
        let ds = &app.session.map().layer(id).unwrap().dataset;
        let column = ds.field_index(&field).expect("newer photo data must not be removed by a failed older capture");
        assert_eq!(ds.value(0, column).to_string(), "newer.jpg");
    }

    #[test]
    fn a_photos_field_the_layer_has_stays_typeable_and_one_not_of_text_is_said() {
        let mut app = RustGisApp::with_sample();
        let cities = target(&mut app, GeometryType::Point);
        run(&mut app, "edit.addField", json!({"layer": cities.id, "name": "Photo", "type": "text"}));
        // What is typed in it stays, the photo after it.
        let mut state = Form { photos: vec!["/data/photos/b.jpg".into()], ..Form::default() };
        state.values.insert("Photo".into(), "site.jpg".into());
        let mark = app.session.notice_mark();
        assert!(add_point(&mut app, cities.id, &state));
        // The field the photo went in, the layer's own, is named.
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.ends_with("Its 1 photo(s) are named in its Photo field.")));
        let layer = app.session.map().layer(cities.id).unwrap();
        let column = layer.dataset.field_index("Photo").unwrap();
        assert_eq!(layer.dataset.value(layer.dataset.features.len() - 1, column).to_string(), "site.jpg;/data/photos/b.jpg");
        // A field of that name that isn't text: nothing is added, and the field is named.
        let rivers = target(&mut app, GeometryType::Polyline);
        run(&mut app, "edit.addField", json!({"layer": rivers.id, "name": "photos", "type": "long"}));
        let mark = app.session.notice_mark();
        let line = geometry(GeometryType::Polyline, &[(1.0, 1.0), (2.0, 2.0)]).unwrap();
        assert!(!add_feature(&mut app, rivers.id, &Form { photos: vec!["/data/photos/c.jpg".into()], ..Form::default() }, line));
        let said: Vec<_> = app.session.notices_since(mark).iter().filter(|n| n.error).map(|n| n.text.clone()).collect();
        assert!(said.iter().any(|t| t.contains("photos") && t.contains("isn't a text field")), "{said:?}");
    }

    #[test]
    fn a_picked_vertex_an_undo_moved_or_took_away_is_let_go() {
        use rustgis_ui_egui::rustgis_engine::data::{Coord, Geometry};
        let line = |points: &[(f64, f64)]| Geometry::Line(vec![points.iter().map(|(x, y)| Coord::new(*x, *y)).collect()]);
        let abc = line(&[(0.0, 0.0), (1.0, 0.0), (2.0, 0.0)]);
        // B picked, then N added after it and picked: index 2 is N.
        let with_n = line(&[(0.0, 0.0), (1.0, 0.0), (1.5, 1.0), (2.0, 0.0)]);
        let picked = edit::Editing::feature(7).picking(Some(VertexId::new(0, 0, 2)), Some(&with_n));
        assert_eq!(picked.checked(Some(&with_n)), picked);
        // Undone: index 2 is now C, elsewhere than N was: let go.
        assert_eq!(picked.checked(Some(&abc)).vertex, None);
        // N was the last vertex: the index is gone, and so is the pick.
        let n_last = line(&[(0.0, 0.0), (1.0, 0.0), (2.0, 0.0), (3.0, 0.0)]);
        let last = edit::Editing::feature(7).picking(Some(VertexId::new(0, 0, 3)), Some(&n_last));
        assert_eq!(last.checked(Some(&abc)).vertex, None);
        // A vertex the shape doesn't have isn't picked at all.
        assert_eq!(edit::Editing::feature(7).picking(Some(VertexId::new(0, 0, 9)), Some(&abc)).vertex, None);
    }

    /// A feature with a place that can't be given in longitude/latitude (#2032 C2f-4b) has no
    /// shape to edit here, and why is said, naming it; a placed one has.
    #[test]
    fn a_feature_with_no_place_in_longitude_latitude_says_why_it_cant_be_edited() {
        use rustgis_ui_egui::rustgis_engine::data::{Coord, Geometry, raster::Crs};
        let mut app = RustGisApp::with_sample();
        let cities = target(&mut app, GeometryType::Point);
        let layer = app.session.map_mut().layer_mut(cities.id).unwrap();
        layer.dataset.hold_in(Crs::from_epsg(8857).unwrap()).unwrap();
        let id = layer.dataset.features[0].id;
        layer.dataset.features.set_geometry(0, Some(Geometry::Point(Coord::new(1e9, 0.0))), &mut rustgis_data::ZmDrops::default());
        assert!(edit::shape_ref(&app, cities.id, 0).is_none());
        let why = edit::unplaced(&app, cities.id, 0).unwrap();
        assert!(why.contains(&format!("feature {id} has a place")) && why.contains("can't be edited there"), "{why}");
        assert!(edit::shape_ref(&app, cities.id, 1).is_some());
        assert_eq!(edit::unplaced(&app, cities.id, 1), None);
    }

    #[test]
    fn move_point_here_moves_a_point_and_refuses_a_multipoint() {
        let mut app = RustGisApp::with_sample();
        let cities = target(&mut app, GeometryType::Point);
        assert!(edit::move_point(&mut app, cities.id, 0, (12.0, 34.0)));
        let moved = app.session.map().layer(cities.id).unwrap().dataset.features[0].geometry.clone();
        assert!(matches!(moved, Some(rustgis_ui_egui::rustgis_engine::data::Geometry::Point(c)) if c.x == 12.0 && c.y == 34.0));
        // A multipoint in a point layer: nothing moves, and that is said.
        let multi = json!({"layer": cities.id, "geometry": {"type": "MultiPoint", "coordinates": [[1.0, 1.0], [2.0, 2.0]]}});
        run(&mut app, "edit.addFeature", multi);
        let row = count(&app, cities.id) - 1;
        let before = app.session.map().layer(cities.id).unwrap().dataset.features[row].geometry.clone();
        let mark = app.session.notice_mark();
        assert!(!edit::move_point(&mut app, cities.id, row, (5.0, 5.0)));
        assert_eq!(app.session.map().layer(cities.id).unwrap().dataset.features[row].geometry, before);
        assert!(app.session.notices_since(mark).iter().any(|n| n.error && n.text.contains("multipoint")));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn capture_keeps_its_draft_until_the_surface_edit_lands() {
        use egui_kittest::kittest::Queryable;
        use rustgis_ui_egui::rustgis_engine::data::raster::{ColorHint, Crs, FileRevision, GeoTransform, Raster, cogwrite};
        struct File(std::path::PathBuf);
        impl Drop for File {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let file = File(std::env::temp_dir().join(format!("rustgis-capture-surface-{}.tif", std::process::id())));
        let mut raster = Raster::new(
            "DEM",
            1,
            1,
            vec![vec![7144.75]],
            GeoTransform { origin_x: 10., origin_y: 46., pixel_width: 1., pixel_height: -1. },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        std::fs::write(&file.0, cogwrite::write(&raster, 0).unwrap()).unwrap();
        raster.set_embedded_source_revision(FileRevision::of(&file.0).unwrap());
        for outcome in ["success", "constraint", "cancel"] {
            let mut app = RustGisApp::with_sample();
            app.chrome = Some(chrome);
            app.session.run("layer.template", &json!({"template":"lines","name":"Captured"})).unwrap();
            let target = app.session.active_layer.unwrap();
            let instance = app.session.map().layer(target).unwrap().instance_id();
            app.session.run("layer.template", &json!({"template":"lines","name":"Other"})).unwrap();
            let other = app.session.active_layer.unwrap();
            if outcome == "constraint" {
                app.session
                    .run("data.attributeRule", &json!({"layer":target,"name":"refuse","kind":"constraint","expression":"1 = 0"}))
                    .unwrap();
            }
            let mut layer =
                rustgis_ui_egui::rustgis_engine::map::raster::RasterLayer::from_path(raster.clone(), file.0.display().to_string());
            layer.in_place = true;
            app.session.map_mut().add_raster("DEM", layer);
            app.session.active_layer = Some(target);
            app.session.run("edit.elevation", &json!({"mode":"surface","surface":"DEM"})).unwrap();
            app.reads_off_frame = true;
            let mut h = egui_kittest::Harness::builder().allow_missing_glyphs().with_size(egui::vec2(411., 914.)).build_ui_state(
                |ui, state: &mut (RustGisApp, bool)| {
                    if state.1 {
                        state.0.logic(ui.ctx());
                        state.0.ui(ui);
                    } else {
                        chrome(&mut state.0, ui);
                    }
                },
                (app, false),
            );
            let ctx = h.ctx.clone();
            set_sheet(&ctx, Sheet::Capture);
            set_form(
                &ctx,
                Form {
                    layer: None,
                    shown: Some(instance),
                    vertices: vec![(10.1, 45.8), (10.2, 45.8)],
                    values: std::collections::BTreeMap::from([("name".into(), "retained draft".into())]),
                    ..Form::default()
                },
            );
            h.run_steps(2);
            h.get_by_label("Finish Line").click();
            h.run_steps(1);
            assert_eq!(form(&ctx).vertices.len(), 2, "a queued receipt must not clear the draft");
            assert_eq!(form(&ctx).values.get("name").map(String::as_str), Some("retained draft"));
            h.run_steps(2); // Settle the pending label/status layout before locating Cancel.
            if outcome == "cancel" {
                h.get_by_label("Cancel").click();
                h.run_steps(1);
            }
            if outcome != "success" {
                h.state_mut().0.session.active_layer = Some(other);
            }
            h.state_mut().1 = true;
            let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while h.state().0.background_busy() {
                assert!(std::time::Instant::now() < end);
                h.run_steps(1);
                std::thread::yield_now();
            }
            h.run_steps(1);
            if outcome == "success" {
                assert!(form(&ctx).vertices.is_empty());
                assert!(form(&ctx).values.get("name").is_none_or(String::is_empty));
                assert_eq!(h.state().0.session.map().layer(target).unwrap().dataset.features.len(), 1);
            } else {
                assert_eq!(form(&ctx).vertices.len(), 2);
                assert_eq!(form(&ctx).values.get("name").map(String::as_str), Some("retained draft"));
                assert!(h.state().0.session.map().layer(target).unwrap().dataset.features.is_empty());
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_surface_track_is_retained_until_real_save_completion() {
        use egui_kittest::kittest::Queryable;
        use rustgis_ui_egui::rustgis_engine::{
            data::raster::{ColorHint, Crs, FileRevision, GeoTransform, Raster, cogwrite},
            platform::Fix,
        };
        struct File(std::path::PathBuf);
        impl Drop for File {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let file = File(std::env::temp_dir().join(format!("rustgis-track-surface-{}.tif", std::process::id())));
        let mut raster = Raster::new(
            "DEM",
            1,
            1,
            vec![vec![7144.75]],
            GeoTransform { origin_x: 10., origin_y: 46., pixel_width: 1., pixel_height: -1. },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        std::fs::write(&file.0, cogwrite::write(&raster, 0).unwrap()).unwrap();
        raster.set_embedded_source_revision(FileRevision::of(&file.0).unwrap());
        for outcome in ["success", "constraint", "cancel"] {
            let mut app = RustGisApp::with_sample();
            app.chrome = Some(chrome);
            app.session.run("layer.template", &json!({"template":"lines","name":"Tracks"})).unwrap();
            let target = app.session.active_layer.unwrap();
            if outcome == "constraint" {
                app.session
                    .run("data.attributeRule", &json!({"layer":target,"name":"refuse","kind":"constraint","expression":"1 = 0"}))
                    .unwrap();
            }
            let mut layer =
                rustgis_ui_egui::rustgis_engine::map::raster::RasterLayer::from_path(raster.clone(), file.0.display().to_string());
            layer.in_place = true;
            app.session.map_mut().add_raster("DEM", layer);
            app.session.run("edit.elevation", &json!({"mode":"surface","surface":"DEM"})).unwrap();
            app.reads_off_frame = true;
            let mut h = egui_kittest::Harness::builder().allow_missing_glyphs().with_size(egui::vec2(411., 914.)).build_ui_state(
                |ui, state: &mut (RustGisApp, bool)| {
                    if state.1 {
                        state.0.logic(ui.ctx());
                        state.0.ui(ui);
                    } else {
                        chrome(&mut state.0, ui);
                    }
                },
                (app, false),
            );
            let ctx = h.ctx.clone();
            start_track(&mut h.state_mut().0, &ctx);
            for lon in [10.1, 10.2] {
                h.state_mut().0.report_position(Fix { lon, lat: 45.8, accuracy: Some(3.), time: None, elapsed_realtime_nanos: None });
            }
            h.run_steps(1);
            let mark = h.state().0.session.notice_mark();
            assert!(!stop_track(&mut h.state_mut().0, &ctx), "a queued acknowledgement is not a completed track save");
            assert!(track::saving(&ctx));
            assert!(track::field(&ctx).track.is_none(), "recording pauses until the original input is saved");
            h.state_mut().0.report_position(Fix { lon: 10.3, lat: 45.8, accuracy: Some(3.), time: None, elapsed_realtime_nanos: None });
            h.run_steps(1);
            assert_eq!(track::recording(&ctx).unwrap().points.len(), 2, "the retained input stays frozen");
            assert!(!h.state().0.session.notices_since(mark).iter().any(|n| n.text.starts_with("Added the track")));
            if outcome == "cancel" {
                h.get_by_label("Cancel").click();
                h.run_steps(1);
            }
            h.state_mut().1 = true;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while h.state().0.background_busy() {
                assert!(std::time::Instant::now() < deadline, "track save never completed");
                h.run_steps(1);
                std::thread::yield_now();
            }
            h.run_steps(1);
            let app = &h.state().0;
            let ds = &app.session.map().layer(target).unwrap().dataset;
            if outcome == "success" {
                assert!(track::field(&ctx).track.is_none());
                assert_eq!(ds.features.len(), 1);
                assert_eq!(ds.value(0, ds.field_index("z").unwrap()).as_f64(), Some(7144.75));
            } else {
                assert_eq!(track::field(&ctx).track.as_ref().map(|t| t.points.len()), Some(2));
                assert!(ds.features.is_empty());
            }
        }
    }

    #[test]
    fn a_track_that_cant_be_added_is_kept_being_recorded() {
        use rustgis_ui_egui::rustgis_engine::platform::Fix;
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        start_track(&mut app, &ctx);
        // A position the line can't hold makes the layer refuse the track.
        for lon in [f64::NAN, 10.0, 10.01] {
            app.report_position(Fix { lon, lat: 5.0, accuracy: Some(3.0), time: None, elapsed_realtime_nanos: None });
        }
        frame(&mut app, &ctx, Sheet::None);
        let mark = app.session.notice_mark();
        assert!(!stop_track(&mut app, &ctx));
        assert_eq!(track::field(&ctx).track.map(|t| t.points.len()), Some(3));
        // Why it was refused is said, then that it is kept.
        let said: Vec<String> = app.session.notices_since(mark).iter().filter(|n| n.error).map(|n| n.text.clone()).collect();
        assert!(said.len() >= 2 && said.last().is_some_and(|t| t.contains("kept")), "{said:?}");
        // The More sheet has room for its row while positioning is off.
        app.locate = false;
        frame(&mut app, &ctx, Sheet::More);
        // With positioning off, the next position starts a run of its own.
        assert!(track::field(&ctx).track.is_some_and(|t| t.broken));
    }

    #[test]
    fn positions_dropped_past_the_cap_are_said_while_a_track_is_recorded() {
        use rustgis_ui_egui::rustgis_engine::platform::Fix;
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        start_track(&mut app, &ctx);
        for i in 0..rustgis_ui_egui::FIXES_KEPT + 5 {
            app.report_position(Fix {
                lon: 10.0,
                lat: 5.0,
                accuracy: Some(3.0),
                time: i64::try_from(i).ok(),
                elapsed_realtime_nanos: None,
            });
        }
        let mark = app.session.notice_mark();
        frame(&mut app, &ctx, Sheet::None);
        assert!(app.session.notices_since(mark).iter().any(|n| n.text.starts_with("5 of the oldest positions")));
        assert_eq!(app.fixes_dropped, 0);
    }

    #[test]
    fn the_desktop_interface_adds_the_track_being_recorded_first() {
        use rustgis_ui_egui::rustgis_engine::platform::Fix;
        let ctx = egui::Context::default();
        let mut app = RustGisApp::with_sample();
        start_track(&mut app, &ctx);
        for i in 0..3 {
            app.report_position(Fix {
                lon: 10.0 + f64::from(i) * 0.01,
                lat: 5.0,
                accuracy: Some(3.0),
                time: Some(i64::from(i) * 1000),
                elapsed_realtime_nanos: None,
            });
        }
        frame(&mut app, &ctx, Sheet::None);
        // As the More sheet's row does: the track is added, then the interface goes.
        let mut state = track::field(&ctx);
        assert_eq!(state.track.as_ref().map(|t| t.points.len()), Some(3));
        stop_track(&mut app, &ctx);
        state = track::field(&ctx);
        assert!(state.track.is_none());
        assert!(app.session.map().layers.iter().any(|l| l.name == track::TRACKS && l.dataset.features.len() == 1));
    }

    #[test]
    fn what_is_typed_for_one_layer_is_dropped_for_another() {
        let mut state = Form::default().for_layer(1);
        state.values.insert("name".into(), "Camp".into());
        // The same layer keeps it; another drops it.
        state.vertices.push((1.0, 2.0));
        state.template = Some("Camp".into());
        let state = state.for_layer(1);
        assert_eq!(state.template.as_deref(), Some("Camp"));
        assert_eq!((state.values.len(), state.vertices.len()), (1, 1));
        let other = state.for_layer(2);
        assert!(other.values.is_empty() && other.vertices.is_empty() && other.template.is_none());
    }

    #[test]
    fn what_is_typed_becomes_the_fields_kind_of_value() {
        use rustgis_ui_egui::rustgis_engine::data::FieldType;
        assert_eq!(typed("  ", FieldType::Text), Ok(Value::Null));
        assert_eq!(typed(" 42 ", FieldType::Integer), Ok(json!(42)));
        assert_eq!(typed("4.5", FieldType::Double), Ok(json!(4.5)));
        assert_eq!(typed("true", FieldType::Boolean), Ok(json!(true)));
        assert_eq!(typed("false", FieldType::Boolean), Ok(json!(false)));
        assert_eq!(typed("soon", FieldType::Date), Ok(json!("soon")));
        // Not what the field holds: an error, not a value the command would store as nothing.
        assert_eq!(typed("many", FieldType::Integer), Err(()));
        assert_eq!(typed("4.5", FieldType::Integer), Err(()));
        assert_eq!(typed("inf", FieldType::Double), Err(()));
        assert_eq!(typed("yes", FieldType::Boolean), Err(()));
    }

    #[test]
    fn a_refused_command_is_said() {
        let mut app = RustGisApp::with_sample();
        let before = app.session.notice_mark();
        run(&mut app, "layer.zoomTo", json!({"layer": "no such layer"}));
        // Once: the front end reports a refusal itself.
        assert_eq!(app.session.notices_since(before).iter().filter(|n| n.error).count(), 1);
    }
}
