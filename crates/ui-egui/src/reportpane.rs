//! The Report pane: pick a report, set what it lists (fields, groups, statistics, pictures,
//! attachments, a chart), add sections, and page through a preview.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

use egui::{Color32, Ui, vec2};
use serde_json::{Value, json};

use crate::RustGisApp;
use crate::theme::{Tokens, semibold};
use rustgis_engine::cmd::layout::PageMaps;
use rustgis_engine::cmd::report::{self, Built, ReportPreview};
use rustgis_engine::map::report::Section;

/// State of the Report pane.
#[derive(Default)]
pub struct ReportState {
    pub page: usize,
    preview: Option<Shown>,
    /// Why a page couldn't be drawn, under the key it was drawn for ([`key`]): not drawn again, nor
    /// said again, until the key changes.
    failed: Option<(String, String)>,
    /// The built report, under the project, report and revision it was built from: turning pages
    /// only draws a page, it doesn't build the report again.
    built: Option<(BuiltFor, Arc<Built>)>,
    drawing: Option<Drawing>,
    /// The pane has shown a preview since the last [`release`], in its place or in a window of its own
    /// (whose passes egui counts apart).
    shown: bool,
    /// A test's drawing, which waits here before it draws.
    #[cfg(test)]
    hold: Option<mpsc::Receiver<()>>,
    pub stat_field: String,
    pub stat_kind: String,
    pub page_title: String,
    pub page_text: String,
    pub message: Option<(String, bool)>,
    /// The report whose Title and Where are being edited, and the text typed into them.
    pub editing: Option<usize>,
    pub title: String,
    pub where_clause: String,
    /// The project, report, layer and clause `where_clause` was last filled from: it is filled again
    /// only when these change or a clause is accepted, so that one refused stays to be corrected.
    where_from: Option<(u64, u64, String, String)>,
    /// The same for `title`, whatever the layer.
    title_from: (u64, u64, String),
    /// What the report refused from the Title or Where box, and why: said under the box for as long
    /// as it holds that text.
    title_refused: Option<(String, String)>,
    where_refused: Option<(String, String)>,
}

fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(egui::RichText::new(tl!(text)).font(semibold(12.5)));
    ui.add_space(2.0);
}

fn run(app: &mut RustGisApp, id: &str, p: Value) -> Option<Value> {
    match app.run(id, p) {
        Ok(v) => {
            app.reports.message = None;
            Some(v)
        }
        Err(e) => {
            app.reports.message = Some((e, true));
            None
        }
    }
}

/// Sends a box's text to the report. A refusal is kept with its box rather than at the top of the
/// pane, where the next command that works would clear it.
fn save(app: &mut RustGisApp, ui: &Ui, p: Value, typed: String) -> Option<(String, String)> {
    // The refusal is drawn from the next frame on (see `report`).
    ui.ctx().request_repaint();
    let refused = app.run("report.update", p).err();
    app.reports.message = None;
    refused.map(|why| (typed, why))
}

/// The refusal under a box, while the box holds what was refused and the report doesn't.
fn refusal(ui: &mut Ui, held: &str, saved: &str, refused: &Option<(String, String)>) {
    match refused {
        // In a scope of its own, as one id either way: what follows keeps its ids.
        Some((typed, why)) if typed == held && held != saved => {
            ui.scope(|ui| {
                let color = Color32::from_rgb(0xC0, 0x30, 0x30);
                crate::diagnosticlog::error_line(ui, why, |text| text.small().color(color));
            });
        }
        _ => ui.skip_ahead_auto_ids(1),
    }
}

pub fn report(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    if let Some((m, err)) = &app.reports.message {
        let c = if *err { Color32::from_rgb(0xC0, 0x30, 0x30) } else { t.text_dim };
        if *err {
            crate::diagnosticlog::error_line(ui, m, |text| text.small().color(c));
        } else {
            ui.label(egui::RichText::new(m.as_str()).small().color(c));
        }
    }
    if app.session.project.reports.is_empty() {
        ui.label(egui::RichText::new(tl!("No reports yet. Publish › New Report lists the selected layer's records.")).weak());
        if ui.button(tl!("New Report")).clicked() {
            run(app, "report.new", Value::Null);
        }
        return;
    }
    let Ok(i) = rustgis_engine::cmd::report::index(&app.session, &Value::Null) else { return };
    let names: Vec<String> = app.session.project.reports.iter().map(|r| r.name.clone()).collect();
    let current = names.get(i).cloned().unwrap_or_default();
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt("report_pick")
            .selected_text(current.as_str())
            .width(ui.available_width() - 70.0)
            .show_ui(ui, |ui| {
                for (j, n) in names.iter().enumerate() {
                    if ui.selectable_label(j == i, n.as_str()).clicked() {
                        let _ = app.run("report.activate", json!({"report": j}));
                        app.reports.page = 0;
                    }
                }
            })
            .response
            .on_hover_text(tl!("Report"));
        if ui.small_button(tl!("Delete")).clicked() {
            run(app, "report.remove", json!({"report": i}));
            app.reports.page = 0;
        }
    });
    let Some(r) = app.session.project.reports.get(i).cloned() else { return };
    // The same layer the engine reports on.
    let fields: Vec<String> = rustgis_engine::cmd::report::layer_of(&app.session, i)
        .map(|l| l.dataset.fields.iter().map(|f| f.name.clone()).collect())
        .unwrap_or_default();
    // In a scope of its own: whatever the preview shows, the boxes below keep their ids, and so what
    // is being typed in them.
    ui.push_id("report_preview", |ui| preview(app, ui, i, t));

    heading(ui, "Report");
    // Text being typed lives in the pane's state (rebuilt each frame it would lose keystrokes);
    // it's saved when the field loses focus and follows the report otherwise.
    let where_from = Some((app.session.opened, r.instance_id(), r.layer.clone(), r.where_clause.clone()));
    let title_from = (app.session.opened, r.instance_id(), r.title.clone());
    if app.reports.editing != Some(i) {
        app.reports.editing = Some(i);
        app.reports.title = r.title.clone();
        app.reports.where_clause = r.where_clause.clone();
        app.reports.where_from = where_from.clone();
        app.reports.title_from = title_from.clone();
        app.reports.title_refused = None;
        app.reports.where_refused = None;
    }
    // As they were before this frame: drawn in the frame Tab leaves the box, the refusal's own
    // controls would take the focus meant for the next box.
    let (title_refused, where_refused) = (app.reports.title_refused.clone(), app.reports.where_refused.clone());
    ui.horizontal(|ui| {
        let input_label = ui.label(tl!("Title"));
        let resp =
            ui.add(egui::TextEdit::singleline(&mut app.reports.title).desired_width(ui.available_width())).labelled_by(input_label.id);
        if resp.lost_focus() {
            if app.reports.title != r.title {
                let title = app.reports.title.clone();
                app.reports.title_refused = save(app, ui, json!({"report": i, "title": title}), title);
            }
        } else if !resp.has_focus() && app.reports.title_from != title_from {
            app.reports.title = r.title.clone();
            app.reports.title_from = title_from;
            app.reports.title_refused = None;
        }
    });
    refusal(ui, &app.reports.title, &r.title, &title_refused);
    ui.horizontal(|ui| {
        let input_label = ui.label(tl!("Where"));
        // Suggestions from the fields of the layer reported on (#1240).
        let ds = rustgis_engine::cmd::report::layer_of(&app.session, i).ok().map(|l| &l.dataset);
        let width = ui.available_width();
        let resp = crate::exprcomplete::expr_edit(ui, egui::Id::unique(("report_where", i)), &mut app.reports.where_clause, ds, |e| {
            e.hint_text("pop_max > 1000000").desired_width(width)
        })
        .labelled_by(input_label.id);
        if resp.lost_focus() {
            if app.reports.where_clause != r.where_clause {
                let w = app.reports.where_clause.clone();
                app.reports.where_refused = save(app, ui, json!({"report": i, "where": w}), w);
                if app.reports.where_refused.is_none() {
                    // Shown as kept, though that may be the clause it had.
                    app.reports.where_from = None;
                }
            }
        } else if !resp.has_focus() && app.reports.where_from != where_from {
            app.reports.where_clause = r.where_clause.clone();
            app.reports.where_from = where_from;
            app.reports.where_refused = None;
        }
    });
    refusal(ui, &app.reports.where_clause, &r.where_clause, &where_refused);
    let mut sel = r.selected_only;
    if ui.checkbox(&mut sel, tl!("Selected records only")).changed() {
        run(app, "report.update", json!({"report": i, "selectedOnly": sel}));
    }

    heading(ui, "Fields");
    ui.horizontal_wrapped(|ui| {
        for f in &fields {
            let mut on = r.fields.iter().any(|x| x == f);
            if ui.checkbox(&mut on, f.as_str()).changed() {
                run(app, "report.field", json!({"report": i, "field": f, "remove": !on}));
            }
        }
    });
    ui.horizontal(|ui| {
        if ui.small_button(tl!("Autofill Fields")).clicked() {
            run(app, "report.autofill", json!({"report": i}));
        }
        let sort = r.sort.clone().unwrap_or_default();
        egui::ComboBox::from_id_salt("report_sort")
            .selected_text(crate::i18n::fmt("Sort: {field}", &[("field", &sort)]))
            .show_ui(ui, |ui| {
                if ui.selectable_label(r.sort.is_none(), tl!("None")).clicked() {
                    run(app, "report.update", json!({"report": i, "sort": null}));
                }
                for f in &fields {
                    if ui.selectable_label(r.sort.as_deref() == Some(f), f.as_str()).clicked() {
                        run(app, "report.update", json!({"report": i, "sort": f}));
                    }
                }
            })
            .response
            .on_hover_text(tl!("Sort"));
        let mut desc = r.descending;
        if ui.checkbox(&mut desc, tl!("Descending")).changed() {
            run(app, "report.update", json!({"report": i, "descending": desc}));
        }
    });

    heading(ui, "Groups");
    for g in &r.groups {
        ui.horizontal(|ui| {
            ui.label(g.as_str());
            if ui.small_button(tl!("Remove")).clicked() {
                run(app, "report.group", json!({"report": i, "field": g, "remove": true}));
            }
        });
    }
    egui::ComboBox::from_id_salt("report_group")
        .selected_text(tl!("Add a group…"))
        .show_ui(ui, |ui| {
            for f in &fields {
                if ui.selectable_label(false, f.as_str()).clicked() {
                    run(app, "report.group", json!({"report": i, "field": f}));
                }
            }
        })
        .response
        .on_hover_text(tl!("Add a group…"));

    heading(ui, "Statistics");
    for st in &r.stats {
        ui.horizontal(|ui| {
            ui.label(format!("{} — {}", tl!(st.kind.label()), st.field));
            if ui.small_button(tl!("Remove")).clicked() {
                let kind = format!("{:?}", st.kind).to_ascii_lowercase();
                run(app, "report.statistics", json!({"report": i, "field": st.field, "kind": kind, "remove": true}));
            }
        });
    }
    ui.horizontal(|ui| {
        if app.reports.stat_kind.is_empty() {
            app.reports.stat_kind = "sum".into();
        }
        egui::ComboBox::from_id_salt("report_stat_kind")
            .selected_text(app.reports.stat_kind.as_str())
            .width(70.0)
            .show_ui(ui, |ui| {
                for k in ["count", "sum", "mean", "min", "max"] {
                    ui.selectable_value(&mut app.reports.stat_kind, k.to_string(), k);
                }
            })
            .response
            .on_hover_text(tl!("Statistic"));
        egui::ComboBox::from_id_salt("report_stat_field")
            .selected_text(app.reports.stat_field.as_str())
            .width(120.0)
            .show_ui(ui, |ui| {
                for f in &fields {
                    ui.selectable_value(&mut app.reports.stat_field, f.clone(), f.as_str());
                }
            })
            .response
            .on_hover_text(tl!("Field"));
        if ui.small_button(tl!("Add")).clicked() {
            let (field, kind) = (app.reports.stat_field.clone(), app.reports.stat_kind.clone());
            run(app, "report.statistics", json!({"report": i, "field": field, "kind": kind}));
        }
    });

    heading(ui, "Pictures, attachments and chart");
    for (label, id, cur) in [
        ("Dynamic picture", "report.dynamicPicture", r.picture_field.clone()),
        ("Attachments", "report.attachments", r.attachments_field.clone()),
        ("Chart categories", "report.chart", r.chart.as_ref().map(|c| c.category.clone())),
    ] {
        ui.horizontal(|ui| {
            let input_label = ui.label(tl!(label));
            let key = if id == "report.chart" { "category" } else { "field" };
            egui::ComboBox::from_id_salt(id)
                .selected_text(cur.clone().unwrap_or_else(|| tl!("None").to_string()))
                .show_ui(ui, |ui| {
                    if ui.selectable_label(cur.is_none(), tl!("None")).clicked() {
                        run(app, id, json!({"report": i, key: null}));
                    }
                    for f in &fields {
                        if ui.selectable_label(cur.as_deref() == Some(f), f.as_str()).clicked() {
                            run(app, id, json!({"report": i, key: f}));
                        }
                    }
                })
                .response
                .labelled_by(input_label.id);
        });
    }

    heading(ui, "Sections");
    for (k, sec) in r.sections.iter().enumerate() {
        let text = match sec {
            Section::Page { title, end, .. } => {
                crate::i18n::fmt(if *end { "Page after: {name}" } else { "Page before: {name}" }, &[("name", title)])
            }
            Section::Layout { layout, end } => {
                crate::i18n::fmt(if *end { "Layout after: {name}" } else { "Layout before: {name}" }, &[("name", layout)])
            }
            Section::Related { report } => crate::i18n::fmt("Related report: {name}", &[("name", report)]),
            Section::Subreport { relationship, .. } => crate::i18n::fmt("Subreport: {name}", &[("name", relationship)]),
        };
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(text).small());
            if ui.small_button(tl!("Remove")).clicked() {
                run(app, "report.removeSection", json!({"report": i, "index": k}));
            }
        });
    }
    ui.add(egui::TextEdit::singleline(&mut app.reports.page_title).hint_text(tl!("Page title")).desired_width(ui.available_width()));
    ui.add(
        egui::TextEdit::multiline(&mut app.reports.page_text)
            .hint_text(tl!("Page text"))
            .desired_rows(2)
            .desired_width(ui.available_width()),
    );
    ui.horizontal_wrapped(|ui| {
        for (label, end) in [("Add Page Before", false), ("Add Page After", true)] {
            if ui.small_button(tl!(label)).clicked() {
                let (title, text) = (app.reports.page_title.clone(), app.reports.page_text.clone());
                let title = if title.trim().is_empty() { None } else { Some(title) };
                if run(app, "report.supplementalPage", json!({"report": i, "title": title, "text": text, "end": end})).is_some() {
                    app.reports.page_title.clear();
                    app.reports.page_text.clear();
                }
            }
        }
    });

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.button(tl!("Export Report…")).clicked() {
            let _ = app.run("ui.exportReport", Value::Null);
        }
        if ui.button(tl!("Save As…")).clicked() {
            let _ = app.run("ui.saveItem", json!({"kind": "report"}));
        }
    });
}

/// The project ([`rustgis_engine::Session::opened`]) and report a page is of: the report by its
/// instance, as another can take its number and its name once it is deleted.
type Of = (u64, Option<u64>);

/// Report `i` of the project open now.
fn of(app: &RustGisApp, i: usize) -> Of {
    (app.session.opened, app.session.project.reports.get(i).map(|r| r.instance_id()))
}

/// The page the preview shows.
struct Shown {
    of: Of,
    /// What it was drawn for ([`key`], as [`crate::layoutview::preview_key`] keeps it).
    key: String,
    texture: egui::TextureHandle,
    pages: usize,
}

/// The report and the project's revision a report is built from.
type BuiltFor = (Of, u64);

/// A page being drawn on a thread of its own (#4605), so a long table or a layout page's maps don't
/// hold the window.
struct Drawing {
    key: String,
    built_for: BuiltFor,
    page: usize,
    /// Tells it to stop: nobody wants what it draws.
    stop: Arc<AtomicBool>,
    /// Memory was released while it ran ([`ReportState::release_memory`]).
    trimmed: bool,
    done: mpsc::Receiver<Made>,
}

/// What a drawing gives back.
struct Made {
    drawn: Result<ReportPreview, String>,
    /// The tile cache's generation before it was drawn ([`crate::layoutview::preview_key`]).
    drawn_at: u64,
    /// The copy of the maps it was drawn on; none after a bug, which may have left it half drawn.
    maps: Option<PageMaps>,
    /// The coordinate systems it asked for, for the session to say.
    crs_used: Vec<(String, String)>,
}

impl ReportState {
    /// Low memory: the built report goes (its page stays shown, and it is built again for the next
    /// one), and the copy being drawn on holds caches the session has just cleared, which are
    /// cleared again where it lands.
    pub(crate) fn release_memory(&mut self) {
        self.built = None;
        if let Some(drawing) = &mut self.drawing {
            drawing.trimmed = true;
        }
    }
}

/// What a page is drawn for: the report, the page and the project's revision. Any change to the
/// report, its data or the selection runs a command, which moves the revision on.
fn key_of(((opened, report), revision): &BuiltFor, page: usize) -> String {
    format!("{opened}#{report:?}#{page}#{revision}")
}

/// What the preview shows now ([`key_of`]).
fn key(app: &RustGisApp, i: usize) -> String {
    key_of(&(of(app, i), app.session.revision), app.reports.page)
}

/// Runs `draw`, a bug in it said as the preview's failure.
fn caught<T>(draw: impl FnOnce() -> T) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(draw)).map_err(|payload| crate::bug("the preview", payload.as_ref()))
}

/// Draws the page for `key`: on a thread of its own where reads run off the frame (the desktop and
/// mobile apps), on a copy of the project, else here (the browser, which has one thread).
fn draw(app: &mut RustGisApp, ctx: &egui::Context, i: usize, key: String) {
    let built_for = (of(app, i), app.session.revision);
    let built = app.reports.built.as_ref().filter(|(made_for, _)| *made_for == built_for).map(|(_, built)| built.clone());
    let page = app.reports.page;
    if !app.reads_off_frame || cfg!(target_arch = "wasm32") {
        let drawn_at = rustgis_engine::render::rustgis_tiles::cache::generation();
        let drawn = caught(|| report::preview(&mut app.session, i, page, built)).and_then(|drawn| drawn);
        return show(app, ctx, &key, built_for, drawn, drawn_at);
    }
    let work = report::preview_work(&app.session, i, page, built);
    let (send, done) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let (stopped, repaint) = (stop.clone(), ctx.clone());
    let (diagnostics, language) = (app.session.diagnostics.capture(), crate::i18n::current());
    #[cfg(test)]
    let hold = app.reports.hold.take();
    let run = move || {
        crate::i18n::set_current(language);
        let _diagnostics = diagnostics.enter();
        let _frames = rustgis_engine::render::cancel::install(stopped.clone());
        let _reads = rustgis_engine::data::progress::also_stop_when(stopped);
        #[cfg(test)]
        if let Some(hold) = hold {
            let _ = hold.recv();
        }
        let drawn_at = rustgis_engine::render::rustgis_tiles::cache::generation();
        let (drawn, maps) = match caught(work) {
            Ok((drawn, maps)) => (drawn, Some(maps)),
            Err(bug) => (Err(bug), None),
        };
        let crs_used = rustgis_engine::data::raster::crs::take_used();
        // Its conversions are noted for this thread alone, and nothing here says them.
        let _ = rustgis_engine::data::raster::crs::take_converted();
        // The app may be closing: nothing to tell then.
        let _ = send.send(Made { drawn, drawn_at, maps, crs_used });
        repaint.request_repaint();
    };
    let spawned =
        std::thread::Builder::new().name("Report preview".into()).spawn(move || rustgis_engine::data::raster::crs::on_worker(run));
    match spawned {
        Ok(_) => app.reports.drawing = Some(Drawing { key, built_for, page, stop, trimmed: false, done }),
        Err(e) => app.reports.failed = Some((key, crate::thread_refused(&e))),
    }
}

/// Shows what was drawn for `key`, or keeps why it couldn't be. One drawn before the project
/// changed is shown as the page before, saying nothing: the next drawing says what holds.
fn show(app: &mut RustGisApp, ctx: &egui::Context, key: &str, built_for: BuiltFor, drawn: Result<ReportPreview, String>, drawn_at: u64) {
    let current = built_for.1 == app.session.revision;
    let made = match drawn {
        Ok(made) => made,
        Err(e) => {
            say_bug(app, &e);
            if current {
                app.reports.preview = None;
                app.reports.failed = Some((key.to_string(), e));
            }
            return;
        }
    };
    if current {
        crate::layoutview::say_frame_shadows(app, &made.shadows);
        app.reports.failed = None;
        // The last page, where the one asked for is past it.
        app.reports.page = made.page;
    }
    let pm = &made.pixmap;
    let img = egui::ColorImage::from_rgba_premultiplied([pm.width() as usize, pm.height() as usize], pm.data());
    let texture = ctx.load_texture("report_preview", img, egui::TextureOptions::LINEAR);
    let key = crate::layoutview::preview_key(&key_of(&built_for, made.page), &made.shadows, drawn_at);
    app.reports.preview = Some(Shown { of: built_for.0, key, texture, pages: made.built.1.len() });
    app.reports.built = Some((built_for, made.built));
}

/// Says a bug's failure once, as it's met (the pane draws it each frame), so Messages keeps its
/// details.
fn say_bug(app: &mut RustGisApp, e: &str) {
    if rustgis_engine::data::incident::named(e).is_some() {
        app.session.notify(e.to_string(), true);
    }
}

/// Takes the drawing that has finished, if one has, and shows its page. One told to stop gives only
/// the systems it asked for and a bug it met.
fn land(app: &mut RustGisApp, ctx: &egui::Context) {
    let Some(drawing) = &app.reports.drawing else { return };
    let made = match drawing.done.try_recv() {
        Ok(made) => made,
        Err(mpsc::TryRecvError::Empty) => return,
        // The thread ended without an answer.
        Err(mpsc::TryRecvError::Disconnected) => Made {
            drawn: Err(crate::tl!("its drawing thread ended unexpectedly").to_string()),
            drawn_at: 0,
            maps: None,
            crs_used: Vec::new(),
        },
    };
    let Some(drawing) = app.reports.drawing.take() else { return };
    app.session.crs_used_elsewhere.extend(made.crs_used);
    // A frame cut short by the flag is no page to show.
    if drawing.stop.load(Ordering::Relaxed) {
        if let Err(e) = &made.drawn {
            say_bug(app, e);
        }
        return;
    }
    if let Some(mut maps) = made.maps {
        app.session.land_noted(&mut maps);
        // What it gave back for hidden layers was cleared since it started.
        if drawing.trimmed {
            app.session.release_memory();
        }
    }
    show(app, ctx, &drawing.key, drawing.built_for, made.drawn, made.drawn_at);
    // Nor is the built report kept, which the drawing held: only its page is.
    if drawing.trimmed {
        app.reports.built = None;
    }
}

/// Once the pane shows no preview, stops what was being drawn for it and takes it as it ends, so
/// neither its copy of the project nor a bug it met waits for the pane to come back.
pub(crate) fn release(app: &mut RustGisApp, ctx: &egui::Context) {
    if !std::mem::take(&mut app.reports.shown)
        && let Some(drawing) = &app.reports.drawing
    {
        drawing.stop.store(true, Ordering::Relaxed);
        land(app, ctx);
    }
}

/// The busy indicator, over what is at `at`: in a child, so what follows keeps its place. Over a
/// page (`on_page`) it is dark in every theme, as pages are white in them all.
fn busy(ui: &mut Ui, at: egui::Pos2, on_page: bool) {
    let mut over = ui.new_child(egui::UiBuilder::new().id_salt("report_busy").max_rect(ui.max_rect()));
    if on_page {
        *over.visuals_mut() = egui::Visuals::light();
    }
    crate::layoutview::busy_mark(&mut over, at, tl!("Page still loading"));
}

/// A small preview of the current page, with page buttons. It's drawn again when the report or the
/// page changes, the page before shown until the new one is there.
fn preview(app: &mut RustGisApp, ui: &mut Ui, i: usize, t: &Tokens) {
    let ctx = ui.ctx().clone();
    app.reports.shown = true;
    // Another report's or page's drawing isn't wanted; one of this page the project changed under
    // goes on, so a project that changes faster than its page is drawn still shows it advance.
    let shown = of(app, i);
    if let Some(drawing) = &app.reports.drawing
        && (drawing.built_for.0 != shown || drawing.page != app.reports.page)
    {
        drawing.stop.store(true, Ordering::Relaxed);
    }
    land(app, &ctx);
    // Another report's page isn't this one's.
    app.reports.preview.take_if(|p| p.of != shown);
    // Landing may have moved the page to the last one.
    let wanted = key(app, i);
    let current = app.reports.preview.as_ref().is_some_and(|p| crate::layoutview::preview_current(&p.key, &wanted));
    let failed = app.reports.failed.as_ref().is_some_and(|(of, _)| *of == wanted);
    // Another starts once the one before has ended, so the pane never draws on two copies at once.
    if app.reports.drawing.is_none() && !current && !failed {
        draw(app, &ctx, i, wanted);
    }
    if let Some((of, e)) = &app.reports.failed
        && *of == key(app, i)
    {
        ui.push_id("draw_error", |ui| {
            crate::diagnosticlog::error_line(ui, e, |text| text.small().color(Color32::from_rgb(0xC0, 0x30, 0x30)))
        });
        return;
    }
    let drawing = app.reports.drawing.is_some();
    if drawing || app.reports.preview.as_ref().is_some_and(|p| crate::layoutview::preview_waits(&p.key)) {
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }
    let Some(shown) = &app.reports.preview else {
        if drawing && let Some((width, height)) = report::first_page_size(&app.session.project, i) {
            // The room its page and buttons take, so the boxes below keep their place as it lands.
            let w = ui.available_width().min(300.0);
            let h = w * (height / width.max(1.0)) as f32;
            let frame = egui::Frame::NONE.stroke(egui::Stroke::new(1.0, t.border)).show(ui, |ui| {
                ui.allocate_exact_size(vec2(w, h), egui::Sense::hover());
            });
            busy(ui, frame.response.rect.center(), false);
            ui.horizontal(|ui| {
                ui.add_enabled(false, egui::Button::new("◀"));
                ui.add_enabled(false, egui::Button::new("▶"));
            });
        }
        return;
    };
    let (texture, total) = (shown.texture.clone(), shown.pages);
    let size = texture.resolution_vec2();
    let w = ui.available_width().min(300.0);
    let h = w * size.y / size.x.max(1.0);
    let frame = egui::Frame::NONE.stroke(egui::Stroke::new(1.0, t.border)).show(ui, |ui| {
        ui.image((texture.id(), vec2(w, h)));
    });
    if drawing {
        busy(ui, frame.response.rect.right_top() + vec2(-16.0, 16.0), true);
    }
    ui.horizontal(|ui| {
        if ui.add_enabled(app.reports.page > 0, egui::Button::new("◀")).clicked() {
            app.reports.page -= 1;
        }
        ui.label(crate::i18n::fmt("Page {n} of {total}", &[("n", &(app.reports.page + 1).to_string()), ("total", &total.to_string())]));
        if ui.add_enabled(app.reports.page + 1 < total, egui::Button::new("▶")).clicked() {
            app.reports.page += 1;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A report's Where offers the reported layer's fields as it's typed (#1240): a field clicked
    /// in the list is written and the box keeps the focus, so the clause typed isn't put back to
    /// the stored one, and leaving the box sets it.
    #[test]
    fn the_where_box_offers_the_reported_layers_fields() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("report.new", serde_json::json!({"layer": "Cities"})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(520.0, 900.0)).allow_missing_glyphs().build_ui_state(
            |ui, app: &mut RustGisApp| {
                let t = Tokens::get(ui.ctx());
                report(app, ui, &t);
            },
            app,
        );
        h.run();
        h.get_by_role_and_label(Role::TextInput, "Where").click();
        h.run();
        h.event(egui::Event::Text("pop_m".into()));
        h.run();
        let at = h.get_by_role_and_label(Role::Button, "pop_max").rect().center();
        h.event(egui::Event::PointerMoved(at));
        h.step();
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
        h.step();
        h.step();
        h.event(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        h.run();
        assert_eq!(h.state().reports.where_clause, "pop_max", "written, not put back");
        h.event(egui::Event::Text(" > 1000000".into()));
        h.run();
        h.get_by_role_and_label(Role::TextInput, "Title").click();
        h.run();
        assert_eq!(h.state().session.project.reports[0].where_clause, "pop_max > 1000000");
    }

    /// A Where the report refuses stays in the box to be corrected (#6183); the box follows the
    /// report again once its clause changes some other way, or another report has its place.
    #[test]
    fn a_refused_where_clause_stays_in_the_box() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("report.new", json!({"layer": "Cities"})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(520.0, 900.0)).allow_missing_glyphs().build_ui_state(
            |ui, app: &mut RustGisApp| {
                let t = Tokens::get(ui.ctx());
                report(app, ui, &t);
            },
            app,
        );
        h.run();
        let typed = "pop_es > 1000000";
        h.get_by_role_and_label(Role::TextInput, "Where").click();
        h.run();
        h.event(egui::Event::Text(typed.into()));
        h.run();
        h.get_by_role_and_label(Role::TextInput, "Title").click();
        h.run();
        h.run();
        assert!(h.state().reports.where_refused.is_some(), "refused, and said");
        assert_eq!(h.state().session.project.reports[0].where_clause, "");
        assert_eq!(h.state().reports.where_clause, typed);
        h.state_mut().run("report.update", json!({"report": 0, "where": "pop_max > 5"})).unwrap();
        h.run();
        assert_eq!(h.state().reports.where_clause, "pop_max > 5");
        // The box holds a refused clause again; then another project is opened, whose report reads the same.
        h.state_mut().reports.where_clause = typed.into();
        h.state_mut().session.opened += 1;
        h.run();
        assert_eq!(h.state().reports.where_clause, "pop_max > 5");
        // Another report takes its place, under the same name.
        h.state_mut().run("report.update", json!({"report": 0, "where": ""})).unwrap();
        h.run();
        h.state_mut().reports.where_clause = typed.into();
        h.state_mut().run("report.remove", json!({"report": 0})).unwrap();
        h.state_mut().run("report.new", json!({"layer": "Cities"})).unwrap();
        h.run();
        assert_eq!(h.state().reports.where_clause, "");
    }

    #[test]
    fn a_refused_title_stays_in_the_box() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("report.new", json!({"layer": "Cities"})).unwrap();
        let saved = app.session.project.reports[0].title.clone();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(520.0, 900.0)).allow_missing_glyphs().build_ui_state(
            |ui, app: &mut RustGisApp| {
                let t = Tokens::get(ui.ctx());
                report(app, ui, &t);
            },
            app,
        );
        h.run();
        h.get_by_role_and_label(Role::TextInput, "Title").click();
        h.run();
        h.event(egui::Event::Text("x".repeat(501)));
        h.run();
        let typed = h.state().reports.title.clone();
        h.get_by_role_and_label(Role::TextInput, "Where").click();
        h.run();
        h.run();
        assert!(h.state().reports.title_refused.is_some(), "refused, and said");
        assert_eq!(h.state().session.project.reports[0].title, saved);
        assert_eq!(h.state().reports.title, typed);
        h.state_mut().run("report.update", json!({"report": 0, "title": "Big cities"})).unwrap();
        h.run();
        assert_eq!(h.state().reports.title, "Big cities");
    }

    /// An accepted clause is shown as the report keeps it, even when that is the clause it had; the
    /// box follows Undo and Redo; and a clause refused on one layer isn't shown for another.
    #[test]
    fn the_where_box_follows_what_the_report_keeps() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("report.new", json!({"layer": "Cities"})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(520.0, 900.0)).allow_missing_glyphs().build_ui_state(
            |ui, app: &mut RustGisApp| {
                let t = Tokens::get(ui.ctx());
                report(app, ui, &t);
            },
            app,
        );
        h.run();
        // Each typed in place of what the box holds, and left: what the box then shows.
        for (typed, shown) in [
            ("pop_max > 5", "pop_max > 5"),
            ("pop_es > 5", "pop_es > 5"),
            (" pop_max > 5 ", "pop_max > 5"),
            (" ", ""),
            ("pop_max > 6", "pop_max > 6"),
        ] {
            h.get_by_role_and_label(Role::TextInput, "Where").click();
            h.run();
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.run();
            h.event(egui::Event::Text(typed.into()));
            h.run();
            h.get_by_role_and_label(Role::TextInput, "Title").click();
            h.run();
            h.run();
            assert_eq!(h.state().reports.where_clause, shown, "{typed:?}");
        }
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        h.run();
        assert_eq!(h.state().reports.where_clause, "", "undone");
        h.state_mut().run("edit.redo", Value::Null).unwrap();
        h.run();
        assert_eq!(h.state().reports.where_clause, "pop_max > 6", "redone");
        h.state_mut().run("report.update", json!({"report": 0, "where": ""})).unwrap();
        h.run();
        h.state_mut().reports.where_clause = "pop_es > 5".into();
        h.state_mut().run("report.update", json!({"report": 0, "layer": "Countries"})).unwrap();
        h.run();
        assert_eq!(h.state().reports.where_clause, "", "another layer");
    }

    /// The refusal stays under its box while the box holds what was refused, whatever else in the
    /// pane works meanwhile (#6230).
    #[test]
    fn the_refusal_stays_with_the_box() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("report.new", json!({"layer": "Cities"})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(520.0, 900.0)).allow_missing_glyphs().build_ui_state(
            |ui, app: &mut RustGisApp| {
                let t = Tokens::get(ui.ctx());
                report(app, ui, &t);
            },
            app,
        );
        h.run();
        for (name, typed) in [("Where", "pop_es > 5".to_string()), ("Title", "x".repeat(501))] {
            h.get_by_role_and_label(Role::TextInput, name).click();
            h.run();
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.run();
            h.event(egui::Event::Text(typed));
            h.run();
            h.key_press(egui::Key::Enter);
            h.run();
        }
        // Each refusal as the pane says it.
        let mut why = |p: Value| {
            let why = h.state_mut().run("report.update", p).unwrap_err();
            crate::diagnosticlog::plain_cause(&why).unwrap_or(why)
        };
        let clause = why(json!({"report": 0, "where": "pop_es > 5"}));
        let title = why(json!({"report": 0, "title": "x".repeat(501)}));
        h.get_by_label("Selected records only").click();
        h.run();
        assert!(h.state().session.project.reports[0].selected_only, "another change works");
        assert!(h.query_by_label_contains(&clause).is_some(), "{clause}");
        assert!(h.query_by_label_contains(&title).is_some(), "{title}");
        // Something else in the box: the refusal was not of that.
        h.state_mut().reports.where_clause = "pop_max > 5".into();
        h.run();
        assert!(h.query_by_label_contains(&clause).is_none());
        // The box filled anew, for another layer: what was refused of the one before is forgotten,
        // even once the same clause is typed again.
        h.state_mut().run("report.update", json!({"report": 0, "layer": "Countries"})).unwrap();
        h.run();
        h.state_mut().reports.where_clause = "pop_es > 5".into();
        h.run();
        assert!(h.query_by_label_contains(&clause).is_none(), "{clause}");
    }

    /// Tab from a refused box goes to the next box, not to the refusal that appears between them.
    #[test]
    fn tab_from_a_refused_box_reaches_the_next() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("report.new", json!({"layer": "Cities"})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(520.0, 900.0)).allow_missing_glyphs().build_ui_state(
            |ui, app: &mut RustGisApp| {
                let t = Tokens::get(ui.ctx());
                report(app, ui, &t);
            },
            app,
        );
        h.run();
        h.get_by_role_and_label(Role::TextInput, "Title").click();
        h.run();
        h.event(egui::Event::Text("x".repeat(501)));
        h.run();
        h.key_press(egui::Key::Tab);
        h.run();
        assert!(h.query_by_label("Technical details").is_some(), "refused, and said");
        assert!(h.get_by_role_and_label(Role::TextInput, "Where").is_focused());
        h.event(egui::Event::Text("pop_es > 5".into()));
        h.run();
        assert_eq!(h.state().reports.where_clause, "pop_es > 5");
        h.key_press(egui::Key::Tab);
        h.run();
        assert_eq!(h.query_all_by_label("Technical details").count(), 2, "both refused, and said");
        assert!(h.get_by_label("Selected records only").is_focused());
    }

    /// The pane alone, on a report of Cities, its preview drawn off the frame; the first drawing
    /// waits for what is sent.
    fn held_pane() -> (egui_kittest::Harness<'static, RustGisApp>, mpsc::Sender<()>) {
        held_pane_with(|_| {})
    }

    /// [`held_pane`], the report changed by `set_up` before the pane is shown.
    fn held_pane_with(set_up: impl FnOnce(&mut RustGisApp)) -> (egui_kittest::Harness<'static, RustGisApp>, mpsc::Sender<()>) {
        let mut app = RustGisApp::with_sample();
        app.run("report.new", json!({"layer": "Cities"})).unwrap();
        set_up(&mut app);
        app.reads_off_frame = true;
        let (go, hold) = mpsc::channel();
        app.reports.hold = Some(hold);
        let pane = |ui: &mut Ui, app: &mut RustGisApp| {
            let t = Tokens::get(ui.ctx());
            if app.ui.right != Some(crate::RightPane::History) {
                report(app, ui, &t);
            }
            release(app, ui.ctx());
        };
        let h = egui_kittest::Harness::builder().with_size(vec2(520.0, 1600.0)).allow_missing_glyphs().build_ui_state(pane, app);
        (h, go)
    }

    /// Steps until no page is being drawn.
    fn settle(h: &mut egui_kittest::Harness<'static, RustGisApp>) {
        let started = std::time::Instant::now();
        loop {
            h.step();
            if h.state().reports.drawing.is_none() {
                break;
            }
            assert!(started.elapsed().as_secs() < 60, "the drawing ends");
            std::thread::yield_now();
        }
        h.step();
    }

    /// The preview is built and drawn off the frame (#4605): the pane goes on, saying the page is
    /// still loading, and shows it once it is drawn, the same page the browser's draws in place.
    #[test]
    fn the_preview_is_drawn_off_the_frame() {
        use egui_kittest::kittest::Queryable;
        let (mut h, go) = held_pane();
        h.step();
        h.step();
        assert!(h.state().reports.preview.is_none(), "the pane drew a frame without waiting for the page");
        h.get_by_label("Page still loading");
        go.send(()).unwrap();
        settle(&mut h);
        assert!(h.query_by_label("Page still loading").is_none());
        let total = h.state().reports.preview.as_ref().expect("drawn").pages;
        h.get_by_label(&format!("Page 1 of {total}"));
        let app = h.state_mut();
        let here = rustgis_engine::cmd::report::preview(&mut app.session, 0, 0, None).unwrap();
        let there = rustgis_engine::cmd::report::preview_work(&app.session, 0, 0, None)().0.unwrap();
        assert_eq!((here.built.1.len(), here.pixmap.data()), (total, there.pixmap.data()));
    }

    /// Holds the next drawing until what is returned is sent to.
    fn hold_next(h: &mut egui_kittest::Harness<'static, RustGisApp>) -> mpsc::Sender<()> {
        let (go, hold) = mpsc::channel();
        h.state_mut().reports.hold = Some(hold);
        go
    }

    /// Steps until the page shown is another than `before`'s.
    fn until_shown_after(h: &mut egui_kittest::Harness<'static, RustGisApp>, before: &str) {
        let started = std::time::Instant::now();
        while h.state().reports.preview.as_ref().is_none_or(|p| p.key == before) {
            assert!(started.elapsed().as_secs() < 60, "a page lands");
            std::thread::yield_now();
            h.step();
        }
    }

    /// What is below the preview keeps its place while a page is drawn, and a title being typed as
    /// the page lands is kept, and saved when the box is left.
    #[test]
    fn a_page_landing_leaves_the_pane_and_what_is_typed_alone() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let (mut h, go) = held_pane();
        let title = |h: &egui_kittest::Harness<'static, RustGisApp>| h.get_by_role_and_label(Role::TextInput, "Title").rect();
        h.step();
        h.step();
        let first = title(&h);
        go.send(()).unwrap();
        settle(&mut h);
        let at = title(&h);
        // Within a point: the page drawn is whole pixels.
        assert!((first.top() - at.top()).abs() <= 1.0, "the first page lands in the room kept for it: {first} {at}");
        let go = hold_next(&mut h);
        h.state_mut().run("report.update", json!({"report": 0, "where": "pop_max > 1000000"})).unwrap();
        h.step();
        h.step();
        h.get_by_label("Page still loading");
        assert_eq!(title(&h), at, "the boxes stay where they are while it is drawn");
        h.get_by_role_and_label(Role::TextInput, "Title").click();
        h.step();
        h.step();
        h.event(egui::Event::Text("Largest ".into()));
        h.step();
        let typed = h.state().reports.title.clone();
        assert!(typed.contains("Largest "), "{typed}");
        go.send(()).unwrap();
        settle(&mut h);
        assert_eq!((h.state().reports.title.clone(), title(&h)), (typed.clone(), at));
        h.get_by_role_and_label(Role::TextInput, "Where").click();
        settle(&mut h);
        settle(&mut h);
        assert_eq!(h.state().session.project.reports[0].title, typed);
    }

    /// A portrait report that starts with a landscape layout: what is below the preview keeps its
    /// place as that page lands too (#6194).
    #[test]
    fn a_first_layout_page_lands_in_the_room_kept_for_it() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let (mut h, go) = held_pane_with(|app| {
            app.run("layout.new", json!({"name": "Wide", "template": "blank", "orientation": "landscape"})).unwrap();
            app.run("report.existingTemplate", json!({"report": 0, "layout": "Wide", "end": false})).unwrap();
            let p = &app.session.project;
            assert!(p.layouts[0].width > p.layouts[0].height && p.reports[0].width < p.reports[0].height);
        });
        let title = |h: &egui_kittest::Harness<'static, RustGisApp>| h.get_by_role_and_label(Role::TextInput, "Title").rect();
        h.step();
        h.step();
        h.get_by_label("Page still loading");
        let before = title(&h);
        go.send(()).unwrap();
        settle(&mut h);
        assert!(h.state().reports.preview.is_some());
        let at = title(&h);
        // Within a point: the page drawn is whole pixels.
        assert!((before.top() - at.top()).abs() <= 1.0, "{before} {at}");
    }

    /// A project that changes while a page is drawn: that page is shown as the page before, and the
    /// project's as it is now is drawn after it.
    #[test]
    fn a_change_while_it_is_drawn_draws_the_page_again() {
        let (mut h, go) = held_pane();
        go.send(()).unwrap();
        settle(&mut h);
        let first = h.state().reports.preview.as_ref().expect("drawn").key.clone();
        let go = hold_next(&mut h);
        h.state_mut().run("report.update", json!({"report": 0, "title": "One"})).unwrap();
        h.step();
        h.state_mut().run("report.update", json!({"report": 0, "title": "Two"})).unwrap();
        h.step();
        let app = h.state();
        assert_eq!(app.reports.preview.as_ref().map(|p| p.key.clone()), Some(first.clone()), "the page before stays");
        assert!(!app.reports.drawing.as_ref().expect("being drawn").stop.load(Ordering::Relaxed));
        let then = hold_next(&mut h);
        go.send(()).unwrap();
        until_shown_after(&mut h, &first);
        let title = |h: &egui_kittest::Harness<'static, RustGisApp>| h.state().reports.built.as_ref().map(|(_, b)| b.0.title.clone());
        assert_eq!(title(&h).as_deref(), Some("One"), "it advances while the project changes");
        assert!(h.state().reports.drawing.is_some(), "and the page is drawn again");
        then.send(()).unwrap();
        settle(&mut h);
        assert_eq!(title(&h).as_deref(), Some("Two"));
        let app = h.state();
        assert_eq!(app.reports.preview.as_ref().map(|p| p.key.clone()), Some(key(app, 0)));
    }

    /// Another page asked for stops the drawing, and a report deleted takes its page with it,
    /// though another has its number now.
    #[test]
    fn another_page_or_report_isnt_shown_the_old_page() {
        let (mut h, go) = held_pane();
        h.step();
        let stop = h.state().reports.drawing.as_ref().expect("being drawn").stop.clone();
        h.state_mut().reports.page = 1;
        h.step();
        assert!(stop.load(Ordering::Relaxed), "told to stop");
        go.send(()).unwrap();
        settle(&mut h);
        assert!(h.state().reports.preview.is_some());
        let app = h.state_mut();
        let name = app.session.project.reports[0].name.clone();
        app.run("report.remove", json!({"report": 0})).unwrap();
        app.run("report.new", json!({"layer": "Cities", "name": name})).unwrap();
        assert_eq!(app.session.project.reports.iter().map(|r| &r.name).collect::<Vec<_>>(), [&name]);
        let go = hold_next(&mut h);
        h.step();
        assert!(h.state().reports.preview.is_none(), "the page of the report deleted");
        go.send(()).unwrap();
        settle(&mut h);
        assert!(h.state().reports.preview.is_some());
    }

    /// Low memory lets the built report go: the page shown stays, nothing is drawn for it, and the
    /// next page builds the report again.
    #[test]
    fn low_memory_lets_the_built_report_go() {
        let (mut h, go) = held_pane();
        go.send(()).unwrap();
        settle(&mut h);
        assert!(h.state().reports.built.is_some());
        h.state_mut().reports.release_memory();
        h.step();
        let reports = &h.state().reports;
        assert!(reports.built.is_none() && reports.preview.is_some() && reports.drawing.is_none());
        h.state_mut().reports.page = 1;
        settle(&mut h);
        let app = h.state();
        assert!(app.reports.built.is_some());
        assert_eq!(app.reports.preview.as_ref().map(|p| p.key.clone()), Some(key(app, 0)));
        // While a page is drawn, whether it builds the report or was given it: its page is shown, and
        // the report it held isn't kept.
        for page in [0, 1] {
            let go = hold_next(&mut h);
            h.state_mut().reports.page = page;
            h.step();
            assert!(h.state().reports.drawing.is_some());
            h.state_mut().reports.release_memory();
            go.send(()).unwrap();
            settle(&mut h);
            let app = h.state();
            assert!(app.reports.built.is_none() && app.reports.drawing.is_none());
            assert_eq!(app.reports.preview.as_ref().map(|p| p.key.clone()), Some(key(app, 0)));
        }
    }

    /// The pane closed while a page is drawn stops the drawing and lets its copy go; opened again,
    /// it draws the page.
    #[test]
    fn closing_the_pane_stops_the_drawing() {
        let (mut h, go) = held_pane();
        h.step();
        let stop = h.state().reports.drawing.as_ref().expect("being drawn").stop.clone();
        h.state_mut().ui.right = Some(crate::RightPane::History);
        h.step();
        assert!(stop.load(Ordering::Relaxed));
        go.send(()).unwrap();
        settle(&mut h);
        assert!(h.state().reports.preview.is_none(), "a page nobody sees isn't shown");
        h.state_mut().ui.right = None;
        settle(&mut h);
        assert!(h.state().reports.preview.is_some());
    }

    /// A report that can't be built says why, drawn off the frame as in place, and isn't tried
    /// again until something changes.
    #[test]
    fn a_report_that_cant_be_built_says_why() {
        let (mut h, go) = held_pane();
        let session = &mut h.state_mut().session;
        session.project.reports[0].layer = "Gone".into();
        session.revision += 1;
        go.send(()).unwrap();
        settle(&mut h);
        let app = h.state_mut();
        let here = rustgis_engine::cmd::report::preview(&mut app.session, 0, 0, None).err().expect("no such layer");
        assert_eq!(app.reports.failed.as_ref().map(|(_, e)| e.clone()), Some(here));
        h.step();
        assert!(h.state().reports.drawing.is_none(), "not drawn again");
    }
}
