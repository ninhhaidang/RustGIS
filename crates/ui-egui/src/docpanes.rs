//! The Presentation pane (pages with a preview, page tools and playback) and the Notebook pane
//! (text and command cells, run in place).

use std::collections::HashMap;

use egui::{Color32, Ui, vec2};
use serde_json::{Value, json};

use crate::RustGisApp;
use crate::theme::{Tokens, semibold};
use rustgis_engine::cmd::notebook::{Cell, CellKind};

/// A notebook cell's image output in the pane.
pub enum NotebookImage {
    Shown(egui::TextureHandle),
    /// Not a PNG, or larger than the pane draws.
    Unreadable,
    /// Waiting for room in the image budget: its size as RGBA bytes.
    Waiting(usize),
}

/// State of these panes.
#[derive(Default)]
pub struct DocState {
    pub page: usize,
    /// The drawn page (or why it couldn't be drawn), by presentation, page and revision.
    pub preview: Option<(String, Result<egui::TextureHandle, String>)>,
    pub video_source: String,
    /// Playing: when the current page started (seconds), shown in the pane.
    pub playing: Option<f64>,
    /// Cell text being edited, by (notebook, cell), with the cell text it started from: saved
    /// when the field loses focus, and dropped if the cell changed underneath (undo, a command).
    pub edits: HashMap<(usize, usize), (String, String)>,
    /// The text cell shown as its source, being written; the others show their Markdown.
    pub writing: Option<(usize, usize)>,
    /// The cell to put the cursor in once it is drawn.
    pub focus_cell: Option<(usize, usize)>,
    /// Command cells' outputs as shown, by (notebook, cell), at `outputs_revision`.
    pub outputs: HashMap<(usize, usize), String>,
    pub outputs_revision: u64,
    /// Image outputs of notebook cells, by a hash of their base64 PNG.
    pub images: HashMap<u64, NotebookImage>,
    /// The hash of each (notebook, cell, image) at `image_revision`, so a payload is hashed once
    /// per change to the project rather than every frame.
    pub image_keys: HashMap<(usize, usize, usize), u64>,
    pub image_revision: u64,
    /// The revision whose unused textures were last dropped.
    pub image_pruned: u64,
    /// Keys the image hashes per run, so a notebook can't make two images collide on purpose.
    pub image_hasher: std::collections::hash_map::RandomState,
    pub message: Option<(String, bool)>,
    /// The page whose fields are being edited, and their text and duration.
    pub editing: Option<(usize, usize)>,
    pub title: String,
    pub body: String,
    pub notes: String,
    pub seconds: f64,
}

fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(egui::RichText::new(tl!(text)).font(semibold(12.5)));
    ui.add_space(2.0);
}

fn run(app: &mut RustGisApp, id: &str, p: Value) -> Option<Value> {
    match app.run(id, p) {
        Ok(v) => {
            app.docs.message = None;
            Some(v)
        }
        Err(e) => {
            app.docs.message = Some((e, true));
            None
        }
    }
}

fn message(app: &RustGisApp, ui: &mut Ui, t: &Tokens) {
    if let Some((m, err)) = &app.docs.message {
        let c = if *err { Color32::from_rgb(0xC0, 0x30, 0x30) } else { t.text_dim };
        if *err {
            crate::diagnosticlog::error_line(ui, m, |text| text.small().color(c));
        } else {
            ui.label(egui::RichText::new(m.as_str()).small().color(c));
        }
    }
}

pub fn presentation(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    message(app, ui, t);
    if app.session.project.presentations.is_empty() {
        ui.label(egui::RichText::new(tl!("No presentations yet. Publish › New Presentation starts one.")).weak());
        if ui.button(tl!("New Presentation")).clicked() {
            run(app, "presentation.new", Value::Null);
        }
        return;
    }
    let Ok(i) = rustgis_engine::cmd::presentation::index(&app.session, &Value::Null) else { return };
    let names: Vec<String> = app.session.project.presentations.iter().map(|r| r.name.clone()).collect();
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt("pres_pick")
            .selected_text(names.get(i).map_or("", |s| s.as_str()))
            .width(ui.available_width() - 70.0)
            .show_ui(ui, |ui| {
                for (j, n) in names.iter().enumerate() {
                    if ui.selectable_label(j == i, n.as_str()).clicked() {
                        let _ = app.run("presentation.activate", json!({"presentation": j}));
                        app.docs.page = 0;
                    }
                }
            })
            .response
            .on_hover_text(tl!("Presentation"));
        if ui.small_button(tl!("Delete")).clicked() {
            run(app, "presentation.remove", json!({"presentation": i}));
            app.docs.page = 0;
        }
    });
    // Borrowed, not cloned: pages can hold pictures of many megabytes.
    let Some(n) = app.session.project.presentations.get(i).map(|p| p.pages.len()) else { return };
    app.docs.page = app.docs.page.min(n.saturating_sub(1));
    // Playback: each page shows for its duration.
    if let Some(start) = app.docs.playing {
        let now = ui.input(|i| i.time);
        let secs = app.session.project.presentations.get(i).and_then(|p| p.pages.get(app.docs.page)).map_or(5.0, |p| p.seconds);
        if now - start >= secs {
            if app.docs.page + 1 < n {
                app.docs.page += 1;
                app.docs.playing = Some(now);
            } else {
                app.docs.playing = None;
            }
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
    }
    if n > 0 {
        preview(app, ui, i, t);
        ui.horizontal(|ui| {
            if ui.add_enabled(app.docs.page > 0, egui::Button::new("◀")).clicked() {
                app.docs.page -= 1;
            }
            ui.label(crate::i18n::fmt("Page {n} of {total}", &[("n", &(app.docs.page + 1).to_string()), ("total", &n.to_string())]));
            if ui.add_enabled(app.docs.page + 1 < n, egui::Button::new("▶")).clicked() {
                app.docs.page += 1;
            }
            let playing = app.docs.playing.is_some();
            if ui.button(if playing { tl!("Stop") } else { tl!("Play") }).clicked() {
                app.docs.playing = if playing { None } else { Some(ui.input(|i| i.time)) };
            }
        });
    }
    // The current page's text only, without its picture.
    let current = app.session.project.presentations.get(i).and_then(|p| p.pages.get(app.docs.page)).map(|p| {
        let body = match &p.kind {
            rustgis_engine::map::presentation::PageKind::Blank { text, .. } => Some(text.clone()),
            _ => None,
        };
        (p.title.clone(), p.notes.clone(), p.seconds, body)
    });
    if let Some((title, notes, seconds, body_now)) = current {
        let page = PageText { title, notes, seconds };
        let k = app.docs.page;
        heading(ui, "Page");
        // The text being typed lives in the pane's state (rebuilt each frame it would lose
        // keystrokes): it follows the page while a field isn't focused and is saved when it loses
        // focus.
        if app.docs.editing != Some((i, k)) {
            app.docs.editing = Some((i, k));
            (app.docs.title, app.docs.notes, app.docs.seconds) = (page.title.clone(), page.notes.clone(), page.seconds);
            app.docs.body = body_now.clone().unwrap_or_default();
        }
        // One text field: saved under `key` when it loses focus, refreshed from `now` otherwise.
        let field = |app: &mut RustGisApp, resp: egui::Response, key: &str, value: String, now: &str| -> Option<String> {
            if resp.lost_focus() {
                if value != now {
                    run(app, "presentation.updatePage", json!({"presentation": i, "page": k, key: value}));
                }
                None
            } else if !resp.has_focus() {
                Some(now.to_string())
            } else {
                None
            }
        };
        ui.horizontal(|ui| {
            let input_label = ui.label(tl!("Title"));
            let resp =
                ui.add(egui::TextEdit::singleline(&mut app.docs.title).desired_width(ui.available_width())).labelled_by(input_label.id);
            let v = app.docs.title.clone();
            if let Some(fresh) = field(app, resp, "title", v, &page.title) {
                app.docs.title = fresh;
            }
        });
        if let Some(text) = &body_now {
            let resp = ui.add(
                egui::TextEdit::multiline(&mut app.docs.body)
                    .hint_text(tl!("Page text"))
                    .desired_rows(3)
                    .desired_width(ui.available_width()),
            );
            let v = app.docs.body.clone();
            if let Some(fresh) = field(app, resp, "text", v, text) {
                app.docs.body = fresh;
            }
        }
        let resp = ui.add(
            egui::TextEdit::multiline(&mut app.docs.notes)
                .hint_text(tl!("Speaker notes"))
                .desired_rows(2)
                .desired_width(ui.available_width()),
        );
        let v = app.docs.notes.clone();
        if let Some(fresh) = field(app, resp, "notes", v, &page.notes) {
            app.docs.notes = fresh;
        }
        ui.horizontal_wrapped(|ui| {
            let input_label = ui.label(tl!("Seconds"));
            let resp = ui
                .add(egui::DragValue::new(&mut app.docs.seconds).update_while_editing(false).range(0.5..=3600.0).speed(0.5))
                .labelled_by(input_label.id);
            if (resp.drag_stopped() || resp.lost_focus()) && !crate::widgets::escaped(&resp) && app.docs.seconds != page.seconds {
                let secs = app.docs.seconds;
                run(app, "presentation.updatePage", json!({"presentation": i, "page": k, "seconds": secs}));
            } else if !resp.dragged() && !resp.has_focus() {
                app.docs.seconds = page.seconds;
            }
            if ui.add_enabled(k > 0, egui::Button::new(tl!("Move Up")).small()).clicked()
                && run(app, "presentation.updatePage", json!({"presentation": i, "page": k, "moveTo": k - 1})).is_some()
            {
                app.docs.page = k - 1;
            }
            if ui.add_enabled(k + 1 < n, egui::Button::new(tl!("Move Down")).small()).clicked()
                && run(app, "presentation.updatePage", json!({"presentation": i, "page": k, "moveTo": k + 1})).is_some()
            {
                app.docs.page = k + 1;
            }
            if ui.small_button(tl!("Delete")).clicked() {
                run(app, "presentation.removePage", json!({"presentation": i, "page": k}));
            }
        });
    }
    heading(ui, "Add a page");
    let at = (app.docs.page + 1).min(n);
    ui.horizontal_wrapped(|ui| {
        if ui.button(tl!("Map")).on_hover_text(tl!("The map view as it is now")).clicked()
            && run(app, "presentation.mapPage", json!({"presentation": i, "at": at})).is_some()
        {
            app.docs.page = at;
        }
        if ui.button(tl!("Blank")).clicked()
            && run(app, "presentation.blankPage", json!({"presentation": i, "at": at, "title": "Title"})).is_some()
        {
            app.docs.page = at;
        }
        if ui.button(tl!("Image…")).clicked() {
            let _ = app.run("ui.presentationPicture", Value::Null);
        }
    });
    ui.horizontal(|ui| {
        // The field leaves the button its width, whatever the language.
        let font = egui::TextStyle::Button.resolve(ui.style());
        let button = crate::widgets::text_w(ui, tl!("Video"), font) + 2.0 * ui.spacing().button_padding.x + ui.spacing().item_spacing.x;
        ui.add(
            egui::TextEdit::singleline(&mut app.docs.video_source)
                .hint_text(tl!("Video file or URL"))
                .desired_width((ui.available_width() - button).max(0.0)),
        );
        if ui.button(tl!("Video")).clicked() {
            let source = app.docs.video_source.trim().to_string();
            if run(app, "presentation.videoPage", json!({"presentation": i, "source": source, "at": at})).is_some() {
                app.docs.video_source.clear();
                app.docs.page = at;
            }
        }
    });
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.button(tl!("Export…")).clicked() {
            let _ = app.run("ui.exportPresentation", Value::Null);
        }
        if ui.button(tl!("Save As…")).clicked() {
            let _ = app.run("ui.saveItem", json!({"kind": "presentation"}));
        }
    });
}

/// The current page's fields shown in the pane.
struct PageText {
    title: String,
    notes: String,
    seconds: f64,
}

fn preview(app: &mut RustGisApp, ui: &mut Ui, i: usize, t: &Tokens) {
    let key = format!("{i}#{}#{}", app.docs.page, app.session.revision);
    if app.docs.preview.as_ref().is_none_or(|p| !crate::layoutview::preview_current(&p.0, &key)) {
        let (s, page) = (&mut app.session, app.docs.page);
        let drawn_at = rustgis_engine::render::rustgis_tiles::cache::generation();
        let (drawn, said) = rustgis_engine::render::shadows_said(|| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rustgis_engine::cmd::presentation::draw_page(s, i, page, 30.0)))
                .unwrap_or_else(|payload| Err(crate::bug("the preview", payload.as_ref())))
        });
        crate::layoutview::say_frame_shadows(app, &said);
        // A bug's failure, said once as it's made (the pane draws it each frame), so Messages
        // keeps its details.
        if let Err(e) = &drawn
            && rustgis_engine::data::incident::named(e).is_some()
        {
            app.session.notify(e.clone(), true);
        }
        let tex = drawn.map(|pm| {
            let img = egui::ColorImage::from_rgba_premultiplied([pm.width() as usize, pm.height() as usize], pm.data());
            ui.ctx().load_texture("presentation_preview", img, egui::TextureOptions::LINEAR)
        });
        app.docs.preview = Some((crate::layoutview::preview_key(&key, &said, drawn_at), tex));
    }
    if app.docs.preview.as_ref().is_some_and(|p| crate::layoutview::preview_waits(&p.0)) {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
    }
    let tex = match &app.docs.preview {
        Some((_, Ok(tex))) => tex,
        Some((_, Err(e))) => {
            ui.push_id("preview_error", |ui| {
                crate::diagnosticlog::error_line(ui, e, |text| text.small().color(Color32::from_rgb(0xC0, 0x30, 0x30)))
            });
            return;
        }
        None => return,
    };
    let size = tex.resolution_vec2();
    let w = ui.available_width().min(320.0);
    let h = w * size.y / size.x.max(1.0);
    let id = tex.id();
    egui::Frame::NONE.stroke(egui::Stroke::new(1.0, t.border)).show(ui, |ui| {
        ui.image((id, vec2(w, h)));
    });
}

/// The longest text cell drawn as Markdown, which is laid out each frame; a longer one shows its
/// source.
const MAX_MARKDOWN: usize = 20_000;

/// Whether a text cell of `source` shows as Markdown.
fn shows_markdown(source: &str) -> bool {
    !source.trim().is_empty() && source.chars().nth(MAX_MARKDOWN).is_none()
}

/// Saves the typing in cell `c` of notebook `n`, if any; whether none is left. What the notebook
/// refuses (it is too long, say) stays, to be put right. A cell changed since it was typed in keeps
/// its change, as when it is drawn.
fn save_cell(app: &mut RustGisApp, (n, c): (usize, usize)) -> bool {
    let Some((text, from)) = app.docs.edits.remove(&(n, c)) else { return true };
    let now = app.session.project.notebooks.get(n).and_then(|nb| nb.cells.get(c)).map(|c| c.source.as_str());
    if text == from || now != Some(from.as_str()) {
        return true;
    }
    let saved = run(app, "notebook.editCell", json!({"notebook": n, "cell": c, "source": text})).is_some();
    if !saved {
        app.docs.edits.insert((n, c), (text, from));
    }
    saved
}

/// Saves the typing in every cell of every notebook, before cells change places or another is
/// opened; whether all of it is saved.
fn save_typing(app: &mut RustGisApp) -> bool {
    let typed: Vec<_> = app.docs.edits.keys().copied().collect();
    let refused = typed.into_iter().find(|cell| !save_cell(app, *cell));
    if refused.is_none() {
        app.docs.writing = None;
        app.docs.focus_cell = None;
    }
    refused.is_none()
}

/// Opens cell `k` of notebook `i` for writing, the typing in others saved; not while some isn't.
fn write_in(app: &mut RustGisApp, i: usize, k: usize) {
    if !save_typing(app) {
        return;
    }
    app.docs.writing = Some((i, k));
    app.docs.focus_cell = Some((i, k));
}

/// Shift+Enter in cell `k` of notebook `i`, its typing saved: runs a command cell and goes on to
/// the next cell, adding one after the last, as Jupyter does.
fn run_and_go_on(app: &mut RustGisApp, i: usize, k: usize, runs: bool) {
    let Some(nb) = app.session.project.notebooks.get(i) else { return };
    // Added before the run, which on the desktop lands later: the cell it runs keeps its place.
    let next = k + 1 < nb.cells.len() || (runs && run(app, "notebook.addCell", json!({"notebook": i, "kind": "code"})).is_some());
    if next {
        write_in(app, i, k + 1);
    }
    if runs {
        run(app, "notebook.run", json!({"notebook": i, "cell": k}));
        app.map.invalidate();
    }
}

pub fn notebook(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    message(app, ui, t);
    if app.session.project.notebooks.is_empty() {
        // No notebook left to show the images of.
        app.docs.images.clear();
        ui.label(
            egui::RichText::new(tl!("No notebooks yet. Analyze › New Notebook starts one, or Add and Open Notebook opens one.")).weak(),
        );
        if ui.button(tl!("New Notebook")).clicked() {
            run(app, "notebook.new", Value::Null);
        }
        return;
    }
    let Ok(i) = rustgis_engine::cmd::notebook::index(&app.session, &Value::Null) else { return };
    let names: Vec<String> = app.session.project.notebooks.iter().map(|r| r.name.clone()).collect();
    // A Python (or other language) notebook from Jupyter: its code cells are shown, not run.
    let language = app.session.project.notebooks.get(i).and_then(|nb| nb.language_label());
    ui.horizontal_wrapped(|ui| {
        egui::ComboBox::from_id_salt("nb_pick")
            .selected_text(names.get(i).map_or("", |s| s.as_str()))
            .width((ui.available_width() - 230.0).max(120.0))
            .show_ui(ui, |ui| {
                for (j, n) in names.iter().enumerate() {
                    if ui.selectable_label(j == i, n.as_str()).clicked() {
                        let _ = app.run("notebook.activate", json!({"notebook": j}));
                    }
                }
            })
            .response
            .on_hover_text(tl!("Notebook"));
        if language.is_none() && ui.small_button(tl!("Run All")).clicked() {
            run(app, "notebook.run", json!({"notebook": i}));
            app.map.invalidate();
        }
        if ui.small_button(tl!("Save As…")).clicked() {
            let _ = app.run("ui.saveItem", json!({"kind": "notebook"}));
        }
        if ui.small_button(tl!("Clear Outputs")).clicked() {
            run(app, "notebook.clearOutputs", json!({"notebook": i}));
        }
    });
    if let Some(lang) = &language {
        let hint =
            crate::i18n::fmt("{language} cells don't run here: open this notebook in Jupyter to run them.", &[("language", lang.as_str())]);
        ui.label(egui::RichText::new(hint).small().color(t.text_dim));
    }
    // One cell's shown fields are copied at a time (the commands below need the app), not the
    // whole notebook, nor the cell's Jupyter fields, which can hold megabytes of outputs.
    let n = app.session.project.notebooks.get(i).map_or(0, |nb| nb.cells.len());
    if app.docs.outputs_revision != app.session.revision {
        app.docs.outputs_revision = app.session.revision;
        app.docs.outputs.clear();
    }
    for k in 0..n {
        let (session, docs) = (&app.session, &mut app.docs);
        let Some(c) = session.project.notebooks.get(i).and_then(|nb| nb.cells.get(k)) else { break };
        let (images, hidden) = cell_images(docs, ui.ctx(), session.revision, (i, k), c);
        let cell =
            Cell { kind: c.kind, source: c.source.clone(), output: c.output.clone(), error: c.error, jupyter: None, ran: c.run_count() };
        let output = cell.output.as_deref().map(|out| {
            let shown = || if language.is_none() { rustgis_engine::cmd::notebook::readable_output(out) } else { out.to_string() };
            docs.outputs.entry((i, k)).or_insert_with(shown).clone()
        });
        let as_markdown = cell.kind == CellKind::Markdown && shows_markdown(&cell.source);
        egui::Frame::NONE.stroke(egui::Stroke::new(1.0, t.border)).corner_radius(4).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            // What follows is drawn once every button that changes the cells was looked at.
            let mut moved = false;
            let name = ui.horizontal_wrapped(|ui| {
                let kind = match (cell.kind, &language) {
                    (CellKind::Code, Some(lang)) => lang.clone(),
                    (CellKind::Code, None) => tl!("Commands").to_string(),
                    (CellKind::Markdown, _) => tl!("Text").to_string(),
                };
                let kind = match cell.ran.filter(|_| cell.kind == CellKind::Code) {
                    Some(count) => crate::i18n::fmt("{kind} [{count}]", &[("kind", &kind), ("count", &count.to_string())]),
                    None => kind,
                };
                let name = ui.label(egui::RichText::new(kind).small().color(t.text_dim)).id;
                if cell.kind == CellKind::Code && language.is_none() && ui.small_button(tl!("Run")).clicked() {
                    // Save an edit in progress first.
                    if save_cell(app, (i, k)) {
                        run(app, "notebook.run", json!({"notebook": i, "cell": k}));
                        app.map.invalidate();
                        // Its result is drawn in the next frame.
                        ui.ctx().request_repaint();
                    }
                }
                if as_markdown && ui.small_button(tl!("Edit")).clicked() {
                    write_in(app, i, k);
                }
                for (label, to) in [(tl!("Move Up"), k.checked_sub(1)), (tl!("Move Down"), Some(k + 1).filter(|to| *to < n))] {
                    if ui.add_enabled(to.is_some(), egui::Button::new(label).small()).clicked()
                        && let Some(to) = to
                        && save_typing(app)
                    {
                        run(app, "notebook.moveCell", json!({"notebook": i, "cell": k, "to": to}));
                        moved = true;
                    }
                }
                if ui.small_button(tl!("Delete")).clicked() {
                    // Other cells' typing is saved before the cells after this one move up.
                    let own = app.docs.edits.remove(&(i, k));
                    if !save_typing(app) {
                        // Nothing is deleted, so its own typing stays too.
                        app.docs.edits.extend(own.map(|own| ((i, k), own)));
                    } else {
                        run(app, "notebook.removeCell", json!({"notebook": i, "cell": k}));
                        moved = true;
                    }
                }
                name
            });
            // The cell drawn is no longer the one at its place: the next frame draws them all.
            if moved {
                ui.ctx().request_repaint();
                return;
            }
            if app.docs.edits.get(&(i, k)).is_some_and(|(_, from)| *from != cell.source) {
                app.docs.edits.remove(&(i, k));
            }
            if as_markdown && app.docs.writing != Some((i, k)) {
                let shown = ui.scope(|ui| crate::assistantpane::reply(ui, &cell.source, t, k, false)).response;
                if ui.rect_contains_pointer(shown.rect)
                    && ui.input(|input| input.pointer.button_double_clicked(egui::PointerButton::Primary))
                {
                    write_in(app, i, k);
                }
                return;
            }
            let mut text = app.docs.edits.get(&(i, k)).map_or_else(|| cell.source.clone(), |(t, _)| t.clone());
            let id = ui.make_persistent_id(("notebook_cell", i, k));
            // Taken before the box sees it, where it would be a line break.
            let done = ui.memory(|m| m.has_focus(id)) && ui.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, egui::Key::Enter));
            let edit = egui::TextEdit::multiline(&mut text).id(id).desired_rows(2).desired_width(ui.available_width());
            let edit = if cell.kind == CellKind::Code { edit.code_editor() } else { edit };
            let resp = ui.add(edit).labelled_by(name.inner).on_hover_text(match (cell.kind, &language) {
                (CellKind::Code, None) => tl!("Shift+Enter runs the cell and goes on to the next"),
                _ => tl!("Shift+Enter finishes the cell and goes on to the next"),
            });
            if app.docs.focus_cell == Some((i, k)) {
                app.docs.focus_cell = None;
                resp.request_focus();
                resp.scroll_to_me(None);
            }
            if resp.changed() {
                app.docs.edits.insert((i, k), (text.clone(), cell.source.clone()));
            }
            if done {
                resp.surrender_focus();
            }
            let saved = !(done || resp.lost_focus()) || save_cell(app, (i, k));
            // Open while it holds typing the notebook refused, which it would hide.
            if app.docs.writing == Some((i, k)) && (done || !resp.has_focus()) && !app.docs.edits.contains_key(&(i, k)) {
                app.docs.writing = None;
            }
            if done && saved {
                run_and_go_on(app, i, k, cell.kind == CellKind::Code && language.is_none());
                ui.ctx().request_repaint();
            }
            if let Some(out) = &output {
                let c = if cell.error { Color32::from_rgb(0xC0, 0x30, 0x30) } else { t.text_dim };
                ui.label(egui::RichText::new(out.as_str()).small().monospace().color(c));
            }
            for tex in images {
                let size = tex.resolution_vec2();
                let w = size.x.min(ui.available_width()).max(1.0);
                ui.image((tex.id(), vec2(w, w * size.y / size.x.max(1.0))));
            }
            if hidden > 0 {
                let note = tl!("Some images aren't shown: the notebook's images use all the memory set aside for them.");
                ui.label(egui::RichText::new(note).small().color(t.text_dim));
            }
        });
        ui.add_space(4.0);
    }
    // Every cell has now named its images: after a change, or when some wait for room, drop the
    // textures of images not in this notebook (a closed one's, or another's: they decode again
    // when shown).
    let waiting = app.docs.images.values().any(|e| matches!(e, NotebookImage::Waiting(_)));
    if waiting || app.docs.image_pruned != app.session.revision {
        app.docs.image_pruned = app.session.revision;
        let live: std::collections::HashSet<u64> = app.docs.image_keys.values().copied().collect();
        let before = app.docs.images.len();
        app.docs.images.retain(|k, _| live.contains(k));
        // The waiting images try the freed room on the next frame.
        if app.docs.images.len() < before {
            ui.ctx().request_repaint();
        }
    }
    ui.horizontal(|ui| {
        let add = match &language {
            Some(lang) => crate::i18n::fmt("Add {language}", &[("language", lang.as_str())]),
            None => tl!("Add Commands").to_string(),
        };
        if ui.button(add).clicked() {
            run(app, "notebook.addCell", json!({"notebook": i, "kind": "code"}));
        }
        if ui.button(tl!("Add Text")).clicked() {
            run(app, "notebook.addCell", json!({"notebook": i, "kind": "markdown"}));
        }
    });
}

/// Longest side of a notebook image drawn, and the most image memory (RGBA) kept for them.
const MAX_IMAGE_SIDE: u32 = 4096;
const IMAGE_BUDGET: usize = 256 << 20;

/// The textures of a cell's PNG outputs, and how many are waiting for room in the budget.
fn cell_images(
    docs: &mut DocState,
    ctx: &egui::Context,
    revision: u64,
    at: (usize, usize),
    cell: &Cell,
) -> (Vec<egui::TextureHandle>, usize) {
    use std::hash::BuildHasher;
    if docs.image_revision != revision {
        docs.image_keys.clear();
        docs.image_revision = revision;
    }
    let max_side = ctx.input(|i| i.max_texture_side).min(MAX_IMAGE_SIDE as usize) as u32;
    let used = |docs: &DocState| -> usize {
        docs.images.values().map(|e| if let NotebookImage::Shown(t) = e { t.resolution()[0] * t.resolution()[1] * 4 } else { 0 }).sum()
    };
    let (mut out, mut hidden) = (Vec::new(), 0);
    for (j, png) in cell.images().iter().enumerate() {
        let key = *docs.image_keys.entry((at.0, at.1, j)).or_insert_with(|| docs.image_hasher.hash_one(png.as_ref()));
        let (bytes, png) = match docs.images.get(&key) {
            Some(NotebookImage::Shown(tex)) => {
                out.push(tex.clone());
                continue;
            }
            Some(NotebookImage::Unreadable) => continue,
            // Retried once something else frees room.
            Some(NotebookImage::Waiting(bytes)) => {
                if used(docs) + bytes > IMAGE_BUDGET {
                    hidden += 1;
                    continue;
                }
                (*bytes, png_bytes(png))
            }
            None => {
                // The header gives the size, so an image that can't fit isn't decoded.
                let png = png_bytes(png);
                let Some((w, h)) = png.as_deref().and_then(|p| png_dimensions(p, max_side)) else {
                    docs.images.insert(key, NotebookImage::Unreadable);
                    continue;
                };
                let bytes = w as usize * h as usize * 4;
                // Evicting happens after every cell has named its images (in `notebook`).
                if used(docs) + bytes > IMAGE_BUDGET {
                    docs.images.insert(key, NotebookImage::Waiting(bytes));
                    hidden += 1;
                    continue;
                }
                (bytes, png)
            }
        };
        let entry = match png.as_deref().and_then(|p| decode_png(p, max_side)) {
            Some(img) if img.width() * img.height() * 4 == bytes => {
                let tex = ctx.load_texture("notebook_image", img, egui::TextureOptions::LINEAR);
                out.push(tex.clone());
                NotebookImage::Shown(tex)
            }
            _ => NotebookImage::Unreadable,
        };
        docs.images.insert(key, entry);
    }
    (out, hidden)
}

/// A base64 PNG from a notebook file (hostile input) as bytes.
fn png_bytes(b64: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let clean: Vec<u8> = b64.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    base64::engine::general_purpose::STANDARD.decode(clean).ok()
}

/// A PNG reader that refuses images over `max_side` pixels a side (at most `MAX_IMAGE_SIDE`).
fn png_reader(bytes: &[u8], max_side: u32) -> image::ImageReader<std::io::Cursor<&[u8]>> {
    let max_side = max_side.min(MAX_IMAGE_SIDE);
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(max_side);
    limits.max_image_height = Some(max_side);
    limits.max_alloc = Some(u64::from(max_side) * u64::from(max_side) * 8);
    reader.limits(limits);
    reader
}

/// The size a PNG's header gives, if within `max_side` pixels a side; nothing is decoded.
fn png_dimensions(png: &[u8], max_side: u32) -> Option<(u32, u32)> {
    let (w, h) = png_reader(png, max_side).into_dimensions().ok()?;
    (w <= max_side.min(MAX_IMAGE_SIDE) && h <= max_side.min(MAX_IMAGE_SIDE)).then_some((w, h))
}

/// A PNG from a notebook file (hostile input): `None` unless it decodes within `max_side`
/// pixels a side (at most `MAX_IMAGE_SIDE`, and what the GPU takes).
fn decode_png(png: &[u8], max_side: u32) -> Option<egui::ColorImage> {
    let img = png_reader(png, max_side).decode().ok()?.to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    Some(egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()))
}

/// Shared items (Publish › Share As › Jobs) with their Manage tools, and the data stores.
pub fn shares(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    message(app, ui, t);
    let items: Vec<_> = app.session.project.shared.iter().filter(|i| i.published()).cloned().collect();
    if items.is_empty() {
        ui.label(
            egui::RichText::new(tl!("Nothing shared yet. Publish › Share As makes web maps, layers, styles, scenes and more.")).weak(),
        );
    }
    for it in items.iter().rev() {
        egui::Frame::NONE.stroke(egui::Stroke::new(1.0, t.border)).corner_radius(4).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let label = match it.kind.as_str() {
                "geolens" => tl_raw!("GeoLens layer"),
                "geolensMap" => tl_raw!("GeoLens map"),
                kind => rustgis_engine::cmd::sharing::KINDS.iter().find(|k| k.0 == kind).map_or_else(|| tl_raw!("File"), |k| tl_raw!(k.2)),
            };
            ui.label(egui::RichText::new(crate::i18n::shaped(&format!("{} · {label}", it.name))).font(semibold(12.0)));
            ui.label(egui::RichText::new(&it.path).small().color(t.text_dim));
            let manage = match it.kind.as_str() {
                "webMap" => Some(("Save Web Map", "share.saveWebMap")),
                "webLayer" => Some(("Replace Web Layer", "share.replaceWebLayer")),
                "webScene" => Some(("Save Web Scene", "share.saveWebScene")),
                "linkChart" => Some(("Save Web Link Chart", "share.saveWebLinkChart")),
                _ => None,
            };
            if let Some((text, cmd)) = manage {
                let mut p = json!({"item": it.id});
                // A web layer is replaced from the selected layer.
                if cmd == "share.replaceWebLayer"
                    && let Some(l) = app.session.active_layer.and_then(|id| app.session.map().layer(id)).filter(|l| !l.is_raster())
                {
                    p["layer"] = json!(l.name);
                }
                if ui.small_button(tl!(text)).clicked() {
                    run(app, cmd, p);
                }
            }
        });
        ui.add_space(4.0);
    }
    heading(ui, "Data Stores");
    let stores = app.session.project.data_stores.clone();
    for d in &stores {
        ui.horizontal(|ui| {
            ui.label(format!("{} — {}", d.name, d.path));
            if ui.small_button(tl!("Remove")).clicked() {
                run(app, "share.dataStore", json!({"remove": d.name}));
            }
        });
    }
    #[cfg(not(target_arch = "wasm32"))]
    ui.horizontal(|ui| {
        if ui.button(tl!("Add Data Store…")).clicked() {
            let opened = app.session.opened;
            let _ = app.ask_folder(None, move |app, picked| {
                let Some(dir) = picked else { return Ok(Value::Null) };
                if app.session.opened != opened {
                    crate::stale_pick(app, crate::tl!("the project"));
                    return Ok(Value::Null);
                }
                let _ = run(app, "share.dataStore", json!({"path": dir}));
                Ok(Value::Null)
            });
        }
        if !stores.is_empty() && ui.button(tl!("Upload File…")).clicked() {
            let opened = app.session.opened;
            let store = app.session.project.data_stores.first().map(|d| (d.name.clone(), d.path.clone()));
            let _ = app.ask_open_file(None, &[], None, move |app, picked| {
                let Some(f) = picked else { return Ok(Value::Null) };
                if app.session.opened != opened {
                    crate::stale_pick(app, crate::tl!("the project"));
                    return Ok(Value::Null);
                }
                let Some((name, path)) = store else { return Ok(Value::Null) };
                let same =
                    app.session.project.data_stores.iter().find(|d| d.name.eq_ignore_ascii_case(&name)).is_some_and(|d| d.path == path);
                if !same {
                    crate::stale_pick(app, crate::tl!("the data store"));
                    return Ok(Value::Null);
                }
                let _ = run(app, "share.upload", json!({"path": f, "store": name}));
                Ok(Value::Null)
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::RgbaImage::new(1, 1).write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
        // Rewrite the header's size, and its checksum, so only the size is wrong.
        bytes[16..20].copy_from_slice(&w.to_be_bytes());
        bytes[20..24].copy_from_slice(&h.to_be_bytes());
        let crc = !bytes[12..29]
            .iter()
            .fold(!0u32, |c, &b| (0..8).fold(c ^ u32::from(b), |c, _| (c >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(c & 1))));
        bytes[29..33].copy_from_slice(&crc.to_be_bytes());
        bytes
    }

    /// The buttons of a page's rows end where its text fields do at the width the pane opens at:
    /// Delete was cut off there (#5310).
    #[test]
    fn a_pages_buttons_fit_the_presentation_pane() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("presentation.new", Value::Null).unwrap();
        app.run("ui.pane.presentation", Value::Null).unwrap();
        // The page's text field has no name for screen readers yet, which the check would fail.
        let builder = egui_kittest::Harness::builder().with_accessibility_check(false);
        let mut h = builder.with_size(vec2(1440.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        let right = h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Title").rect().right();
        // The first Delete is the presentation's own.
        for label in ["Delete", "Video"] {
            for button in h.get_all_by_role_and_label(egui::accesskit::Role::Button, label) {
                let end = button.rect().right();
                assert!(end <= right + 0.5, "{label} ends at {end}, past the fields' {right}");
            }
        }
    }

    /// The Notebook pane shows text cells as they read and lets one be written, runs a cell with
    /// Shift+Enter and goes on to a new one, and moves cells with their typing (#1056).
    #[test]
    fn a_notebook_is_written_run_and_rearranged_from_its_pane() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut app = RustGisApp::with_sample();
        app.run("notebook.new", json!({"name": "Trip"})).unwrap();
        app.run("notebook.editCell", json!({"cell": 1, "source": "map.goToXY {\"lon\": 3, \"lat\": 4}"})).unwrap();
        app.run("ui.pane.notebook", Value::Null).unwrap();
        let builder = egui_kittest::Harness::builder().with_accessibility_check(false);
        let mut h = builder.with_size(vec2(1440.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        let cells = |h: &egui_kittest::Harness<'_, RustGisApp>| -> Vec<(String, Option<u64>)> {
            h.state().session.project.notebooks[0].cells.iter().map(|c| (c.source.clone(), c.run_count())).collect()
        };
        // The heading reads as one; Edit shows its source, and Shift+Enter puts it back.
        let boxes = |h: &egui_kittest::Harness<'_, RustGisApp>| h.query_all_by_role(egui::accesskit::Role::MultilineTextInput).count();
        assert_eq!(boxes(&h), 1, "only the commands are a text box");
        // The ribbon has an Edit of its own, above.
        h.get_all_by_role_and_label(egui::accesskit::Role::Button, "Edit").last().unwrap().click();
        h.run_steps(3);
        assert_eq!(boxes(&h), 2);
        let typed = |h: &mut egui_kittest::Harness<'_, RustGisApp>, text: &str| {
            h.event(egui::Event::Text(text.into()));
            h.run_steps(2);
        };
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        typed(&mut h, "## Day one");
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Enter);
        h.run_steps(3);
        assert_eq!((boxes(&h), cells(&h)[0].0.as_str()), (1, "## Day one"));

        // The cursor went on to the commands: Shift+Enter there runs them and adds a cell.
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Enter);
        h.run_steps(3);
        let now = cells(&h);
        assert_eq!((now.len(), now[1].1, now[2].0.as_str()), (3, Some(1), ""), "{:?}", h.state().docs.message);
        assert!(!now[1].0.contains('\n'), "no line break is typed");
        assert!((h.state().session.map().center_lonlat().x - 3.0).abs() < 1e-6);
        assert!(h.query_by_label("Commands [1]").is_some());

        // Typing in the new cell is kept as the cell moves up.
        typed(&mut h, "map.zoomIn {}");
        let up: Vec<_> = h.get_all_by_role_and_label(egui::accesskit::Role::Button, "Move Up").collect();
        assert!(up[0].accesskit_node().is_disabled(), "the first cell has nowhere to go");
        up[2].click();
        h.run_steps(3);
        assert_eq!(cells(&h).iter().map(|c| c.0.as_str()).collect::<Vec<_>>()[1], "map.zoomIn {}");
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Clear Outputs").click();
        h.run_steps(3);
        assert!(cells(&h).iter().all(|c| c.1.is_none()));
        // A cell's buttons fit the pane.
        let pane = h.get_all_by_role(egui::accesskit::Role::MultilineTextInput).next().unwrap().rect().right();
        for label in ["Delete", "Move Down", "Clear Outputs"] {
            for button in h.get_all_by_role_and_label(egui::accesskit::Role::Button, label) {
                assert!(button.rect().right() <= pane + 8.0, "{label}");
            }
        }
    }

    /// Going from cell to cell keeps what was typed: Shift+Enter opens a text cell next, opening
    /// another saves the first, and a cell put before one typed in isn't written over (#1056).
    #[test]
    fn a_notebooks_typing_stays_with_its_cell() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("notebook.new", json!({"name": "Trip"})).unwrap();
        for (kind, source) in [("markdown", "One"), ("markdown", "Two")] {
            app.run("notebook.addCell", json!({"kind": kind, "source": source})).unwrap();
        }
        app.run("ui.pane.notebook", Value::Null).unwrap();
        let builder = egui_kittest::Harness::builder().with_accessibility_check(false);
        let mut h = builder.with_size(vec2(1440.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        let source = |h: &egui_kittest::Harness<'_, RustGisApp>, k: usize| h.state().session.project.notebooks[0].cells[k].source.clone();
        // From a text cell to the text cell after it.
        super::write_in(h.state_mut(), 0, 2);
        h.run_steps(3);
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().docs.writing, Some((0, 3)));
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.event(egui::Event::Text("Second".into()));
        h.run_steps(2);
        // The first text cell's Edit (the ribbon has one of its own, above).
        let edits: Vec<_> = h.get_all_by_role_and_label(egui::accesskit::Role::Button, "Edit").collect();
        edits[edits.len() - 2].click();
        h.run_steps(3);
        assert_eq!((source(&h, 3).as_str(), h.state().docs.writing), ("Second", Some((0, 2))));

        // Typing for a cell another has taken the place of, and typing back to what was there.
        let app = h.state_mut();
        let depth = app.session.undo_depth();
        app.docs.edits.insert((0, 2), ("Mine".into(), "Before".into()));
        app.docs.edits.insert((0, 3), ("Second".into(), "Second".into()));
        super::save_typing(app);
        assert_eq!((source(&h, 2).as_str(), source(&h, 3).as_str()), ("One", "Second"));
        assert_eq!(h.state().session.undo_depth(), depth);

        // Typing the notebook refuses isn't lost, and no other cell is opened over it.
        let app = h.state_mut();
        let long = "x".repeat(200_001);
        app.docs.writing = Some((0, 3));
        app.docs.edits.insert((0, 3), (long.clone(), "Second".into()));
        super::write_in(app, 0, 2);
        assert_eq!((app.docs.writing, app.docs.edits.get(&(0, 3)).map(|(t, _)| t.len())), (Some((0, 3)), Some(long.len())));
        assert!(app.docs.message.as_ref().is_some_and(|(_, error)| *error));
        h.run_steps(3);
        assert!(h.state().docs.edits.contains_key(&(0, 3)) && h.state().docs.writing == Some((0, 3)));
        // Nor is the typing of a cell whose Delete that stops.
        let was = source(&h, 1);
        h.state_mut().docs.edits.insert((0, 1), ("map.zoomIn {}".repeat(20_000), was));
        let cells = h.state().session.project.notebooks[0].cells.len();
        h.get_all_by_role_and_label(egui::accesskit::Role::Button, "Delete").nth(1).unwrap().click();
        h.run_steps(3);
        assert_eq!(h.state().session.project.notebooks[0].cells.len(), cells);
        assert!(h.state().docs.edits.contains_key(&(0, 1)) && h.state().docs.edits.contains_key(&(0, 3)));

        // The length is counted in characters.
        assert!(super::shows_markdown(&"地".repeat(super::MAX_MARKDOWN)));
        assert!(!super::shows_markdown(&"地".repeat(super::MAX_MARKDOWN + 1)));
    }

    /// Analyze keeps an item for what it lists, before anything is published.
    #[test]
    fn the_shared_items_leave_out_one_only_analyzed() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        for (id, kind, name, project) in
            [(1, "geolensMap", "Sent", "/a.rgis"), (2, "geolensMap", "Listed", ""), (3, "geolens", "Cities", "/a.rgis")]
        {
            let item = json!({"id": id, "kind": kind, "name": name, "source": name, "path": "", "created": 0.0, "updated": 0.0, "bytes": 0,
                "remote": {"server": "https://gis.example.org/api", "connection": "c", "dataset_key": format!("k{id}"), "project": project}});
            app.session.project.shared.push(serde_json::from_value(item).unwrap());
        }
        app.run("ui.pane.shares", Value::Null).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1440.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        assert!(h.query_by_label("Sent · GeoLens map").is_some() && h.query_by_label("Cities · GeoLens layer").is_some());
        assert!(h.query_by_label_contains("Listed").is_none());
    }

    #[test]
    fn notebook_images_decode_within_limits() {
        use base64::Engine;
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        // A real 3000 x 1 image, so the side limit is what refuses it.
        let mut wide = Vec::new();
        image::RgbaImage::new(3000, 1).write_to(&mut std::io::Cursor::new(&mut wide), image::ImageFormat::Png).unwrap();
        assert!(png_bytes(&b64(&wide)).and_then(|p| decode_png(&p, MAX_IMAGE_SIDE)).is_some());
        let decode = |b64: &str, side| png_bytes(b64).and_then(|p| decode_png(&p, side));
        let dimensions = |b64: &str, side| png_bytes(b64).and_then(|p| png_dimensions(&p, side));
        let small = decode(&format!("{}\n", b64(&png(1, 1))), MAX_IMAGE_SIDE).expect("a small PNG decodes, line break and all");
        assert_eq!(small.resolution(), [1, 1]);
        // A header claiming a huge image is refused before anything that size is allocated.
        assert!(decode(&b64(&png(100_000, 100_000)), MAX_IMAGE_SIDE).is_none());
        // Nor one over the GPU's largest texture.
        assert!(decode(&b64(&png(1, 1)), 2048).is_some());
        assert!(decode(&b64(&wide), 2048).is_none());
        assert!(decode("not base64!", MAX_IMAGE_SIDE).is_none());
        // The size is read from the header alone, and refused the same way.
        assert_eq!(dimensions(&b64(&png(1, 1)), MAX_IMAGE_SIDE), Some((1, 1)));
        assert_eq!(dimensions(&b64(&wide), 2048), None);
        assert_eq!(dimensions(&b64(&png(100_000, 100_000)), MAX_IMAGE_SIDE), None);
    }
}
