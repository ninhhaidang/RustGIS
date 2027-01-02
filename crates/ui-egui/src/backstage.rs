//! The Project backstage: start a project (blank or from the sample), open, save and export.

use egui::{Align2, CornerRadius, Rect, Sense, Stroke, Ui, pos2, vec2};
use serde_json::{Value, json};

use crate::chrome::header_layout;
use crate::theme::{BRAND, Tokens, regular, semibold};
use crate::{RustGisApp, TitlebarMetrics, icons};

/// The preference holding the Recent Projects list, one path a line, newest first.
pub(crate) const RECENT_PREF: &str = "recent_projects";
/// How many projects Recent Projects keeps.
const RECENT_MAX: usize = 10;
/// The longest path Recent Projects keeps, in bytes: a longer line of a damaged preference isn't
/// one, and isn't laid out every frame.
const RECENT_PATH_MAX: usize = 4096;

const PAGES: [(&str, &str, &str); 6] = [
    ("open", "Start", "logo"),
    ("new", "New", "new"),
    ("openfile", "Open", "open"),
    ("save", "Save", "save"),
    ("saveas", "Save As", "save_as"),
    ("about", "About", "about"),
];

/// Space above the navigation. In a unified title bar the window buttons float over the top-left
/// corner (there is no header here to clear them), so the Back control starts below the bar.
fn nav_top_pad(titlebar: Option<TitlebarMetrics>) -> f32 {
    titlebar.map_or(16.0, |m| header_layout(Some(m)).height)
}

pub fn show(app: &mut RustGisApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    let top = nav_top_pad(app.ui.titlebar).round() as i8;
    egui::Panel::left("backstage_nav")
        .exact_size(210.0)
        .frame(egui::Frame::NONE.fill(BRAND).inner_margin(egui::Margin { left: 0, right: 0, top, bottom: 16 }))
        .show(ui, |ui| {
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
            icons::paint(
                ui.painter(),
                Rect::from_center_size(pos2(r.min.x + 30.0, r.center().y), vec2(22.0, 22.0)),
                "back",
                egui::Color32::WHITE,
                egui::Color32::WHITE,
            );
            if resp.on_hover_text(tl!("Back to the map")).clicked() {
                app.ui.backstage = false;
            }
            ui.add_space(12.0);
            for (id, label, icon) in PAGES {
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
                let sel = app.ui.backstage_page == id;
                if sel {
                    ui.painter().rect_filled(r, 0.0, egui::Color32::from_white_alpha(46));
                } else if resp.hovered() {
                    ui.painter().rect_filled(r, 0.0, egui::Color32::from_white_alpha(22));
                }
                if icon != "logo" {
                    icons::paint(
                        ui.painter(),
                        Rect::from_center_size(pos2(r.min.x + 30.0, r.center().y), vec2(18.0, 18.0)),
                        icon,
                        egui::Color32::WHITE,
                        egui::Color32::from_rgb(0xFF, 0xD3, 0x6E),
                    );
                }
                ui.painter().text(
                    pos2(r.min.x + 50.0, r.center().y),
                    Align2::LEFT_CENTER,
                    crate::i18n::t(label),
                    if sel { semibold(14.0) } else { regular(14.0) },
                    egui::Color32::WHITE,
                );
                if resp.clicked() {
                    match id {
                        "openfile" => {
                            let _ = app.run("ui.open", Value::Null);
                        }
                        "save" => {
                            if app.run("ui.save", Value::Null).is_ok() {
                                app.ui.backstage = false;
                            }
                        }
                        "saveas" => {
                            if app.run("ui.saveAs", Value::Null).is_ok() {
                                app.ui.backstage = false;
                            }
                        }
                        _ => app.ui.backstage_page = id,
                    }
                }
            }
        });
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t.ribbon).inner_margin(egui::Margin::symmetric(48, 36))).show(ui, |ui| {
        egui::ScrollArea::vertical().show(ui, |ui| match app.ui.backstage_page {
            "about" => about(ui, &t),
            _ => start(app, ui, &t),
        });
    });
}

/// Draws the project start choices; import cards dispatch commands without replacing the project.
fn start(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(44.0, 44.0), Sense::hover());
        app.paint_logo(ui, r);
        ui.add_space(6.0);
        ui.label(egui::RichText::new(tl!("Welcome to RustGIS")).font(semibold(26.0)));
    });
    ui.label(egui::RichText::new(tl!("Create a new project or start from the World Atlas sample.")).color(t.text_dim));
    ui.add_space(24.0);
    ui.label(egui::RichText::new(tl!("New Project")).font(semibold(15.0)));
    ui.add_space(8.0);
    // The cards wrap to another row where the window is narrow.
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(18.0, 18.0);
        if card(ui, t, "Map", "A blank map with a basemap", "new_map") {
            let _ = app.run_by_user("project.new", Value::Null);
            if !crate::saveprompt::waiting(app) {
                app.ui.backstage = false;
                app.map.invalidate();
            }
        }
        if card(ui, t, "World Atlas", "Countries, cities, rivers and lakes", "basemap") {
            let _ = app.run_by_user("project.sample", Value::Null);
            if !crate::saveprompt::waiting(app) {
                app.ui.backstage = false;
                app.map.invalidate();
            }
        }
        if card(ui, t, "Open…", "Open a .rgis project", "open") {
            let _ = app.run("ui.open", Value::Null);
        }
        if card(ui, t, "GeoLibre Project…", "A .geolibre project as a map", "project_globe") {
            let _ = app.run("ui.openItem", json!({"kind": "geolibreProject"}));
            app.ui.backstage = false;
        }
        if card(ui, t, "ArcGIS Pro Layers…", "A .lyrx or .mapx file as a map", "project_layers") {
            let _ = app.run("ui.openItem", json!({"kind": "arcgisProject"}));
            app.ui.backstage = false;
        }
        if card(ui, t, "QGIS Project…", "A .qgs or .qgz project as a map", "project_layers") {
            let _ = app.run("ui.openItem", json!({"kind": "qgisProject"}));
            app.ui.backstage = false;
        }
    });
    if app.opens_files() {
        ui.add_space(28.0);
        recent_projects(app, ui, t);
    }
    ui.add_space(28.0);
    ui.label(egui::RichText::new(tl!("Current Project")).font(semibold(15.0)));
    ui.add_space(6.0);
    egui::Grid::new("proj_info").num_columns(2).spacing(vec2(16.0, 6.0)).show(ui, |ui| {
        ui.label(egui::RichText::new(tl!("Name")).color(t.text_dim));
        ui.label(crate::i18n::shaped(&app.session.project.name));
        ui.end_row();
        ui.label(egui::RichText::new(tl!("Location")).color(t.text_dim));
        ui.label(app.session.path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| tl!("Not saved yet").into()));
        ui.end_row();
        ui.label(egui::RichText::new(tl!("Maps")).color(t.text_dim));
        ui.label(app.session.project.maps.len().to_string());
        ui.end_row();
        ui.label(egui::RichText::new(tl!("Layers")).color(t.text_dim));
        ui.label(app.session.project.maps.iter().map(|m| m.layers.len()).sum::<usize>().to_string());
        ui.end_row();
        ui.label(egui::RichText::new(tl!("Coordinate system")).color(t.text_dim));
        ui.label(app.session.project.coordinate_system.map_or_else(|| tl!("None").to_string(), |c| c.label()));
        ui.end_row();
    });
    ui.add_space(6.0);
    if ui.button(tl!("Project Properties…")).clicked() {
        let _ = app.run("ui.dialog", json!({"name": "projectProperties"}));
        app.ui.backstage = false;
    }
}

/// Puts project file `path` first in `recent`, once, keeping [`RECENT_MAX`]; whether the list
/// changed. Anything but a project file is ignored, and so is a path with a line break, which the
/// line-based preference couldn't hold.
pub(crate) fn remember_project(recent: &mut Vec<String>, path: &str) -> bool {
    if path.contains(['\n', '\r']) {
        return false;
    }
    let path = path.trim();
    if path.len() > RECENT_PATH_MAX || !rustgis_engine::project::is_project_file(path) || recent.first().is_some_and(|p| p == path) {
        return false;
    }
    recent.retain(|p| p != path);
    recent.insert(0, path.to_string());
    recent.truncate(RECENT_MAX);
    true
}

/// The Recent Projects list from its preference: project files only, each once, at most
/// [`RECENT_MAX`], so the list stays small whatever the preference holds ([`projects_unread`] has the
/// rest). Nothing here is opened without the file being checked when it is clicked.
pub(crate) fn projects_from_pref(value: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in value.lines().map(str::trim) {
        if out.len() < RECENT_MAX
            && line.len() <= RECENT_PATH_MAX
            && rustgis_engine::project::is_project_file(line)
            && !out.iter().any(|p| p == line)
        {
            out.push(line.to_string());
        }
    }
    out
}

/// The lines of the Recent Projects preference that aren't in `kept`, as they are: a newer RustGIS may
/// list more projects, or files this version doesn't know. They are saved again after the list.
pub(crate) fn projects_unread(value: &str, kept: &[String]) -> Vec<String> {
    let lines = value.lines().filter(|line| !line.trim().is_empty());
    lines.filter(|line| !kept.iter().any(|p| p == line.trim())).map(str::to_string).collect()
}

/// Project › Start › Recent Projects (desktop): the projects last opened or saved, newest first,
/// each to open or remove.
fn recent_projects(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    ui.label(egui::RichText::new(tl!("Recent Projects")).font(semibold(15.0)));
    ui.add_space(6.0);
    if app.ui.recent_projects.is_empty() {
        ui.label(egui::RichText::new(tl!("No project opened or saved yet")).color(t.text_dim));
        return;
    }
    let (mut open, mut remove) = (None, None);
    ui.scope(|ui| {
        // As tall as Remove and the text in any theme. The rows take the space between them, so none of it is dead.
        let button = ui.text_style_height(&egui::TextStyle::Button) + 2.0 * ui.spacing().button_padding.y;
        let text = ui.text_style_height(&egui::TextStyle::Body).max(ui.fonts_mut(|f| f.row_height(&semibold(13.0))));
        let height = button.max(text).max(ui.spacing().interact_size.y) + ui.spacing().item_spacing.y;
        ui.spacing_mut().item_spacing.y = 0.0;
        for path in &app.ui.recent_projects {
            match recent_project_row(ui, t, path, height) {
                Some(RecentClick::Open) => open = Some(path.clone()),
                Some(RecentClick::Remove) => remove = Some(path.clone()),
                None => {}
            }
        }
    });
    if let Some(path) = remove {
        app.forget_recent_project(&path);
    }
    if let Some(path) = open {
        app.open_recent_project(&path);
    }
}

/// What a click on a Recent Projects row asks for.
enum RecentClick {
    Open,
    Remove,
}

/// A row of Recent Projects, `height` tall: a click anywhere but on Remove opens the project. The
/// row highlights as the app's other rows do, and has an outline while it has the keyboard focus.
fn recent_project_row(ui: &mut Ui, t: &Tokens, path: &str, height: f32) -> Option<RecentClick> {
    let p = std::path::Path::new(path);
    let name = p.file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned());
    let folder = p.parent().map(|d| d.display().to_string()).unwrap_or_default();
    let under = ui.painter().add(egui::Shape::Noop);
    // Right to left, so a long folder is cut short rather than pushing Remove away.
    let layout = egui::Layout::right_to_left(egui::Align::Center);
    ui.allocate_ui_with_layout(vec2(ui.available_width(), height), layout, |ui| {
        // The row reaches Remove, and its text stops `gap` short of it.
        let gap = ui.spacing().item_spacing.x;
        ui.spacing_mut().item_spacing.x = 0.0;
        let button = ui.button(tl!("Remove")).on_hover_text(tl!("Remove from Recent Projects"));
        // Named by its project, so a screen reader tells the rows apart.
        let named = crate::i18n::fmt("Remove {name} from Recent Projects", &[("name", &name)]);
        button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, named.clone()));
        // Beside Remove, not under it: the two never compete for a click.
        let (rect, row) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
        row.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &name));
        ui.ctx().accesskit_node_builder(row.id, |node| node.set_description(folder.as_str()));
        let room = rect.with_max_x((rect.right() - gap).max(rect.left()));
        let mut texts = ui.new_child(egui::UiBuilder::new().max_rect(room).layout(egui::Layout::left_to_right(egui::Align::Center)));
        texts.spacing_mut().item_spacing.x = gap;
        // A name that takes the whole row leaves the folder's "…" past its end, on Remove.
        texts.set_clip_rect(room.intersect(ui.clip_rect()));
        let mut cut = false;
        for text in [egui::RichText::new(&name).font(semibold(13.0)), egui::RichText::new(&folder).color(t.text_dim)] {
            let (pos, galley, _) = egui::Label::new(text).truncate().selectable(false).layout_in_ui(&mut texts);
            // One letter isn't shortened to "…", only clipped.
            cut |= galley.elided || pos.x + galley.size().x > room.right() + 0.5;
            texts.painter().galley(pos, galley, t.text);
        }
        // The highlight goes under Remove too, and past the text, which stays in line with the headings.
        let focused = row.has_focus();
        if let Some(fill) = crate::widgets::row_fill(ui.is_enabled(), &row, t).or(focused.then_some(t.hover)) {
            let all = rect.union(button.rect).expand2(vec2(8.0, -1.0));
            let outline = if focused { Stroke::new(1.0, t.accent) } else { Stroke::NONE };
            ui.painter().set(under, egui::epaint::RectShape::new(all, CornerRadius::same(5), fill, outline, egui::StrokeKind::Inside));
        }
        // The whole path, where the row has no room for it.
        let row = if cut { row.on_hover_text(path) } else { row };
        if button.clicked() {
            Some(RecentClick::Remove)
        } else if row.clicked() {
            Some(RecentClick::Open)
        } else {
            None
        }
    })
    .inner
}

impl RustGisApp {
    /// Opens a project from Recent Projects, through the save prompt like Open. One that has gone
    /// says so and leaves the list ([`Self::forget_if_gone`]). The file is looked at only now, not
    /// as the list is drawn.
    fn open_recent_project(&mut self, path: &str) {
        if self.forget_if_gone(path) {
            return;
        }
        let opened = self.run_by_user("project.open", json!({"path": path}));
        // Asking to save first: the Start page stays until the answer, so Cancel goes back to it.
        if opened.is_ok() && !crate::saveprompt::waiting(self) {
            self.ui.backstage = false;
            self.map.invalidate();
        }
    }

    /// Whether `path`, in Recent Projects, is gone: then it says so and takes it off the list. Only
    /// "not found" counts: a file that can't be read (no permission, a drive that fails) is left to
    /// the open, which says why, and stays listed.
    pub(crate) fn forget_if_gone(&mut self, path: &str) -> bool {
        let gone = || matches!(std::fs::metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound);
        if !self.ui.recent_projects.iter().any(|p| p == path) || !gone() {
            return false;
        }
        let text = crate::i18n::fmt("{path} is no longer there, so it was taken off Recent Projects.", &[("path", path)]);
        self.session.notify(text, true);
        self.forget_recent_project(path);
        true
    }

    /// Takes `path` off Recent Projects and keeps the list.
    fn forget_recent_project(&mut self, path: &str) {
        self.ui.recent_projects.retain(|p| p != path);
        self.save_recent_projects();
    }

    /// Keeps Recent Projects with the preferences, as Last Project is; an embedded app keeps
    /// them only in memory. The lines this version can't use follow as they were, but for a project
    /// that is in the list now.
    pub(crate) fn save_recent_projects(&mut self) {
        let recent = &self.ui.recent_projects;
        self.ui.recent_projects_unread.retain(|line| !recent.iter().any(|p| p == line.trim()));
        let lines: Vec<&str> = recent.iter().chain(&self.ui.recent_projects_unread).map(String::as_str).collect();
        self.save_start_list(RECENT_PREF, &lines.join("\n"));
    }
}

/// A project choice whose visible title is also its accessible button name.
fn card(ui: &mut Ui, t: &Tokens, title: &str, sub: &str, icon: &str) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(200.0, 160.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), tl!(title)));
    ui.painter().rect_filled(r, CornerRadius::same(10), if resp.hovered() { t.hover } else { t.pane });
    ui.painter().rect_stroke(
        r,
        CornerRadius::same(10),
        Stroke::new(if resp.hovered() { 1.5 } else { 1.0 }, if resp.hovered() { t.accent } else { t.border }),
        egui::StrokeKind::Inside,
    );
    let thumb = Rect::from_min_size(r.min + vec2(12.0, 12.0), vec2(176.0, 86.0));
    ui.painter().rect_filled(thumb, CornerRadius::same(6), t.canvas);
    icons::paint(ui.painter(), Rect::from_center_size(thumb.center(), vec2(48.0, 48.0)), icon, t.icon, t.accent);
    // Within the card: the title on one line, the line under it on two, cut short past that.
    let fit = |text: &str, font: egui::FontId, color, rows: usize| {
        let mut job = egui::text::LayoutJob::simple(text.to_string(), font, color, r.width() - 28.0);
        job.wrap.max_rows = rows;
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let title = fit(tl!(title), semibold(13.5), t.text, 1);
    let below = pos2(r.min.x + 14.0, r.min.y + 116.0 - title.size().y / 2.0);
    ui.painter().galley(below, title.clone(), t.text);
    ui.painter().galley(below + vec2(0.0, title.size().y + 3.0), fit(tl!(sub), regular(11.5), t.text_dim, 2), t.text_dim);
    resp.clicked()
}

fn about(ui: &mut Ui, t: &Tokens) {
    ui.label(egui::RichText::new(tl!("About RustGIS")).font(semibold(24.0)));
    ui.add_space(8.0);
    ui.label(crate::i18n::fmt("Version {version}", &[("version", env!("CARGO_PKG_VERSION"))]));
    ui.add_space(8.0);
    crate::i18n::paragraph(
        ui,
        "RustGIS is a free and open-source GIS written in pure Rust. It runs on the desktop and in the browser, and every action is a command you can also run from the command line.",
        regular(12.5),
        t.text,
    );
    ui.add_space(4.0);
    crate::chrome::project_links(ui);
    ui.add_space(8.0);
    crate::i18n::paragraph(
        ui,
        "Sample data © Natural Earth (public domain). RustGIS is licensed under Apache-2.0.",
        regular(12.5),
        t.text_dim,
    );
    crate::chrome::licence_links(ui);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_projects_go_first_without_repeats_and_stop_at_ten() {
        let mut recent = Vec::new();
        for name in 'a'..='l' {
            assert!(remember_project(&mut recent, &format!("/p/{name}.rgis")));
        }
        assert_eq!(recent.len(), 10);
        assert_eq!((recent[0].as_str(), recent[9].as_str()), ("/p/l.rgis", "/p/c.rgis"), "the two oldest are gone");
        assert!(remember_project(&mut recent, "/p/f.rgis"));
        assert_eq!((recent[0].as_str(), recent[1].as_str(), recent.len()), ("/p/f.rgis", "/p/l.rgis", 10), "moved, not repeated");
        assert!(!remember_project(&mut recent, "/p/f.rgis"), "already first");
        let kept = recent.clone();
        for ignored in ["/p/notes.txt", "", "   ", "/p/x.rgis\n/p/y.rgis", "/p/x.rgis\r"] {
            assert!(!remember_project(&mut recent, ignored), "{ignored:?}");
        }
        assert_eq!(recent, kept);
        assert!(remember_project(&mut recent, "/p/old.RGIS") && remember_project(&mut recent, "/p/older.rgisx"));
    }

    #[test]
    fn recent_projects_are_read_leniently() {
        assert_eq!(projects_from_pref("a.rgis\n\n  b.rgis  \nnotes.txt\na.rgis"), ["a.rgis", "b.rgis"]);
        assert!(projects_from_pref("").is_empty());
        let huge: String = (0..100_000).map(|i| format!("/p/{i}.rgis\n")).collect();
        assert_eq!(projects_from_pref(&huge).len(), 10);
        let long = format!("/p/{}.rgis", "x".repeat(5000));
        assert!(projects_from_pref(&format!("{long}\n/p/a.rgis")) == ["/p/a.rgis"], "a line past 4096 bytes isn't a path");
        assert!(!remember_project(&mut Vec::new(), &long));
    }

    #[test]
    fn the_nav_clears_the_window_buttons_only_in_a_unified_title_bar() {
        assert_eq!(nav_top_pad(None), 16.0);
        let short = TitlebarMetrics { height: 28.0, ..TitlebarMetrics::FALLBACK };
        assert_eq!(nav_top_pad(Some(short)), 34.0, "never less than the header height");
        let tall = TitlebarMetrics { height: 44.0, ..TitlebarMetrics::FALLBACK };
        assert_eq!(nav_top_pad(Some(tall)), 44.0);
    }
}
