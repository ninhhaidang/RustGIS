//! Docked panes: Layers and Browser on the left; Geoprocessing, Symbology, History and the rest
//! on the right.

use crate::points::Unit;
use std::collections::HashMap;

use egui::{Align2, CornerRadius, Rect, Sense, Stroke, Ui, pos2, vec2};
use rustgis_engine::Session;
use rustgis_engine::analysis::{ParamKind, tools};
use rustgis_engine::cmd::group::can_indent;
use rustgis_engine::cmd::layer::hidden_fill_opacity;
use rustgis_engine::data::GeometryType;
use rustgis_engine::map::effects::{HeatMap, bin_colour, heat_colour};
use rustgis_engine::map::fills::FillLayer;
use rustgis_engine::map::raster::RasterStops;
use rustgis_engine::map::raster::{Flats, GENERALIZE_MAX, Normalizer, RasterLegend, RasterStyle, ReliefTones, Rock, relief_ambient};
use rustgis_engine::map::symbology::{
    ArrowHalf, ArrowHeads, ClassRef, ClassStyle, Dash, LegendEntry, LineArrow, LineCap, LineGradient, LineJoin, LineMark, LineMarkers,
    LineStroke, MAX_LABEL, MAX_LINE_MARKER_SIZE, MAX_MARKER_INTERVAL, MAX_STROKE_OFFSET, MAX_STROKE_WIDTH, MAX_STROKES, MAX_UNIQUE,
    MAX_UNIQUE_CLASSES, MIN_MARKER_INTERVAL, OPEN_ABOVE, OPEN_BELOW, OTHER_VALUES, Placements, fmt_num, normalize_label, one_line,
    range_label,
};
use rustgis_engine::map::tiles::{TileKind, TileLayer};
use rustgis_engine::map::{
    ClassMethod, Drawn, Glyph, Layer, MAX_GROUP_DEPTH, Map, Marker, Outline, Ramp, RampGroup, RasterDefaults, RasterRenderer, Renderer,
    Resampling, Stretch, Symbol,
};
use serde_json::{Value, json};

use crate::theme::{Tokens, c32, regular, rgba, semibold};
use crate::widgets::{Dragged, FilterOf};
use crate::{LayersView, LeftPane, RightPane, RustGisApp, icons};

/// The map's narrowest width beside a right pane dragged wide.
const MIN_MAP_WIDTH: f32 = 320.0;
/// How wide a right pane can always be dragged, as far as the window has room, even where that
/// leaves the map less than `MIN_MAP_WIDTH`.
const RIGHT_PANE_MAX: f32 = 640.0;

pub fn show(app: &mut RustGisApp, ui: &mut Ui) {
    // Before one is drawn, and so loads or asks its provider anything.
    crate::extensionsui::close_panes(app);
    let t = Tokens::get(ui.ctx());
    let frame = egui::Frame::NONE.fill(t.pane).inner_margin(egui::Margin::ZERO);
    app.ui.pane_rects = [None; 2];
    if let Some(left) = app.ui.left {
        let pane =
            egui::Panel::left("left_pane").resizable(true).default_size(270.0).size_range(200.0..=480.0).frame(frame).show(ui, |ui| {
                left_header(app, ui, left, &t);
                // The search box sits at the foot of every left pane, the app's lower-left corner.
                crate::searchbox::show(app, ui, &t);
                // As on the right: a row wider than the pane (a long folder path, a long favourite) is
                // clipped at its edge, never reported to the panel, which would widen to fit it (#353).
                let rect = ui.available_rect_before_wrap();
                let mut body = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(*ui.layout()));
                match left {
                    LeftPane::Contents => {
                        app.ui.in_use.drawn(crate::inuse::Pane::Layers, body.layer_id(), rect);
                        contents(app, &mut body, &t);
                    }
                    LeftPane::Catalog => catalog(app, &mut body, &t),
                    LeftPane::Sources => crate::sourcespane::show(app, &mut body, &t),
                }
                ui.advance_cursor_after_rect(rect);
            });
        app.ui.pane_rects[0] = Some(pane.response.rect);
    }
    // A point picked for the Time Series pane is taken only while that pane shows: with it
    // closed or another in view, the pick ends rather than waiting with a stale click.
    if app.ui.right != Some(RightPane::TimeSeries) && app.workflow.pick.as_ref().is_some_and(|p| p.purpose == "ts_point") {
        app.workflow.pick = None;
    }
    // So for the spectral profile's points and control points, which go on being picked until turned off.
    if app.ui.right != Some(RightPane::Workflows)
        && app
            .workflow
            .pick
            .as_ref()
            .is_some_and(|p| p.purpose == crate::spectralui::PURPOSE || p.purpose == crate::analysispane::GCP_PURPOSE)
    {
        app.workflow.pick = None;
    }
    // A failed renderer switch waits for a field only while the Symbology pane shows its layer.
    if app.ui.shows(RightPane::Symbology) {
        let _ = pending_symbology(app, ui.ctx());
    } else {
        clear_pending_symbology(ui.ctx());
    }
    // A pane in a window of its own isn't in the right pane too: put in view some other way, its
    // window comes forward instead.
    if let Some(right) = app.ui.right.filter(|r| app.ui.pane_out(*r)) {
        app.ui.right = app.ui.right_open.iter().copied().find(|p| !app.ui.pane_out(*p));
        app.ui.open_right(right);
    }
    // The pane in view always has its tab, however it was set.
    if let Some(right) = app.ui.right
        && !app.ui.right_open.contains(&right)
    {
        app.ui.right_open.push(right);
    }
    if let Some(right) = app.ui.right {
        // The pane can take all the room right of the left pane but the map's minimum, so a
        // notebook or a table can be read side by side with the map (#1056). Where that is less
        // than `RIGHT_PANE_MAX`, the pane keeps that much (as far as it fits), as it always could.
        let room = ui.available_width();
        let max = (room - MIN_MAP_WIDTH).max(RIGHT_PANE_MAX.min(room)).max(260.0);
        // The Web Data pane's searches and lists want room, and the Notebook opens on half of
        // it (at least 320 where the room allows), beside the map: each keeps its own width. Every
        // other pane shares one, so switching tabs among them never moves the pane's edge (#2416).
        let (id, width) = match right {
            RightPane::WebData => ("right_pane_web", 440.0),
            RightPane::Notebook => ("right_pane_notebook", (room / 2.0).max(320.0).min(max)),
            _ => ("right_pane", 320.0),
        };
        let pane = egui::Panel::right(id).resizable(true).default_size(width).size_range(260.0..=max).frame(frame).show(ui, |ui| {
            // The pane is as wide as the user made it. Content wider than that is clipped, never
            // reported to the panel: egui would keep the panel's edge where the content ends, off
            // the window, and give the map the room it no longer covers (#307).
            let rect = ui.available_rect_before_wrap();
            let mut body = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(*ui.layout()));
            right_pane(app, &mut body, right, &t);
            ui.advance_cursor_after_rect(rect);
        });
        app.ui.pane_rects[1] = Some(pane.response.rect);
    }
    finish_drags(app, ui);
}

/// Ends the colour and label-size drags whose pointer is let go. Here rather than in the Symbology
/// and Labeling panes, so a drag still finishes if the pane closes meanwhile; and after the panes,
/// so a change the picker reports as the pointer is let go joins the drag instead of running a
/// command of its own. A pane in a system window of its own calls this after it too (#4084): each
/// drag is ended with the input of the window it began in.
pub(crate) fn finish_drags(app: &mut RustGisApp, ui: &Ui) {
    finish_class_color_drag(app, ui);
    crate::labelpane::finish_color_drag(app, ui);
    crate::ribbon::finish_label_size_drag(app, ui);
}

/// Closes the pane that command `id` (a `ui.pane.*`) opens, on its side; false when `id` isn't a
/// pane command. `{"close": true}` means this for every pane command, whatever else it is given.
/// Only the open panes are looked through (closing one that isn't open does nothing), so a new
/// right pane needs nothing here.
pub(crate) fn close_pane_of(app: &mut RustGisApp, id: &str) -> bool {
    if !id.starts_with("ui.pane.") || id == "ui.pane.window" {
        return false;
    }
    // Details is the Layer Properties pane on its Source tab (#1803): closing it closes that pane.
    let id = if id == "ui.pane.details" { "ui.pane.layerProperties" } else { id };
    // In a window of its own: the window closes, and the pane with it.
    if let Some(pane) = crate::panewindow::PANES.iter().map(|(p, _)| *p).find(|p| right_title(*p).1 == id)
        && crate::panewindow::close(app, pane)
    {
        return true;
    }
    if let Some((pane, ..)) = LEFT_PANES.iter().find(|p| p.3 == id) {
        if app.ui.left == Some(*pane) {
            app.ui.left = None;
        }
    } else if let Some(pane) = app.ui.right_open.iter().copied().find(|p| right_title(*p).1 == id) {
        app.ui.close_right(pane);
    }
    true
}

/// A right pane's title (its tab) and the command that opens, shows or closes it.
pub(crate) fn right_title(pane: RightPane) -> (&'static str, &'static str) {
    match pane {
        RightPane::Geoprocessing => ("Tools", "ui.pane.geoprocessing"),
        RightPane::Symbology => ("Symbology", "ui.pane.symbology"),
        RightPane::History => ("History", "ui.pane.history"),
        RightPane::Editing => ("Editing", "ui.pane.editing"),
        RightPane::Annotation => ("Annotate", "ui.pane.annotation"),
        RightPane::Design => ("Data Design", "ui.pane.design"),
        RightPane::Workflows => ("Workflows", "ui.pane.workflows"),
        RightPane::Script => ("Script", "ui.pane.script"),
        RightPane::Tasks => ("Tasks", "ui.pane.tasks"),
        RightPane::Jobs => ("Workflow Manager", "ui.pane.jobs"),
        RightPane::Profile => ("Profile", "ui.pane.profile"),
        RightPane::TimeSeries => ("Time Series", "ui.pane.timeSeries"),
        RightPane::Diagnostics => ("Diagnostic Monitor", "ui.pane.diagnostics"),
        RightPane::DiagnosticLog => ("Messages", "ui.pane.diagnosticLog"),
        RightPane::Infographics => ("Infographics", "ui.pane.infographics"),
        RightPane::Report => ("Report", "ui.pane.report"),
        RightPane::Presentation => ("Presentation", "ui.pane.presentation"),
        RightPane::Notebook => ("Notebook", "ui.pane.notebook"),
        RightPane::Assistant => ("AI Assistant", "ui.pane.assistant"),
        RightPane::Shares => ("Shared Items", "ui.pane.shares"),
        RightPane::Sql => ("SQL", "ui.pane.sql"),
        RightPane::Directions => ("Directions", "ui.pane.directions"),
        RightPane::Bookmarks => ("Bookmarks", "ui.pane.bookmarks"),
        RightPane::Format => ("Format", "ui.pane.format"),
        RightPane::Labeling => ("Labeling", "ui.pane.labeling"),
        RightPane::LayerProperties => ("Layer Properties", "ui.pane.layerProperties"),
        // Its tab says which service it shows (see `right_name`).
        RightPane::WebData => ("Web Data", "ui.pane.webData"),
        // Its tab says whose panel it is (see `right_name`).
        RightPane::Plugin => ("Plugin", "ui.pane.plugin"),
        RightPane::GeoLens => ("To GeoLens", "ui.pane.geolens"),
    }
}

/// A right pane's tab, in the interface language: a plugin's panel is named by its title.
fn right_name(app: &RustGisApp, pane: RightPane) -> String {
    match pane {
        RightPane::Plugin => crate::pluginpanel::title(app),
        RightPane::WebData => tl!(web_data_title(app)).to_string(),
        // Its tab names the layer it shows (#1803).
        RightPane::LayerProperties => crate::layerprops::tab_name(app),
        _ => tl!(right_title(pane).0).to_string(),
    }
}

fn right_pane(app: &mut RustGisApp, ui: &mut Ui, right: RightPane, t: &Tokens) {
    right_header(app, ui, right, t);
    pane_body(app, ui, right, t);
}

/// What right pane `right` shows under its tab: in the right pane, or in a window of its own
/// (`panewindow`).
pub(crate) fn pane_body(app: &mut RustGisApp, ui: &mut Ui, right: RightPane, t: &Tokens) {
    // The chat lays out its own scrolling, with the message box kept at the bottom.
    if right == RightPane::Assistant {
        crate::assistantpane::show(app, ui, t);
        return;
    }
    // The SQL pane scrolls its own results sideways.
    if right == RightPane::Sql {
        crate::sqlpane::show(app, ui, t);
        return;
    }
    if right == RightPane::DiagnosticLog {
        crate::diagnosticlog::show(app, ui, t);
        return;
    }
    // The Script pane fits its box to the pane's height, the buttons kept in view (#653).
    if right == RightPane::Script {
        crate::analysispane::script_pane(app, ui, t);
        return;
    }
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| match right {
            RightPane::Geoprocessing => geoprocessing(app, ui, t),
            RightPane::Symbology => symbology(app, ui, t),
            RightPane::History => history(app, ui, t),
            RightPane::Editing => crate::editpanes::editing(app, ui, t),
            RightPane::Annotation => crate::annotation::panel(app, ui),
            RightPane::Design => crate::editpanes::design(app, ui, t),
            RightPane::Workflows => crate::analysispane::workflows(app, ui, t),
            RightPane::Tasks => crate::workspacepanes::tasks(app, ui, t),
            RightPane::Jobs => crate::workspacepanes::jobs(app, ui, t),
            RightPane::Profile => crate::workspacepanes::profile(app, ui, t),
            RightPane::TimeSeries => crate::workspacepanes::time_series(app, ui, t),
            RightPane::Diagnostics => crate::workspacepanes::diagnostics(app, ui, t),
            RightPane::Infographics => crate::workspacepanes::infographics(app, ui, t),
            RightPane::Report => crate::reportpane::report(app, ui, t),
            RightPane::Presentation => crate::docpanes::presentation(app, ui, t),
            RightPane::Notebook => crate::docpanes::notebook(app, ui, t),
            RightPane::Assistant | RightPane::Sql | RightPane::Script | RightPane::DiagnosticLog => {}
            RightPane::Shares => crate::docpanes::shares(app, ui, t),
            RightPane::Directions => crate::navui::show(app, ui, t),
            RightPane::Bookmarks => crate::bookmarkpane::show(app, ui, t),
            RightPane::Format => crate::graphicformat::show(app, ui, t),
            RightPane::Labeling => crate::labelpane::show(app, ui, t),
            RightPane::LayerProperties => crate::layerprops::show(app, ui, t),
            RightPane::Plugin => crate::pluginpanel::show(app, ui, t),
            RightPane::WebData => web_data(app, ui),
            #[cfg(not(target_arch = "wasm32"))]
            RightPane::GeoLens => crate::geolensui::show(app, ui, t),
            #[cfg(target_arch = "wasm32")]
            RightPane::GeoLens => {}
        });
    });
}

/// The Web Data services shown in the Web Data pane, by the `ui.dialog` name that opens them, and
/// their titles.
const WEB_DATA: [(&str, &str); 17] = [
    ("opendata", "Search Open Data"),
    ("stac", "STAC Search"),
    ("dataCubes", "Data Cubes"),
    ("osm", "OpenStreetMap"),
    ("boundaries", "Administrative Boundaries"),
    ("overture", "Overture Maps"),
    ("sourcecoop", "Source Cooperative"),
    ("naturalEarth", "Natural Earth"),
    ("nationalMap", "The National Map"),
    ("nasaEarthdata", "NASA Earthdata"),
    ("enviroAtlas", "EnviroAtlas"),
    ("femaNfhl", "FEMA NFHL"),
    ("fieldsOfTheWorld", "Fields of the World"),
    ("earthaccess", "NASA Earthaccess"),
    ("copernicus", "Copernicus Data Space"),
    ("nldi", "USGS NLDI"),
    ("embeddings", "Satellite Embeddings"),
];

/// The Web Data service a `ui.dialog` name opens, if it is one.
pub fn web_data_name(name: &str) -> Option<&'static str> {
    WEB_DATA.iter().find(|(n, _)| *n == name).map(|(n, _)| *n)
}

/// The Web Data pane's title: its service's.
fn web_data_title(app: &RustGisApp) -> &'static str {
    match app.ui.web_data {
        "opendata" => app.ui.opendata.title(),
        "stac" => crate::stacui::title(app),
        n => WEB_DATA.iter().find(|(k, _)| *k == n).map(|(_, t)| *t).unwrap_or("Web Data"),
    }
}

/// The Web Data pane: its service's search, choices and results.
fn web_data(app: &mut RustGisApp, ui: &mut Ui) {
    ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
    match app.ui.web_data {
        "stac" => crate::stacui::dialog(app, ui),
        "dataCubes" => crate::cubesui::pane(app, ui),
        "osm" => crate::portalsui::osm(app, ui),
        "boundaries" => crate::portalsui::boundaries(app, ui),
        "overture" => crate::catalogsui::overture(app, ui),
        "sourcecoop" | "naturalEarth" => crate::catalogsui::sourcecoop(app, ui),
        "nationalMap" => crate::webdataui::national_map(app, ui),
        "nasaEarthdata" => crate::webdataui::nasa_earthdata(app, ui),
        "enviroAtlas" => crate::webdataui::enviroatlas(app, ui),
        "femaNfhl" => crate::webdataui::fema_nfhl(app, ui),
        "fieldsOfTheWorld" => crate::webdataui::fields_of_the_world(app, ui),
        "earthaccess" => crate::earthaccessui::pane(app, ui),
        "copernicus" => crate::copernicusui::pane(app, ui),
        "nldi" => crate::nldiui::pane(app, ui),
        "embeddings" => crate::embeddingsui::pane(app, ui),
        _ => crate::opendataui::dialog(app, ui),
    }
}

/// What Detach runs for right pane `pane`, in its tab's menu and on the header (#4113): the Script
/// editor's window, or the pane's, where it has one. None for the Script pane while the editor is
/// in its window already: the pane says so, with the way back.
fn detach_command(app: &RustGisApp, pane: RightPane) -> Option<(&'static str, Value)> {
    if pane == RightPane::Script {
        return (!app.workflow.script_window.out).then(|| ("ui.script.window", json!({"detached": true})));
    }
    crate::panewindow::name(pane).map(|key| ("ui.pane.window", json!({"pane": key, "detached": true})))
}

/// The right side's header (#303): a tab for each pane open, in the order opened, the one in view
/// underlined. A tab's ✕ closes its pane, a click on another tab shows it, and a right-click
/// closes it, the others or all. Tabs that don't fit are listed in a » menu, and the pane in view
/// always keeps its tab on the strip. The ✕ at the end closes every pane, and Detach beside it
/// sends the pane in view to a window of its own, where the pane has one, outside the touch
/// interface.
fn right_header(app: &mut RustGisApp, ui: &mut Ui, right: RightPane, t: &Tokens) {
    let r = header_strip(ui, t);
    let (pad, cross, gap, more_w) = (9.0, 16.0, 2.0, 28.0);
    let open = app.ui.right_open.clone();
    let names: Vec<String> = open.iter().map(|p| right_name(app, *p)).collect();
    let font = |on: bool| if on { semibold(12.5) } else { regular(12.5) };
    let widths: Vec<f32> =
        open.iter().zip(&names).map(|(p, n)| pad + crate::widgets::text_w(ui, n, font(*p == right)) + 4.0 + cross + 5.0).collect();
    // Which tabs fit (by index): all, or the first that leave room for the » and the one in view.
    // Room left of the ✕ that closes them all, and of Detach for the pane in view where it has a
    // window (not in the touch interface).
    let all_w = 30.0;
    let detach = detach_command(app, right).filter(|_| app.chrome.is_none());
    let detach_w = if detach.is_some() { crate::detach::BUTTON.x + 4.0 } else { 0.0 };
    let room = r.width() - 6.0 - 4.0 - all_w - detach_w;
    let mut shown: Vec<usize> = (0..open.len()).collect();
    if widths.iter().map(|w| w + gap).sum::<f32>() > room {
        let room = room - more_w;
        let mut used = 0.0;
        shown = (0..open.len())
            .take_while(|i| {
                used += widths.get(*i).copied().unwrap_or(0.0) + gap;
                used <= room
            })
            .collect();
        if let Some(on) = open.iter().position(|p| *p == right).filter(|on| !shown.contains(on)) {
            let need = widths.get(on).copied().unwrap_or(0.0) + gap;
            while !shown.is_empty() && shown.iter().map(|i| widths.get(*i).copied().unwrap_or(0.0) + gap).sum::<f32>() + need > room {
                shown.pop();
            }
            shown.push(on);
        }
    }
    // A tab ends before the », Detach and the ✕ that closes all: the one in view, alone and wider
    // than the room, is cut there, with its own ✕ kept clear of theirs.
    let end = r.min.x + 6.0 + room - if shown.len() < open.len() { more_w } else { 0.0 };
    let mut x = r.min.x + 6.0;
    for &i in &shown {
        let (Some(pane), Some(name), Some(w)) = (open.get(i).copied(), names.get(i).map(String::as_str), widths.get(i).copied()) else {
            continue;
        };
        let w = w.min(end - x).max(pad + cross + 5.0);
        let (_, cmd) = right_title(pane);
        let on = pane == right;
        let tr = Rect::from_min_size(pos2(x, r.min.y), vec2(w, r.height()));
        let resp = ui.interact(tr, egui::Id::unique(("right_pane_tab", pane as u8)), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
        let p = ui.painter();
        if resp.hovered() && !on {
            p.rect_filled(tr.shrink2(vec2(1.0, 5.0)), CornerRadius::same(4), t.hover);
        }
        let ink = if on { t.text } else { t.text_dim };
        let label = tr.with_max_x(tr.max.x - 5.0 - cross - 2.0);
        p.with_clip_rect(label).text(pos2(tr.min.x + pad, tr.center().y), Align2::LEFT_CENTER, name, font(on), ink);
        if on {
            p.line_segment([pos2(tr.min.x + 4.0, r.max.y - 1.5), pos2(tr.max.x - 4.0, r.max.y - 1.5)], Stroke::new(2.0, t.accent));
        }
        // The tab's ✕ closes its pane, in view or not.
        let cr = Rect::from_center_size(pos2(tr.max.x - 5.0 - cross / 2.0, tr.center().y), vec2(cross, cross));
        let x_resp = ui.interact(cr, egui::Id::unique(("right_pane_close", pane as u8)), Sense::click());
        let tip = crate::i18n::fmt("Close {name}", &[("name", name)]);
        x_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &tip));
        if x_resp.hovered() {
            ui.painter().rect_filled(cr, CornerRadius::same(3), t.hover);
        }
        icons::paint(ui.painter(), cr.shrink(4.0), "close", t.text_dim, t.accent);
        if x_resp.on_hover_text(tip).clicked() {
            let _ = app.run(cmd, json!({"close": true}));
        } else if resp.clicked() && !on {
            let _ = app.run(cmd, Value::Null);
        }
        resp.context_menu(|ui| {
            let close: Option<Vec<RightPane>> = if ui.button(tl!("Close")).clicked() {
                Some(vec![pane])
            } else if ui.add_enabled(open.len() > 1, egui::Button::new(tl!("Close Others"))).clicked() {
                Some(open.iter().copied().filter(|p| *p != pane).collect())
            } else if ui.button(tl!("Close All")).clicked() {
                Some(open.clone())
            } else {
                None
            };
            if let Some(panes) = close {
                close_right_panes(app, &panes);
                ui.close();
            }
            // To a window of its own, for a second monitor (#3930). Not in the touch interface.
            if app.chrome.is_none()
                && let Some((cmd, params)) = detach_command(app, pane)
                && ui.button(tl!("Detach")).on_hover_text(tl!("Show this pane in a window of its own")).clicked()
            {
                let _ = app.run(cmd, params);
                ui.close();
            }
        });
        x += w + gap;
    }
    // The ✕ at the end closes them all.
    let all = Rect::from_center_size(pos2(r.max.x - 18.0, r.center().y), vec2(22.0, 22.0));
    let all_resp = ui.interact(all, egui::Id::unique("right_pane_close_all"), Sense::click());
    all_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tl!("Close all panes")));
    if all_resp.hovered() {
        ui.painter().rect_filled(all, CornerRadius::same(4), t.hover);
    }
    icons::paint(ui.painter(), all.shrink(5.0), "close", t.text_dim, t.accent);
    if all_resp.on_hover_text(tl!("Close all panes")).clicked() {
        close_right_panes(app, &open);
    }
    // Detach, left of it: the pane in view to a window of its own, as its tab's menu does.
    if let Some((cmd, params)) = detach {
        let at = Rect::from_center_size(pos2(r.max.x - all_w - detach_w / 2.0, r.center().y), crate::detach::BUTTON);
        if crate::detach::button(ui, Some(at), tl!("Show this pane in a window of its own"), false) {
            let _ = app.run(cmd, params);
        }
    }
    // The rest, in a » menu.
    let hidden: Vec<RightPane> = (0..open.len()).filter(|i| !shown.contains(i)).filter_map(|i| open.get(i).copied()).collect();
    if !hidden.is_empty() {
        let mr = Rect::from_center_size(pos2(r.max.x - all_w - detach_w - more_w / 2.0, r.center().y), vec2(more_w - 4.0, 22.0));
        let more = ui.interact(mr, egui::Id::unique("right_pane_more"), Sense::click());
        let tip = crate::i18n::fmt("{n} more panes", &[("n", &hidden.len().to_string())]);
        more.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &tip));
        if more.hovered() {
            ui.painter().rect_filled(mr, CornerRadius::same(4), t.hover);
        }
        ui.painter().text(mr.center(), Align2::CENTER_CENTER, "»", semibold(14.0), t.text_dim);
        let more = more.on_hover_text(tip);
        egui::Popup::menu(&more).show(|ui| {
            for pane in hidden {
                let cmd = right_title(pane).1;
                if ui.button(right_name(app, pane)).clicked() {
                    let _ = app.run(cmd, Value::Null);
                    ui.close();
                }
            }
        });
    }
}

/// Closes right panes `panes`, each through its command (`{"close": true}`).
fn close_right_panes(app: &mut RustGisApp, panes: &[RightPane]) {
    for pane in panes {
        let _ = app.run(right_title(*pane).1, json!({"close": true}));
    }
}

/// The 34 px band a pane header sits on.
fn header_strip(ui: &mut Ui, t: &Tokens) -> Rect {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, t.pane_header);
    ui.painter().line_segment([pos2(r.min.x, r.max.y - 0.5), pos2(r.max.x, r.max.y - 0.5)], Stroke::new(1.0, t.border));
    r
}

/// The ✕ at the right end of a pane header `r`, running `close`.
fn close_button(app: &mut RustGisApp, ui: &mut Ui, r: Rect, close: &str, salt: &str, t: &Tokens) {
    let cr = Rect::from_center_size(pos2(r.max.x - 18.0, r.center().y), vec2(22.0, 22.0));
    let resp = ui.interact(cr, egui::Id::unique(("pane_close", salt)), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(cr, CornerRadius::same(4), t.hover);
    }
    icons::paint(ui.painter(), cr.shrink(5.0), "close", t.text_dim, t.accent);
    if resp.on_hover_text(tl!("Close")).clicked() {
        let _ = app.run(close, Value::Null);
    }
}

/// The left panes, each with its icon and the command that opens it (#299).
const LEFT_PANES: [(LeftPane, &str, &str, &str); 3] = [
    (LeftPane::Contents, "Layers", "contents", "ui.pane.contents"),
    (LeftPane::Catalog, "Browser", "catalog", "ui.pane.catalog"),
    (LeftPane::Sources, "Data Sources", "web_map", "ui.pane.sources"),
];

/// The left pane's header: a tab per left pane (so each is a click away, not only in
/// View › Windows) and the ✕. A tab opens its pane through the same `ui.pane.*` command as the
/// ribbon; the open pane's tab does nothing, so a tab never closes the side. Too narrow for the
/// names (a small pane, a long translation), the tabs show their icons, named on hover.
fn left_header(app: &mut RustGisApp, ui: &mut Ui, left: LeftPane, t: &Tokens) {
    let r = header_strip(ui, t);
    let pad = 9.0;
    let names: Vec<&str> = LEFT_PANES.iter().map(|p| tl!(p.1)).collect();
    let widths: Vec<f32> = names.iter().map(|n| crate::widgets::text_w(ui, n, semibold(12.5)) + 2.0 * pad).collect();
    // Room left of the ✕, with the gaps between tabs.
    let room = r.width() - 6.0 - 36.0 - 2.0 * (LEFT_PANES.len() as f32 - 1.0);
    let icons_only = widths.iter().sum::<f32>() > room;
    let mut x = r.min.x + 6.0;
    for (i, (((pane, _, icon, open), name), width)) in LEFT_PANES.iter().zip(names).zip(widths).enumerate() {
        let w = if icons_only { 32.0 } else { width };
        let tr = Rect::from_min_size(pos2(x, r.min.y), vec2(w, r.height()));
        let on = *pane == left;
        let mut resp = ui.interact(tr, egui::Id::unique(("left_pane_tab", i)), Sense::click());
        // Named and marked open for screen readers (and scripted clicks), icons or not.
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
        let p = ui.painter();
        if resp.hovered() && !on {
            p.rect_filled(tr.shrink2(vec2(1.0, 5.0)), CornerRadius::same(4), t.hover);
        }
        let ink = if on { t.text } else { t.text_dim };
        if icons_only {
            icons::paint(p, Rect::from_center_size(tr.center(), vec2(18.0, 18.0)), icon, ink, t.accent);
            resp = resp.on_hover_text(name);
        } else {
            p.text(tr.center(), Align2::CENTER_CENTER, name, if on { semibold(12.5) } else { regular(12.5) }, ink);
        }
        if on {
            p.line_segment([pos2(tr.min.x + 4.0, r.max.y - 1.5), pos2(tr.max.x - 4.0, r.max.y - 1.5)], Stroke::new(2.0, t.accent));
        }
        if resp.clicked() && !on {
            let _ = app.run(open, Value::Null);
        }
        x += w + 2.0;
    }
    let close = LEFT_PANES.iter().find(|p| p.0 == left).map_or("ui.pane.contents", |p| p.3);
    close_button(app, ui, r, close, "left", t);
}

// ---------------------------------------------------------------------------------------------
// Contents

/// Paints a character marker's character centred on `at`, `px` tall, in its installed family (the
/// interface font until egui has it, or where the machine lacks it), turned `turn` radians
/// clockwise about its middle.
fn glyph(p: &egui::Painter, at: egui::Pos2, g: Glyph, px: f32, c: egui::Color32, turn: f32) {
    use rustgis_engine::render::families;
    let font = families::find_ready(g.font.as_str());
    let family = crate::labelfonts::family(p.ctx(), font, false, false).map_or(egui::FontFamily::Proportional, |(f, _)| f);
    let font = egui::FontId::new(px, family);
    if turn == 0.0 {
        p.text(at, Align2::CENTER_CENTER, g.ch, font, c);
        return;
    }
    let galley = p.layout_no_wrap(g.ch.to_string(), font, c);
    let corner = Align2::CENTER_CENTER.anchor_size(at, galley.size()).min;
    p.add(egui::epaint::TextShape::new(corner, galley, c).with_angle_and_anchor(turn, Align2::CENTER_CENTER));
}

/// Paints `marker` centred on `at`, `size` points across as the map sizes it (its radius half
/// that), turned `angle` degrees clockwise, as the map draws it: a shape by the map's own outline
/// of it ([`marker_outline`](rustgis_engine::render::marker_outline)), filled `fill` and outlined
/// by `outline` (one of no width or colour draws none); a character `glyph_px` tall in its family
/// (an outline-only one in its outline's colour); an image as itself, without the colours. The
/// patches and the marks' previews all draw markers here, so they draw the shapes the map does.
fn paint_marker(
    p: &egui::Painter,
    at: egui::Pos2,
    marker: Marker,
    size: f32,
    angle: f32,
    (fill, outline): (egui::Color32, Option<Stroke>),
    glyph_px: f32,
) {
    let outline = outline.filter(|o| o.width > 0.0 && o.color.a() > 0);
    let turn = angle.to_radians();
    if let Some(image) = crate::markerimages::image(p.ctx(), marker) {
        image.paint(p, at, size, turn);
        return;
    }
    let r = size / 2.0;
    match marker {
        Marker::Char(g) => {
            let col = match outline {
                Some(o) if fill.a() == 0 => o.color,
                _ => fill,
            };
            glyph(p, at, g, glyph_px, col, turn);
        }
        // A circle, and an image that doesn't draw, which the map draws as one.
        Marker::Circle | Marker::Picture(_) => {
            p.circle_filled(at, r, fill);
            if let Some(o) = outline {
                p.circle_stroke(at, r, o);
            }
        }
        Marker::Square | Marker::Triangle | Marker::Diamond | Marker::Star => {
            let rot = egui::emath::Rot2::from_angle(turn);
            let points: Vec<egui::Pos2> =
                rustgis_engine::render::marker_outline(marker, 0.0, 0.0, r).into_iter().map(|(x, y)| at + rot * vec2(x, y)).collect();
            if marker != Marker::Star {
                p.add(egui::Shape::convex_polygon(points, fill, outline.unwrap_or(Stroke::NONE)));
                return;
            }
            // A star isn't convex, but is seen whole from its middle: filled as a fan from there,
            // and its edge drawn over it (a hairline of its fill without an outline) to smooth it.
            if fill.a() > 0 {
                let mut fan = egui::Mesh::default();
                fan.colored_vertex(at, fill);
                let n = points.len() as u32;
                for (i, q) in (0..n).zip(&points) {
                    fan.colored_vertex(*q, fill);
                    fan.add_triangle(0, i + 1, (i + 1) % n + 1);
                }
                p.add(fan);
            }
            let edge = outline.unwrap_or_else(|| Stroke::new(1.0 / p.pixels_per_point(), fill));
            p.add(egui::Shape::closed_line(points, edge));
        }
    }
}

/// What a patch draws over its symbol, as the map does (#2490): a line's stacked strokes (a
/// point's marks), whether they are drawn in levels, and a polygon's stacked fills. Empty, the
/// symbol alone.
#[derive(Clone, Copy, Default)]
pub struct Stack<'a> {
    pub strokes: &'a [LineStroke],
    pub fills: &'a [FillLayer],
    pub levels: bool,
    /// A polygon layer's outline level ([`Layer::fill_outline_level`]).
    pub outline: Option<u8>,
}

impl<'a> Stack<'a> {
    /// What layer `l` draws a row with: the row's own `strokes` and `fills` (a class's), else the
    /// layer's, as the map finds them for a feature. A graphics layer's symbols are plain.
    pub fn of(l: &'a Layer, strokes: &'a [LineStroke], fills: &'a [FillLayer]) -> Self {
        if l.graphics {
            return Stack::default();
        }
        Stack {
            strokes: if strokes.is_empty() { &l.line_strokes } else { strokes },
            fills: if fills.is_empty() { &l.fill_layers } else { fills },
            levels: l.stroke_levels,
            outline: l.fill_outline_level,
        }
    }
}

/// How far, in points, the Layers pane draws a drop shadow's offset, and a shadow's or glow's
/// spread and blur, past its patch: the room an 18 × 14 patch leaves in a 20-point row.
const BENEATH_ROOM: f32 = 3.0;

/// Paints layer `l`'s drop shadow and outer glow (#3734) under its patch `r` of the symbol `s`, the
/// shadow first and the glow over it, before the patch: each a soft shape round the patch's (a
/// circle for a point, the patch's box for a polygon, a band along a line's zigzag), not cast from
/// the symbol's own pixels as the map and the layout's legends cast it. Its offset, spread and blur
/// are each drawn at most [`BENEATH_ROOM`] points, so that it stays by the patch and shows however
/// large it is. The shape is about the size [`patch_sized`] draws the symbol at: a size or width
/// row's at its scale `k`. Nothing for a raster or a layer itself wholly transparent, which the map
/// draws without them (a group's transparency isn't looked at here).
pub(crate) fn beneath_patch(p: &egui::Painter, r: Rect, s: &Symbol, l: &Layer, k: Option<f32>) {
    if l.is_raster() || l.opacity() <= 0.0 {
        return;
    }
    let held = |v: f64| (v as f32).clamp(-BENEATH_ROOM, BENEATH_ROOM);
    let (shape, round) = match l.geometry_type() {
        GeometryType::Point => {
            let d = k.map_or(s.size.clamp(4.0, 14.0), |k| s.size * k).clamp(0.0, r.height());
            (Rect::from_center_size(r.center(), vec2(d, d)), d / 2.0)
        }
        GeometryType::Polyline => {
            let w = k.map_or(s.stroke_width.clamp(1.0, 4.0), |k| (s.stroke_width * k).clamp(0.0, r.height()));
            (
                Rect::from_min_max(pos2(r.min.x + 2.0, r.center().y - 3.0 - w / 2.0), pos2(r.max.x - 2.0, r.center().y + 3.0 + w / 2.0)),
                3.0 + w / 2.0,
            )
        }
        _ => (r.shrink(2.0), 2.0),
    };
    let soft = |at: Rect, spread: f32, blur: f32, color: rustgis_engine::map::Rgba, opacity: f64| {
        let [cr, cg, cb, ca] = color.0;
        let alpha = (f64::from(ca) * opacity).round().clamp(0.0, 255.0) as u8;
        let rect = at.expand(spread);
        let corner = CornerRadius::same((round + spread).round().clamp(0.0, 255.0) as u8);
        // The blur spreads either side of the edge, as far as its radius each way.
        let fill = egui::Color32::from_rgba_unmultiplied(cr, cg, cb, alpha);
        egui::epaint::RectShape::filled(rect, corner, fill).with_blur_width(2.0 * blur)
    };
    let p = p.with_clip_rect(r.expand(BENEATH_ROOM));
    let mut shapes = Vec::new();
    if let Some(d) = l.shadow.map(|d| d.drawn()).filter(|d| d.shows()) {
        shapes.push(soft(shape.translate(vec2(held(d.dx), held(d.dy))), 0.0, held(d.blur), d.color, d.opacity));
    }
    if let Some(g) = l.glow.map(|g| g.drawn()).filter(|g| g.shows()) {
        shapes.push(soft(shape, held(g.spread), held(g.blur), g.color, g.opacity));
    }
    p.extend(shapes.into_iter().map(egui::Shape::Rect));
}

/// Paints a symbol patch for a layer of geometry type `g`, with its stack.
pub fn patch(p: &egui::Painter, r: Rect, s: &Symbol, g: GeometryType, stack: Stack) {
    patch_sized(p, r, s, g, None, stack);
}

/// The one scale layer `l`'s size rows `sized` share, so the largest symbol, or its marks with
/// their offsets, fills a patch's box (14 points) and the rows keep comparing.
fn size_rows_scale(l: &Layer, sized: &[LegendEntry]) -> f32 {
    // A line layer's rows are widths (#3684): the widest, or its stack with offsets and marks,
    // fills the box's height.
    if l.geometry_type() == GeometryType::Polyline {
        let fits = |e: &LegendEntry| {
            let strokes = Stack::of(l, &e.strokes, &e.fills).strokes;
            if strokes.is_empty() { 14.0 / e.symbol.stroke_width } else { 7.0 / strokes_reach(strokes, &e.symbol) }
        };
        return sized.iter().map(fits).filter(|k| k.is_finite() && *k > 0.0).fold(1.0, f32::min);
    }
    // The scale that fits each row in half the box: marks scale whole, outlines included, while
    // a plain symbol's outline keeps its width, so only its shape takes the scale.
    let fits = |e: &LegendEntry| {
        let marks = Stack::of(l, &e.strokes, &e.fills).strokes;
        if marks.is_empty() {
            (7.0 - plain_outline(&e.symbol) / 2.0) / (e.symbol.size * upright_reach(e.symbol.marker))
        } else {
            7.0 / marks_reach(marks, &e.symbol)
        }
    };
    // A row of no size, or of a size no file should hold (negative, not a number), sets no scale.
    sized.iter().map(fits).filter(|k| *k > 0.0).fold(1.0, f32::min)
}

/// [`patch`], its point scaled by `k` for rows whose sizes compare (size legends), else drawn
/// between 4 and 14 points across. A stack is drawn by the editors' previews, shrunk to fit `r`
/// (a point's marks at the map's size or the size row's `k` when they fit) and cut to it.
fn patch_sized(p: &egui::Painter, r: Rect, s: &Symbol, g: GeometryType, k: Option<f32>, stack: Stack) {
    let (size, glyph_px) = match k {
        Some(k) => (s.size * k, s.size * k * 1.4),
        None => (s.size.clamp(4.0, 14.0), (s.size * 1.4).clamp(8.0, 18.0)),
    };
    let half = r.width().min(r.height()) / 2.0;
    match g {
        GeometryType::Point if !stack.strokes.is_empty() => {
            // The marks as large as the map draws them (a size row's at its scale), smaller only to fit.
            let k = k.unwrap_or(1.0).min(half / marks_reach(stack.strokes, s));
            marks_preview(&p.with_clip_rect(r), r.center(), stack.strokes, s, k, stack.levels);
        }
        GeometryType::Polyline if !stack.strokes.is_empty() => {
            // A width row's at the rows' one scale (#3684), smaller only to fit.
            let k = k.unwrap_or(1.0).min(half / strokes_reach(stack.strokes, s));
            strokes_preview(&p.with_clip_rect(r), (r.min.x + 2.0, r.max.x - 2.0), r.center().y, stack.strokes, s, stack.levels, k);
        }
        GeometryType::Polygon if !stack.fills.is_empty() => {
            let (shown, under) = crate::fill_editor::in_levels(stack.fills, stack.levels, stack.outline);
            crate::fill_editor::preview(p, r.shrink(2.0), &shown, under, s)
        }
        GeometryType::Point => {
            // At most 14 points tall (less in a shorter patch), as far as its shape and half its
            // outline reach (a star's top point past its size). A shape is cut to the patch, as the
            // marks are, for its outline's joins at sharp corners.
            let w = plain_outline(s);
            let fit = ((half.min(7.0) - w / 2.0) / upright_reach(s.marker)).max(1.0);
            let size = if k.is_none() { size.min(fit) } else { size };
            let outline = Stroke::new(w, c32(s.stroke));
            let p = if matches!(s.marker, Marker::Char(_)) { p.clone() } else { p.with_clip_rect(r) };
            paint_marker(&p, r.center(), s.marker, size, 0.0, (c32(s.fill), Some(outline)), glyph_px);
        }
        GeometryType::Polyline => {
            let a = pos2(r.min.x + 2.0, r.center().y + 3.0);
            let b = pos2(r.center().x, r.center().y - 3.0);
            let c = pos2(r.max.x - 2.0, r.center().y + 1.0);
            // A width row (`k`) at its width, at the rows' one scale, so the rows compare (#3684);
            // else between 1 and 4 points.
            let width = match k {
                Some(k) => (s.stroke_width * k).clamp(0.0, r.height()),
                None => s.stroke_width.clamp(1.0, 4.0),
            };
            p.add(egui::Shape::line(vec![a, b, c], Stroke::new(width, c32(s.stroke))));
        }
        _ => {
            let rr = r.shrink(2.0);
            p.rect_filled(rr, CornerRadius::same(2), c32(s.fill));
            p.rect_stroke(rr, CornerRadius::same(2), Stroke::new(s.stroke_width.clamp(0.5, 2.0), c32(s.stroke)), egui::StrokeKind::Inside);
        }
    }
}

/// Keeps the session in step with the Layers pane's filter (#300): clears it when another map
/// comes into view, and keeps the active layer one the filter shows. Run every frame, whichever
/// pane (if any) is open, so a map visited or a layer renamed while Layers was hidden counts.
pub fn follow_layer_filter(app: &mut RustGisApp) {
    let map = &app.session.map().name;
    if app.ui.layer_filter_map != *map {
        app.ui.layer_filter.clear();
        app.ui.layer_filter_map.clone_from(map);
        app.ui.layer_filter_hid = None;
    }
    // The active layer follows the filter: one it hides stops being active (the Style and Data
    // tabs never act on a layer out of sight), and is selected again once the filter shows it,
    // unless another layer was picked meanwhile. The phone interface lists every layer and has no
    // filter box, so a filter typed in the desktop interface before the switch waits there.
    let q = if app.chrome.is_some() { String::new() } else { filter_query(&app.ui.layer_filter) };
    let view = app.ui.layers_view;
    // Whether the filter shows layer `id` (None: the map has no such layer).
    let shown = |s: &Session, id: u32| s.map().layer(id).map(|l| layer_shows(s.map(), view, &q, l));
    // Layers picked together are the ones in sight too: a removal must not take one the filter hides.
    let picked = app.session.selected_layers();
    if picked.len() > 1 {
        let active = app.session.active_layer;
        // The active layer last, so it stays active if the filter shows it.
        let mut keep: Vec<u32> =
            picked.iter().copied().filter(|id| shown(&app.session, *id) == Some(true) && Some(*id) != active).collect();
        keep.extend(active.filter(|id| shown(&app.session, *id) == Some(true)));
        if keep.len() < picked.len() && !keep.is_empty() {
            let _ = app.run("layer.select", json!({"layer": keep}));
        }
    }
    // A tile layer picked since the filter hid the active layer (a row's click, a command or a
    // script) is picked instead: the hidden layer isn't made active again once it shows.
    if app.session.selected_tile().is_some() {
        app.ui.layer_filter_hid = None;
    }
    match (app.session.active_layer, app.ui.layer_filter_hid) {
        (Some(id), _) if shown(&app.session, id) == Some(false) => {
            // No command clears the active layer; it is view state, like a click on an empty row.
            app.session.active_layer = None;
            app.ui.layer_filter_hid = Some(id);
        }
        (Some(_), Some(_)) => app.ui.layer_filter_hid = None,
        (None, Some(id)) => match shown(&app.session, id) {
            Some(true) => {
                app.ui.layer_filter_hid = None;
                let _ = app.run("layer.select", json!({"layer": id}));
            }
            Some(false) => {}
            None => app.ui.layer_filter_hid = None,
        },
        _ => {}
    }
    // So does a tile layer picked: one the filter hides isn't picked any more (for good, as the
    // pick isn't kept to come back).
    if let Some(i) = app.session.selected_tile()
        && app.session.map().tiles.get(i).is_some_and(|t| !filter_shows(&q, &t.name))
        && let Some(t) = app.session.map_mut().tiles.get_mut(i)
    {
        t.selected = false;
    }
}

/// Clears the Layers filter if it hides layer `id`, which would otherwise stop being the active
/// layer on the next frame (Show Me makes a step's layer active to open its symbology).
pub fn reveal_in_filter(app: &mut RustGisApp, id: u32) {
    let q = filter_query(&app.ui.layer_filter);
    let (map, view) = (app.session.map(), app.ui.layers_view);
    if map.layer(id).is_some_and(|l| !layer_shows(map, view, &q, l)) {
        app.ui.layer_filter.clear();
        app.ui.layer_filter_hid = None;
    }
}

/// The filter's text as matched: trimmed, without case or accents, as the table's filter
/// (empty: no filter). A filter of accents alone is kept as typed, or it would show everything.
fn filter_query(text: &str) -> String {
    let typed = text.trim();
    let folded = rustgis_engine::plugins::TreeNode::fold(typed);
    if folded.is_empty() { typed.to_lowercase() } else { folded }
}

/// Whether a name passes the filter `q` (from [`filter_query`]): it contains it, ignoring case
/// and accents.
fn filter_shows(q: &str, name: &str) -> bool {
    let fold = rustgis_engine::plugins::TreeNode::fold;
    // As typed only for a filter of accents alone, which the fold leaves nothing of.
    q.is_empty() || if fold(q).is_empty() { name.to_lowercase().contains(q) } else { fold(name).contains(q) }
}

/// Whether the filter `q` matches the name of a layer group or of one holding it: the drawing
/// order view then lists all that is inside.
fn group_shows(m: &Map, group: u32, q: &str) -> bool {
    m.group_chain(group).iter().any(|g| filter_shows(q, &g.name))
}

/// Whether the Layers pane's `view` lists `layer` under the filter `q`: by its own name, or, in
/// the drawing order view, by that of a group holding it ([`group_shows`]).
fn layer_shows(m: &Map, view: LayersView, q: &str, layer: &Layer) -> bool {
    filter_shows(q, &layer.name) || (view == LayersView::DrawingOrder && m.group_of(layer.id).is_some_and(|g| group_shows(m, g.id, q)))
}

/// The Layers pane: the name filter and the view buttons, then the map's entry (right-click for
/// the map's menu) over the layers and tables as the view picked lists them.
fn contents(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    // The name filter (#300), above the list so it stays in view.
    let map_name = app.session.map().name.clone();
    ui.add_space(8.0);
    filter_box(app, ui);
    // (Which layer is active as the filter changes: `follow_layer_filter`, every frame.)
    app.ui.layer_picked = app.session.selected_layers();
    app.ui.layer_rows.clear();
    let q = filter_query(&app.ui.layer_filter);
    let filtering = !q.is_empty();
    let shows = |name: &str| filter_shows(&q, name);
    let view = app.ui.layers_view;
    // Only the drawing order view, unfiltered, reorders: elsewhere rows dropped or moved would
    // land among layers listed apart or hidden.
    let reorder = view == LayersView::DrawingOrder && !filtering;
    // The view's name, and the buttons that pick the view (#301).
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        let title = match view {
            LayersView::DrawingOrder => "Drawing Order",
            LayersView::DataSource => "Data Source",
            LayersView::Selection => "Selection",
        };
        ui.label(egui::RichText::new(tl!(title)).size(11.5).color(t.text_dim));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(8.0);
            for &(v, icon, hover) in LAYERS_VIEWS.iter().rev() {
                if view_button(ui, icon, tl!(hover), v == view, t).clicked() {
                    app.ui.layers_view = v;
                }
            }
            // The celestial body switcher, lit off the Earth (#223).
            ui.add_space(6.0);
            let body = app.session.map().body();
            let tip = crate::i18n::fmt("Celestial body: {body}", &[("body", tl_raw!(body.name))]);
            let resp = view_button(ui, "planet", &tip, !body.is_earth(), t);
            egui::Popup::menu(&resp).show(|ui| {
                ui.set_min_width(150.0);
                crate::ribbon::body_menu(ui, app);
            });
        });
    });
    if filtering && view == LayersView::DrawingOrder {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(12.0);
            ui.label(egui::RichText::new(tl!("Clear the filter to reorder")).size(11.0).color(t.text_disabled));
        });
    }
    ui.add_space(2.0);
    let area = egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        let header = ui
            .horizontal(|ui| {
                ui.add_space(8.0);
                let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                icons::paint(ui.painter(), r, "map", t.icon, t.accent);
                ui.label(egui::RichText::new(crate::i18n::shaped(&map_name)).font(semibold(12.5)));
            })
            .response;
        // The map's row has the map's menu, as its tab does, which pastes copied layers on top
        // (#491): there is one even with no layers. Across the pane, like the layer rows, not
        // just its name.
        let row = Rect::from_min_max(header.rect.min, pos2(ui.max_rect().max.x, header.rect.max.y));
        let header = ui.interact(row, egui::Id::unique("layers_map_header"), Sense::click());
        // Not named by the map alone, which is its view tab's name.
        let label = crate::i18n::fmt("Map: {name}", &[("name", &map_name)]);
        header.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
        header.context_menu(|ui| map_menu(app, ui, &map_name));
        let layers: Vec<Layer> = app.session.map().layers.clone();
        let groups = app.session.map().service_groups.clone();
        let layer_groups = app.session.map().groups.clone();
        let tiles: Vec<TileLayer> = app.session.map().tiles.clone();
        let scale = app.session.scale();
        // How many layer, service group and tile entries the view lists.
        let listed = match view {
            LayersView::DrawingOrder => {
                let mut shown = std::collections::HashSet::new();
                let mut rows: Vec<DropRow> = Vec::new();
                // Web tile layers list at their place in the drawing order of all the map's layers
                // (#808): over the layer (or group) they're drawn over, or under them all.
                let (slots, order): (Vec<Option<u32>>, Vec<Drawn>) = {
                    let m = app.session.map();
                    (m.tile_slots(), m.stack())
                };
                // The tile layers' rows over each layer's (or group's) first row, by that row: a
                // layer dropped there goes above them, as the line drawn says.
                let mut blocks: Vec<(usize, Rect)> = Vec::new();
                let mut tile_rows: Vec<(usize, Rect)> = Vec::new();
                let mut listed_tiles = 0;
                let mut tiles_at = |app: &mut RustGisApp, ui: &mut Ui, over: Option<u32>, tile_rows: &mut Vec<(usize, Rect)>| {
                    for (i, tile) in tiles.iter().enumerate().filter(|(i, x)| slots.get(*i) == Some(&over) && shows(&x.name)) {
                        let at = order.iter().position(|d| *d == Drawn::Tile(i));
                        let moves = [at.is_some_and(|a| a > 0), at.is_some_and(|a| a + 1 < order.len())];
                        let rect = tile_row(app, ui, i, moves, reorder, tile, t);
                        tile_rows.push((i, rect));
                        listed_tiles += 1;
                    }
                };
                // Top-level outline (#836, #4065): layers, layer groups (at their topmost layer,
                // or at their `before` anchor when empty), service groups at their first layer,
                // and web tile layers over the layer or group they draw over.
                let top_outline = app.session.map().outline(None);
                for item in top_outline {
                    match item {
                        Outline::Layer(id) => {
                            let Some(layer) = layers.iter().find(|l| l.id == id) else { continue };
                            let tiles_before = tile_rows.len();
                            tiles_at(app, ui, Some(layer.id), &mut tile_rows);
                            let above = tile_rows.get(tiles_before..).and_then(|r| r.iter().map(|(_, r)| *r).reduce(|a, b| a.union(b)));
                            let rows_before = rows.len();
                            if let Some(group) = groups.iter().find(|g| g.children.iter().any(|c| c.layer == layer.id)) {
                                if shows(&layer.name) && shown.insert(group.id) {
                                    service_group_row(app, ui, group, &layers, scale, t);
                                }
                            } else if shows(&layer.name) {
                                let rect = layer_row(app, ui, layer, scale, reorder, t);
                                rows.push(DropRow { id: layer.id, rect, group: None, header: false });
                            }
                            if let Some(above) = above.filter(|_| rows.len() > rows_before) {
                                blocks.push((rows_before, above));
                            }
                        }
                        Outline::Group(gid) => {
                            let Some(group) = layer_groups.iter().find(|x| x.id == gid) else { continue };
                            let top_layer = app.session.map().group_layers(gid).first().copied();
                            let tiles_before = tile_rows.len();
                            if let Some(lid) = top_layer {
                                tiles_at(app, ui, Some(lid), &mut tile_rows);
                            }
                            let above = tile_rows.get(tiles_before..).and_then(|r| r.iter().map(|(_, r)| *r).reduce(|a, b| a.union(b)));
                            let rows_before = rows.len();
                            if group_listed(app.session.map(), group.id, &q) && shown.insert(group.id) {
                                layer_group_row(app, ui, group, &layers, scale, reorder, &mut rows, 1, t);
                            }
                            if let Some(above) = above.filter(|_| rows.len() > rows_before) {
                                blocks.push((rows_before, above));
                            }
                        }
                    }
                }
                for group in &groups {
                    if (!filtering || (group.children.is_empty() && shows(&group.name))) && shown.insert(group.id) {
                        service_group_row(app, ui, group, &layers, scale, t);
                    }
                }
                // Those under all the map's layers, over the basemap.
                tiles_at(app, ui, None, &mut tile_rows);
                if reorder {
                    let mut drop_rows = rows.clone();
                    for (k, above) in blocks {
                        if let Some(r) = drop_rows.get_mut(k) {
                            r.rect = r.rect.union(above);
                        }
                    }
                    layer_drop(app, ui, &drop_rows, t);
                    tile_drop(app, ui, &rows, &tile_rows, t);
                }
                rows.iter().filter(|r| r.group.is_none() && !r.header).count() + shown.len() + listed_tiles
            }
            LayersView::DataSource => source_groups(app, ui, &layers, &tiles, scale, &shows, t),
            LayersView::Selection => selection_groups(app, ui, &layers, &shows, t),
        };
        resolve_layer_range(app);
        if app.ui.service_import.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tl!("Downloading…"));
            });
        }
        let tables: Vec<(u32, String)> =
            app.session.project.tables.iter().filter(|x| shows(&x.name)).map(|x| (x.id, x.name.clone())).collect();
        // A map with no layers says so below instead.
        if filtering && !layers.is_empty() && listed == 0 && tables.is_empty() {
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new(tl!("No layers match")).color(t.text_dim));
            });
        }
        // The basemap row at the bottom of the drawing order, like a desktop GIS (not a layer, so
        // not while filtering). The built-in basemaps are the Earth's: on another body, its
        // basemap is a tile layer, listed above.
        if view == LayersView::DrawingOrder && !filtering && app.session.map().body().is_earth() {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.add_space(30.0);
                let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                icons::paint(ui.painter(), r, "basemap", t.icon, t.accent);
                ui.label(
                    egui::RichText::new(format!("{} · {}", tl!("Basemap"), tl!(app.session.map().basemap.label())))
                        .size(12.0)
                        .color(t.text_dim),
                );
            });
        }
        if layers.is_empty() && groups.is_empty() && layer_groups.is_empty() {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new(tl!("This map has no layers yet.")).color(t.text_dim));
                if ui.button(tl!("Add Data…")).clicked() {
                    let _ = app.run("ui.addData", Value::Null);
                }
                if ui.button(tl!("Add sample countries")).clicked() {
                    let _ = app.run("layer.addSample", json!({"name": "countries"}));
                }
                // Hidden, not just off, until something is copied: these are ways to start the
                // map, unlike the menus, where an item that is off says it exists.
                if app.session.layer_clipboard.is_some() {
                    paste_layers_button(app, ui);
                }
            });
        }
        // Standalone tables (those the filter keeps).
        if !tables.is_empty() {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.label(egui::RichText::new(tl!("Standalone Tables")).size(11.5).color(t.text_dim));
            });
            for (id, name) in tables {
                ui.horizontal(|ui| {
                    ui.add_space(30.0);
                    let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                    icons::paint(ui.painter(), r, "table", t.icon, t.accent);
                    let resp = ui.add(egui::Label::new(egui::RichText::new(crate::i18n::shaped(&name)).size(12.0)).sense(Sense::click()));
                    let mut open = resp.double_clicked() || resp.clicked();
                    resp.context_menu(|ui| {
                        if ui.button(tl!("Attribute Table")).clicked() {
                            open = true;
                            ui.close();
                        }
                        if ui.button(tl!("XY Table To Point…")).clicked() {
                            let _ = app.run("ui.gp.open", json!({"tool": "xyTableToPoint", "table": id}));
                            ui.close();
                        }
                        if ui.button(tl!("Export Table…")).clicked() {
                            let _ = app.run("ui.exportTable", json!({"table": id}));
                            ui.close();
                        }
                        // Names can repeat: the id says which table. A view open on it closes itself.
                        if ui.button(tl!("Remove")).clicked() {
                            let _ = app.run("table.remove", json!({"table": id}));
                            ui.close();
                        }
                    });
                    if open {
                        crate::table::open_standalone(app, id);
                    }
                });
            }
        }
    });
    crate::widgets::yield_touch_drag(ui.ctx(), area.id);
}

/// What pasting the copy adds (#491), translated: the copied group(s), or else the layer(s).
/// Groups go into a group too (#836); a copied group's subgroups count with it.
fn paste_label(app: &RustGisApp) -> &'static str {
    let Some(c) = &app.session.layer_clipboard else { return tl!("Paste Layer") };
    // Layers copied apart from any copied group.
    let loose = c.layers.iter().any(|l| !c.groups.iter().any(|g| g.children.contains(&l.id)));
    // The copied groups not inside another copied one.
    let tops = c.groups.iter().filter(|g| !g.parent.is_some_and(|p| c.groups.iter().any(|x| x.id == p))).count();
    match (tops, loose) {
        (1, false) => tl!("Paste Group"),
        (n, false) if n > 1 => tl!("Paste Groups"),
        _ if c.layers.len() > 1 => tl!("Paste Layers"),
        _ => tl!("Paste Layer"),
    }
}

/// The names a copy of layers goes by on the clipboard: its layers', or its groups' when it has no
/// layer (an empty group was copied).
fn copied_names(copy: &rustgis_engine::cmd::layer_copy::LayerClip) -> Vec<&str> {
    if copy.layers.is_empty() {
        copy.groups.iter().map(|g| g.name.as_str()).collect()
    } else {
        copy.layers.iter().map(|l| l.name.as_str()).collect()
    }
}

/// Copies layers (`layer.copy` with `params`) and puts their names on the clipboard as text, one a
/// line: a paste elsewhere gives the names, and a Paste key in the layer list can tell whether the
/// layers are still the last thing copied ([`pastes_copied_layers`]). So what the clipboard held
/// before (features, say) is replaced, as any copy replaces it. A copy refused is said by `run`.
pub(crate) fn copy_layers(app: &mut RustGisApp, params: Value) {
    if app.run("layer.copy", params).is_err() {
        return;
    }
    let names = app.session.layer_clipboard.as_ref().map(copied_names).unwrap_or_default().join("\n");
    if !names.trim().is_empty() {
        app.ui.copy_out = Some(names);
    }
}

/// Whether a Paste key in the layer list, with `text` on the clipboard, pastes the copied layers:
/// while the clipboard holds the names the copy goes by ([`copied_names`]; line ends aside, which
/// a clipboard may change). Features or text copied since are the newer copy, and layers a script
/// copied since aren't the ones the clipboard names.
pub(crate) fn pastes_copied_layers(app: &RustGisApp, text: &str) -> bool {
    let lines = |text: &str| text.lines().map(str::trim_end).filter(|line| !line.is_empty()).map(str::to_owned).collect::<Vec<_>>();
    app.session.layer_clipboard.as_ref().is_some_and(|copy| {
        let names = lines(&copied_names(copy).join("\n"));
        !names.is_empty() && names == lines(text)
    })
}

/// Where `layer.paste` puts the copies when they are pasted on layer `id`: above it, or at the
/// top of its group.
pub(crate) fn paste_above(app: &RustGisApp, id: u32) -> Value {
    let m = app.session.map();
    match m.group_of(id) {
        Some(g) => json!({"group": g.id}),
        None => json!({"to": m.layer_index(id).unwrap_or(0)}),
    }
}

/// A button pasting the copied layers (#491) on top of the map in view, off while none are.
fn paste_layers_button(app: &mut RustGisApp, ui: &mut Ui) {
    if ui.add_enabled(app.session.layer_clipboard.is_some(), egui::Button::new(paste_label(app))).clicked() {
        let _ = app.run("layer.paste", Value::Null);
    }
}

/// The Layers pane's filter box: the shared search field (#337) within the pane's 10 px margins,
/// over a separator.
fn filter_box(app: &mut RustGisApp, ui: &mut Ui) {
    egui::Frame::NONE.inner_margin(egui::Margin::symmetric(10, 0)).show(ui, |ui| {
        crate::widgets::search_field(ui, &mut app.ui.layer_filter, tl!("Filter layers"));
    });
    ui.separator();
}

/// The Layers pane's views (#301): each with its button's icon and hover text.
const LAYERS_VIEWS: [(LayersView, &str, &str); 3] = [
    (LayersView::DrawingOrder, "contents", "List by drawing order"),
    (LayersView::DataSource, "web_map", "List by data source"),
    (LayersView::Selection, "select", "List by selection"),
];

/// A small icon button that picks a Layers view; `on` marks the view shown.
fn view_button(ui: &mut Ui, icon: &str, hover: &str, on: bool, t: &Tokens) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, hover));
    if on {
        ui.painter().rect_filled(r, CornerRadius::same(5), t.selection);
    } else if resp.hovered() {
        ui.painter().rect_filled(r, CornerRadius::same(5), t.hover);
    }
    icons::paint(ui.painter(), r.shrink(4.0), icon, if on { t.text } else { t.text_dim }, t.accent);
    resp.on_hover_text(hover)
}

/// Where layers come from, as the Data Source view groups them: `key` tells sources apart,
/// `label` names the group and `hover` says more.
struct SourceName {
    key: String,
    label: String,
    hover: String,
}

/// Address schemes naming a database server: grouped by server and database, not server alone.
const DATABASE_SCHEMES: [&str; 6] = ["postgres", "postgresql", "postgis", "mysql", "mariadb", "mssql"];

/// A source path, web address or database name as a group: a database address by its server and
/// database, any other address by its host (never its credentials, path or query), and a path
/// (`file://` addresses too) by its last part, with the whole path as hover text.
fn source_name(src: &str) -> SourceName {
    if let Some((scheme, rest)) = src.split_once("://") {
        let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
        let host = host.rsplit('@').next().unwrap_or(host);
        let scheme = scheme.to_ascii_lowercase();
        // `file:///data/x.gpkg` (`localhost` is the same as no host), or an address with no host:
        // a path, its %-escapes decoded.
        if scheme == "file" || host.is_empty() {
            let path = if host.eq_ignore_ascii_case("localhost") { rest.find('/').and_then(|i| rest.get(i..)).unwrap_or("") } else { rest };
            return path_name(&rustgis_engine::data::address::percent_decode(path));
        }
        // Only the host ignores case: a database's name doesn't.
        let db = DATABASE_SCHEMES
            .contains(&scheme.as_str())
            .then(|| rest.split(['?', '#']).next().unwrap_or(rest).split('/').nth(1).filter(|d| !d.is_empty()))
            .flatten();
        let key = format!("web:{}/{}", host.to_lowercase(), db.unwrap_or_default());
        let name = db.map_or_else(|| host.to_string(), |d| format!("{host}/{d}"));
        return SourceName { key, label: name.clone(), hover: name };
    }
    path_name(src)
}

/// A path as a source group: its last part, with the whole path as hover text.
fn path_name(path: &str) -> SourceName {
    let name = path.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or(path);
    SourceName { key: format!("file:{path}"), label: name.to_string(), hover: path.to_string() }
}

/// The source a layer was read from (a raster's file, or the dataset's file, address or
/// database), if any: layers made in the app (samples, drawings, tool outputs) have none.
fn layer_source(l: &Layer) -> Option<SourceName> {
    // A service's downloaded raster keeps the address it came from as its dataset source, not
    // the file name it was read under: group it by that address, as a feature layer is. A layer
    // with no raster keeps its dataset source as it is (a database's name, say), and a raster
    // read from an address is grouped by that address rather than by a dataset's other one.
    let source = l.dataset.source.as_deref();
    let raster = l.raster.as_ref().and_then(|r| r.path.as_deref().or(r.file_name.as_deref()));
    let address = source.filter(|s| is_address(s) && !raster.is_some_and(is_address));
    address.or(raster).or(source).filter(|s| !s.trim().is_empty()).map(source_name)
}

/// Whether a source names a web address (`file://` paths are files, not addresses).
fn is_address(s: &str) -> bool {
    s.split_once("://").is_some_and(|(scheme, _)| !scheme.eq_ignore_ascii_case("file"))
}

/// A group's heading in a Layers view, with optional hover text.
fn group_header(ui: &mut Ui, title: &str, hover: Option<&str>, t: &Tokens) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        let resp = ui.label(egui::RichText::new(title).font(semibold(12.0)).color(t.text_dim));
        if let Some(h) = hover {
            resp.on_hover_text(h);
        }
    });
}

/// The Data Source view: layers and web tile layers under the file, web address or database
/// they come from (by name), then those from none; within a group, in drawing order. Returns
/// how many rows it lists.
fn source_groups(
    app: &mut RustGisApp,
    ui: &mut Ui,
    layers: &[Layer],
    tiles: &[TileLayer],
    scale: f64,
    shows: &dyn Fn(&str) -> bool,
    t: &Tokens,
) -> usize {
    enum Item<'a> {
        Layer(&'a Layer),
        Tile(usize, &'a TileLayer),
    }
    type Groups<'a> = Vec<(Option<SourceName>, Vec<Item<'a>>)>;
    // Into the group with the same source, or a new one.
    fn add<'a>(groups: &mut Groups<'a>, src: Option<SourceName>, item: Item<'a>) {
        let key = src.as_ref().map(|s| s.key.clone());
        match groups.iter_mut().find(|g| g.0.as_ref().map(|s| &s.key) == key.as_ref()) {
            Some(g) => g.1.push(item),
            None => groups.push((src, vec![item])),
        }
    }
    let mut groups: Groups<'_> = Vec::new();
    for l in layers.iter().filter(|l| shows(&l.name)) {
        add(&mut groups, layer_source(l), Item::Layer(l));
    }
    for (i, tile) in tiles.iter().enumerate().filter(|(_, x)| shows(&x.name)) {
        add(&mut groups, Some(source_name(&tile.url)), Item::Tile(i, tile));
    }
    groups.sort_by(|a, b| match (&a.0, &b.0) {
        (Some(x), Some(y)) => x.label.to_lowercase().cmp(&y.label.to_lowercase()),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    let mut n = 0;
    for (src, items) in groups {
        match &src {
            Some(s) => group_header(ui, &s.label, Some(&s.hover), t),
            None => group_header(ui, tl!("In memory"), Some(tl!("Made in RustGIS: samples, drawings and tool outputs")), t),
        }
        for item in items {
            match item {
                Item::Layer(l) => {
                    layer_row(app, ui, l, scale, false, t);
                }
                Item::Tile(i, tile) => {
                    tile_row(app, ui, i, [false, false], false, tile, t);
                }
            }
            n += 1;
        }
    }
    n
}

/// The Selection view: the feature layers that can be selected, then those that can't, each
/// with its selected feature count (rasters and web tile layers are never selected). Returns how
/// many rows it lists.
fn selection_groups(app: &mut RustGisApp, ui: &mut Ui, layers: &[Layer], shows: &dyn Fn(&str) -> bool, t: &Tokens) -> usize {
    let mut n = 0;
    for (selectable, title) in [(true, "Selectable"), (false, "Not Selectable")] {
        let rows: Vec<&Layer> = layers.iter().filter(|l| !l.is_raster() && l.selectable == selectable && shows(&l.name)).collect();
        if rows.is_empty() {
            continue;
        }
        group_header(ui, tl!(title), None, t);
        for l in rows {
            selection_row(app, ui, l, t);
            n += 1;
        }
    }
    n
}

/// The active layer's row (the one the Style and Data tabs act on) among those picked: a thin
/// outline, as a file browser marks the item with focus.
fn active_outline(ui: &Ui, r: Rect, active: bool, t: &Tokens) {
    if active {
        let stroke = Stroke::new(1.0, t.accent);
        ui.painter().rect_stroke(r.shrink2(vec2(4.0, 1.0)), CornerRadius::same(5), stroke, egui::StrokeKind::Inside);
    }
}

/// A click on a layer's row: alone makes it the only layer picked, with Ctrl or Command it joins
/// or leaves the layer selection, with Shift the rows between the last one clicked and this one
/// are picked (once the pane has drawn them: `resolve_layer_range`).
fn click_layer(app: &mut RustGisApp, ui: &Ui, id: u32) {
    let (shift, toggle) = ui.input(|i| (i.modifiers.shift, i.modifiers.command));
    if shift {
        app.ui.layer_range = Some(id);
        return;
    }
    let mode = if toggle { "toggle" } else { "replace" };
    let _ = app.run("layer.select", json!({"layer": id, "mode": mode}));
    app.ui.layer_anchor = Some(id);
}

/// Picks the rows from the anchor to the layer a Shift+click was made on, in the order the pane
/// lists them (collapsed groups' layers and filtered ones are not listed, so not picked); the
/// layer clicked ends up active. Without a listed anchor, only that layer.
fn resolve_layer_range(app: &mut RustGisApp) {
    let Some(to) = app.ui.layer_range.take() else { return };
    let rows = &app.ui.layer_rows;
    let from = app.ui.layer_anchor.or(app.session.active_layer);
    let span = match (from.and_then(|f| rows.iter().position(|r| *r == f)), rows.iter().position(|r| *r == to)) {
        (Some(a), Some(b)) if a <= b => rows[a..=b].to_vec(),
        (Some(a), Some(b)) => rows[b..=a].iter().rev().copied().collect(),
        _ => vec![to],
    };
    let _ = app.run("layer.select", json!({"layer": span}));
    if app.ui.layer_anchor.is_none() {
        app.ui.layer_anchor = from;
    }
}

/// A layer's row in the Selection view: a box for whether it can be selected
/// (`layer.selectable`), its name, and how many of its features are selected with a ✕ that clears
/// them (`select.rows`). A click makes it the active layer; right-click opens its menu.
fn selection_row(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, t: &Tokens) {
    app.ui.layer_rows.push(l.id);
    let count = l.selection.len();
    // The name starts at 48 and stops short of the count and its ✕.
    let counted = if count > 0 { 22.0 + 4.0 + crate::widgets::text_w(ui, &count.to_string(), regular(12.0)) + 8.0 } else { 0.0 };
    let color = if l.selectable { t.text } else { t.text_disabled };
    let name = row_name(ui, crate::i18n::shaped(&l.name), regular(12.5), ui.available_width() - 48.0 - 8.0 - counted);
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), name.row_h), Sense::click());
    let cy = r.min.y + 13.0;
    let picked = app.ui.layer_picked.contains(&l.id);
    if picked {
        ui.painter().rect_filled(r.shrink2(vec2(4.0, 1.0)), CornerRadius::same(5), t.selection);
    } else if resp.hovered() {
        ui.painter().rect_filled(r.shrink2(vec2(4.0, 1.0)), CornerRadius::same(5), t.hover);
    }
    active_outline(ui, r, app.session.active_layer == Some(l.id), t);
    // Lined up with the other views' checkboxes and names.
    let cb = Rect::from_center_size(pos2(r.min.x + 33.0, cy), vec2(14.0, 14.0));
    let cb_resp = ui.interact(hit(cb), egui::Id::unique(("layer_selectable", l.id)), Sense::click());
    cb_resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, l.selectable, tl!("Selectable")));
    visibility_box(ui, cb, l.selectable, t);
    // Only the map's interactive selection reads it: the tools that name a layer (Select By
    // Attributes, Select Layer By Location, the attribute table) select in any layer.
    if cb_resp.on_hover_text(tl!("Selectable on the map: the Select tool picks its features")).clicked() {
        let _ = app.run("layer.selectable", json!({"layer": l.id}));
    }
    if count > 0 {
        let cr = Rect::from_center_size(pos2(r.max.x - 8.0 - 11.0, cy), vec2(22.0, 22.0));
        let clear = ui.interact(cr, egui::Id::unique(("layer_selection_clear", l.id)), Sense::click());
        clear.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tl!("Clear selection")));
        if clear.hovered() {
            ui.painter().rect_filled(cr, CornerRadius::same(5), t.hover);
        }
        icons::paint(ui.painter(), cr.shrink(5.0), "close", t.text_dim, t.accent);
        if clear.on_hover_text(tl!("Clear selection")).clicked() {
            let _ = app.run("select.rows", json!({"layer": l.id, "rows": []}));
        }
        let ink = t.row_dim(picked);
        let g = ui.painter().layout_no_wrap(count.to_string(), regular(12.0), ink);
        ui.painter().galley(pos2(cr.min.x - 4.0 - g.size().x, cy - g.size().y / 2.0), g, ink);
    }
    let elided = name.elided;
    name.paint(ui, r, r.min.x + 48.0, color);
    let tip = match (elided, count > 0) {
        (true, true) => Some(format!("{}\n{}", crate::i18n::shaped(&l.name), selected_text(count))),
        (true, false) => Some(crate::i18n::shaped(&l.name)),
        (false, true) => Some(selected_text(count)),
        (false, false) => None,
    };
    let resp = match tip {
        Some(tip) => resp.on_hover_text(tip),
        None => resp,
    };
    if resp.clicked() {
        click_layer(app, ui, l.id);
    }
    crate::widgets::show_context_menu(&resp, |ui| layer_menu(app, ui, l, false));
}

/// "{n} selected", a Selection view row's hover text.
fn selected_text(n: usize) -> String {
    crate::i18n::fmt("{n} selected", &[("n", &n.to_string())])
}

fn service_group_row(
    app: &mut RustGisApp,
    ui: &mut Ui,
    group: &rustgis_engine::map::ServiceGroup,
    layers: &[Layer],
    scale: f64,
    t: &Tokens,
) {
    let q = filter_query(&app.ui.layer_filter);
    let filtering = !q.is_empty();
    let mut children: Vec<&Layer> = layers.iter().filter(|l| group.children.iter().any(|c| c.layer == l.id)).collect();
    children.sort_by_cached_key(|l| (l.name.to_lowercase(), l.id));
    ui.push_id(("service_group", group.id), |ui| {
        // Laid out as a layer row: the arrow, the box, the icon and the name (two lines at most)
        // in the same places.
        let name = row_name(ui, crate::i18n::shaped(&group.name), semibold(12.5), ui.available_width() - NAME_X - 8.0);
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), name.row_h), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &group.name));
        if resp.hovered() {
            ui.painter().rect_filled(r.shrink2(vec2(4.0, 1.0)), CornerRadius::same(5), t.hover);
        }
        let cy = r.min.y + 13.0;
        let ar = Rect::from_center_size(pos2(r.min.x + 16.0, cy), vec2(14.0, 14.0));
        icons::paint(ui.painter(), ar, if group.expanded { "chevron_down" } else { "chevron_right" }, t.text_dim, t.accent);
        // `interact` takes the id as it is (not under the `push_id`): each group's own.
        let arrow = ui.interact(hit(ar), egui::Id::unique(("group_expand", group.id)), Sense::click());
        let visible = !children.is_empty() && children.iter().all(|l| l.visible);
        let cb = Rect::from_center_size(pos2(r.min.x + 33.0, cy), vec2(14.0, 14.0));
        let cb_resp = ui.interact(hit(cb), egui::Id::unique(("group_visible", group.id)), Sense::click());
        cb_resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, visible, tl!("Show or hide")));
        visibility_box(ui, cb, visible, t);
        icons::paint(ui.painter(), Rect::from_center_size(pos2(r.min.x + 57.0, cy), vec2(18.0, 16.0)), "map", t.icon, t.accent);
        let elided = name.elided;
        name.paint(ui, r, r.min.x + NAME_X, t.text);
        if cb_resp.on_hover_text(tl!("Show or hide")).clicked() {
            let _ = app.run("service.group", json!({"group":group.id,"visible":!visible}));
        } else if arrow.clicked() || resp.double_clicked() {
            let _ = app.run("service.group", json!({"group":group.id,"expanded":!group.expanded}));
        }
        let resp = if elided { resp.on_hover_text(crate::i18n::shaped(&group.name)) } else { resp };
        resp.context_menu(|ui| {
            if ui.add_enabled(app.ui.service_import.is_none(), egui::Button::new(tl!("Refresh"))).clicked() {
                let _ = app.run("ui.refreshService", json!({"group":group.id}));
                ui.close();
            }
            if ui.button(tl!("Rename…")).clicked() {
                let _ = app.run("ui.dialog", json!({"name":"renameServiceGroup"}));
                app.dialogs.layer = group.id.to_string();
                app.dialogs.text = group.name.clone();
                ui.close();
            }
            if ui.button(tl!("Remove")).clicked() {
                let _ = app.run("service.group", json!({"group":group.id,"remove":true}));
                ui.close();
            }
        });
        if group.expanded || filtering {
            ui.indent("children", |ui| {
                for layer in children.iter().filter(|l| filter_shows(&q, &l.name)) {
                    layer_row(app, ui, layer, scale, false, t);
                }
            });
        }
    });
}

/// A layer group's row (#413): its arrow folds it, its box shows or hides its layers together,
/// and right-click renames it, sets its transparency, indents, outdents, ungroups or removes it.
/// Under it, indented, its layers and subgroups (#836) in drawing order; `depth` is its level (1
/// at the top). With `reorder` the row drags the whole group, and it and its layers' rows join
/// `rows`, where layers drop (see [`layer_drop`]).
fn layer_group_row(
    app: &mut RustGisApp,
    ui: &mut Ui,
    group: &rustgis_engine::map::LayerGroup,
    layers: &[Layer],
    scale: f64,
    reorder: bool,
    rows: &mut Vec<DropRow>,
    depth: usize,
    t: &Tokens,
) {
    let q = filter_query(&app.ui.layer_filter);
    let filtering = !q.is_empty();
    ui.push_id(("layer_group", group.id), |ui| {
        let name = row_name(ui, crate::i18n::shaped(&group.name), semibold(12.5), ui.available_width() - NAME_X - 8.0);
        let sense = crate::widgets::reorder_sense(ui, reorder);
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), name.row_h), sense);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &group.name));
        if crate::widgets::reorder_drag(ui, &resp, reorder) {
            egui::DragAndDrop::set_payload(ui.ctx(), DraggedLayer(group.id));
        }
        let dragging = egui::DragAndDrop::payload::<DraggedLayer>(ui.ctx()).is_some_and(|d| d.0 == group.id);
        rows.push(DropRow { id: group.id, rect: r, group: group.parent, header: true });
        if resp.hovered() || dragging {
            ui.painter().rect_filled(r.shrink2(vec2(4.0, 1.0)), CornerRadius::same(5), t.hover);
        }
        let cy = r.min.y + 13.0;
        let ar = Rect::from_center_size(pos2(r.min.x + 16.0, cy), vec2(14.0, 14.0));
        icons::paint(ui.painter(), ar, if group.expanded { "chevron_down" } else { "chevron_right" }, t.text_dim, t.accent);
        let arrow = ui.interact(hit(ar), egui::Id::unique(("layer_group_expand", group.id)), Sense::click());
        let cb = Rect::from_center_size(pos2(r.min.x + 33.0, cy), vec2(14.0, 14.0));
        let cb_resp = ui.interact(hit(cb), egui::Id::unique(("layer_group_visible", group.id)), Sense::click());
        cb_resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, group.visible, tl!("Show or hide")));
        visibility_box(ui, cb, group.visible, t);
        icons::paint(ui.painter(), Rect::from_center_size(pos2(r.min.x + 57.0, cy), vec2(18.0, 16.0)), "contents", t.icon, t.accent);
        let elided = name.elided;
        // Dimmed when it, or a group holding it, is hidden or out of its range.
        let draws = app.session.map().group_chain(group.id).iter().all(|g| g.visible && g.in_scale_range(scale));
        name.paint(ui, r, r.min.x + NAME_X, if draws { t.text } else { t.text_disabled });
        if cb_resp.on_hover_text(tl!("Show or hide the group's layers")).clicked() {
            let _ = app.run("group.set", json!({"group": group.id, "visible": !group.visible}));
        } else if arrow.clicked() || resp.double_clicked() {
            let _ = app.run("group.expand", json!({"group": group.id}));
        }
        let resp = if elided { resp.on_hover_text(crate::i18n::shaped(&group.name)) } else { resp };
        crate::widgets::show_context_menu(&resp, |ui| {
            if ui.button(if group.visible { tl!("Hide Group") } else { tl!("Show Group") }).clicked() {
                let _ = app.run("group.set", json!({"group": group.id, "visible": !group.visible}));
                ui.close();
            }
            if ui.button(tl!("Rename…")).clicked() {
                let _ = app.run("ui.dialog", json!({"name": "renameGroup"}));
                app.dialogs.layer = group.id.to_string();
                app.dialogs.text = group.name.clone();
                ui.close();
            }
            let mut tr = group.transparency;
            ui.horizontal(|ui| {
                let input_label = ui.label(tl!("Transparency"));
                let r = ui
                    .add(egui::Slider::new(&mut tr, 0.0..=100.0).update_while_editing(false).suffix(" %").integer())
                    .labelled_by(input_label.id);
                if r.drag_stopped() || (crate::widgets::changed(&r) && !r.dragged()) {
                    let _ = app.run("group.set", json!({"group": group.id, "transparency": tr}));
                }
            });
            if (group.min_scale.is_some() || group.max_scale.is_some()) && ui.button(tl!("Clear Visibility Range")).clicked() {
                let _ = app.run("group.scaleRange", json!({"group": group.id}));
                ui.close();
            }
            ui.separator();
            // Not while the list is filtered: the group would move among hidden rows.
            let tip = tl!("Into the group just above it, as its last item");
            let indents = reorder && can_indent(app.session.map(), Outline::Group(group.id));
            if ui.add_enabled(indents, egui::Button::new(tl!("Indent"))).on_hover_text(tip).clicked() {
                let _ = app.run("group.indent", json!({"group": group.id}));
                ui.close();
            }
            let tip = tl!("Out of the group it is in, just below that group");
            if ui.add_enabled(reorder && group.parent.is_some(), egui::Button::new(tl!("Outdent"))).on_hover_text(tip).clicked() {
                let _ = app.run("group.outdent", json!({"group": group.id}));
                ui.close();
            }
            ui.separator();
            if ui.button(tl!("Copy Group")).clicked() {
                copy_layers(app, json!({"group": group.id}));
                ui.close();
            }
            if ui.add_enabled(app.session.layer_clipboard.is_some(), egui::Button::new(paste_label(app))).clicked() {
                let _ = app.run("layer.paste", json!({"group": group.id}));
                ui.close();
            }
            // The group, its subgroups and their layers, in one layer file (#2870).
            if ui.button(tl!("Save Group File…")).clicked() {
                let _ = app.run("ui.saveItem", json!({"kind": "layer", "group": group.id}));
                ui.close();
            }
            ui.separator();
            if ui.button(tl!("Ungroup")).clicked() {
                let _ = app.run("group.ungroup", json!({"group": group.id}));
                ui.close();
            }
            if ui.button(tl!("Remove")).clicked() {
                let _ = app.run("group.remove", json!({"group": group.id}));
                ui.close();
            }
        });
        if group.expanded || filtering {
            let items = app.session.map().outline(Some(group.id));
            // A name matching here or above lists all that is inside.
            let all = group_shows(app.session.map(), group.id, &q);
            ui.indent("children", |ui| {
                for item in items {
                    match item {
                        Outline::Layer(id) => {
                            let Some(layer) = layers.iter().find(|l| l.id == id) else { continue };
                            if all || filter_shows(&q, &layer.name) {
                                let rect = layer_row(app, ui, layer, scale, reorder, t);
                                rows.push(DropRow { id, rect, group: Some(group.id), header: false });
                            }
                        }
                        Outline::Group(sub) => {
                            let Some(sub) = app.session.map().group(sub).cloned() else { continue };
                            if depth < MAX_GROUP_DEPTH && (all || group_listed(app.session.map(), sub.id, &q)) {
                                layer_group_row(app, ui, &sub, layers, scale, reorder, rows, depth + 1, t);
                            }
                        }
                    }
                }
            });
        }
    });
}

/// Whether the drawing order view lists a layer group under the filter `q` (empty: all): its
/// name, a group's holding it ([`group_shows`]), or one of its layers' or subgroups' names.
fn group_listed(m: &Map, group: u32, q: &str) -> bool {
    group_shows(m, group, q)
        || m.group_layers(group).iter().filter_map(|id| m.layer(*id)).any(|l| filter_shows(q, &l.name))
        || m.subgroups(group).iter().filter_map(|g| m.group(*g)).any(|g| filter_shows(q, &g.name))
}

/// A group's name with the names of the groups holding it, outermost first: "Base map ›
/// Hydrography" (#836).
fn group_path(m: &Map, group: u32) -> String {
    let names: Vec<&str> = m.group_chain(group).iter().rev().map(|g| g.name.as_str()).collect();
    names.join(" › ")
}

/// The layer a row drag carries (egui's drag-and-drop payload).
#[derive(Clone, Copy)]
struct DraggedLayer(u32);

/// A web tile layer row being dragged (its index among the map's tile layers).
struct DraggedTile(usize);

/// A row of the drawing order view a dragged layer can drop on: a layer's or a layer group's
/// `header`, with the `group` it is in (a layer's own group; a header's, the group holding that
/// one).
#[derive(Clone, Copy)]
struct DropRow {
    id: u32,
    rect: Rect,
    group: Option<u32>,
    header: bool,
}

/// Dragging a layer or layer group row over the list: marks where it would drop and, on release,
/// puts it there in one undo step. Dropped above a row, it goes in the group that row is in
/// (none at the top level), just above it; dropped onto a group's row, it goes in that group at
/// its end nearest where it was (`layer.group`, `group.setParent`). Released anywhere but over
/// the rows, the drag does nothing.
fn layer_drop(app: &mut RustGisApp, ui: &Ui, rows: &[DropRow], t: &Tokens) {
    let Some(dragged) = egui::DragAndDrop::payload::<DraggedLayer>(ui.ctx()) else { return };
    let Some(from) = rows.iter().position(|r| r.id == dragged.0) else { return };
    let view = ui.clip_rect();
    let Some(pointer) = ui.ctx().pointer_interact_pos().filter(|p| view.contains(*p)) else { return };
    // Near the top or bottom edge the list scrolls, faster the closer the pointer is.
    crate::mapview::edge_scroll(ui, view, pointer, true);
    // Only the layer rows take a drop: not the map's name above them, the basemap or a table below.
    let (Some(first), Some(last)) = (rows.first(), rows.last()) else { return };
    if pointer.y < first.rect.min.y || pointer.y > last.rect.max.y {
        return;
    }
    let released = ui.input(|i| i.pointer.any_released());
    let m = app.session.map();
    let moving_group = m.group(dragged.0).is_some();
    // Where it is: a layer's group, or the group holding a group.
    let current = if moving_group { m.group(dragged.0).and_then(|g| g.parent) } else { m.group_of(dragged.0).map(|g| g.id) };
    // A dragged group with its subgroups, which it can't go into, and the layers moving with it.
    let mut subtree = vec![dragged.0];
    let moving = if moving_group {
        subtree.extend(m.subgroups(dragged.0));
        m.group_layers(dragged.0)
    } else {
        vec![dragged.0]
    };
    // The topmost layer of a group, the moving ones left out. When they were all it had, the
    // next layer below them, if it is still in `into` (else none: the end of `into`).
    let top_of = |g: u32, into: Option<u32>| {
        let members = m.group_layers(g);
        let start = m.layers.iter().position(|l| members.contains(&l.id))?;
        m.layers.iter().skip(start).map(|l| l.id).find(|id| !moving.contains(id)).filter(|id| into.is_none_or(|p| m.layer_in(*id, p)))
    };
    // Onto the middle of another group's row: into that group, at its end nearest the layer or
    // group; onto the row of the group it is in, or of itself or one of its subgroups, nothing.
    if let Some(h) = rows
        .iter()
        .find(|r| r.header && pointer.y > r.rect.min.y + r.rect.height() / 4.0 && pointer.y < r.rect.max.y - r.rect.height() / 4.0)
    {
        if Some(h.id) == current || subtree.contains(&h.id) {
            return;
        }
        ui.painter().rect_stroke(
            h.rect.shrink2(vec2(4.0, 1.0)),
            CornerRadius::same(5),
            Stroke::new(2.0, t.accent),
            egui::StrokeKind::Inside,
        );
        if released {
            let _ = if moving_group {
                app.run("group.setParent", json!({"group": dragged.0, "parent": h.id}))
            } else {
                app.run("layer.group", json!({"layer": dragged.0, "group": h.id}))
            };
        }
        return;
    }
    // The entire block, including its expanded legend, has balanced above/below halves.
    let gap = rows.iter().position(|r| pointer.y < r.rect.center().y).unwrap_or(rows.len());
    let below = rows.get(gap);
    // Above a row is in the group that row is in; at the end, in none.
    let into = below.and_then(|r| r.group);
    // The layer the drop goes above (a group's row stands for its topmost layer); none at the end.
    let before = below.and_then(|r| if r.header { top_of(r.id, into) } else { Some(r.id) });
    if moving_group {
        // A group's own rows run from its header to its subgroups' last layer; next to them it
        // stays put.
        let own = |r: &DropRow| if r.header { subtree.contains(&r.id) } else { r.group.is_some_and(|g| subtree.contains(&g)) };
        let end = rows.iter().rposition(own).unwrap_or(from);
        if (gap >= from && gap <= end + 1) || into.is_some_and(|g| subtree.contains(&g)) {
            return;
        }
    } else if into == current && (gap == from || gap == from + 1) {
        return;
    }
    let line = match below {
        Some(r) => Some((r.rect.min.y, r.rect)),
        None => rows.last().map(|r| (r.rect.max.y, r.rect)),
    };
    if let Some((y, r)) = line {
        // Indented as the row it goes above.
        let x = match (into, below) {
            (Some(_), Some(b)) => b.rect.min.x,
            _ => first.rect.min.x,
        };
        ui.painter().line_segment([pos2(x + 8.0, y), pos2(r.max.x - 8.0, y)], Stroke::new(2.0, t.accent));
    }
    if !released {
        return;
    }
    let _ = if moving_group {
        app.run("group.setParent", json!({"group": dragged.0, "parent": into, "before": before}))
    } else {
        app.run("layer.group", json!({"layer": dragged.0, "group": into, "before": before}))
    };
}

/// Dragging a web tile layer's row over the list: marks where it would drop and, on release,
/// puts it there in the drawing order of all the map's layers (`map.setTiles` `to`). It never
/// goes into a group: a group's layers count as one row, its header's.
fn tile_drop(app: &mut RustGisApp, ui: &Ui, rows: &[DropRow], tile_rows: &[(usize, Rect)], t: &Tokens) {
    let Some(dragged) = egui::DragAndDrop::payload::<DraggedTile>(ui.ctx()) else { return };
    let view = ui.clip_rect();
    let Some(pointer) = ui.ctx().pointer_interact_pos().filter(|p| view.contains(*p)) else { return };
    let m = app.session.map();
    let order = m.stack();
    let Some(from) = order.iter().position(|d| *d == Drawn::Tile(dragged.0)) else { return };
    // Each top-level row with its place in the drawing order: a layer's, a group's topmost
    // layer's (its subgroups' rows count with it), a tile layer's.
    let layer_at = |id: u32| m.layer_index(id).and_then(|i| order.iter().position(|d| *d == Drawn::Layer(i)));
    let top_of = |g: u32| m.group_layers(g).first().copied();
    let mut places: Vec<(usize, Rect)> = rows
        .iter()
        .filter(|r| r.group.is_none())
        .filter_map(|r| layer_at(if r.header { top_of(r.id)? } else { r.id }).map(|at| (at, r.rect)))
        .chain(tile_rows.iter().filter_map(|(i, rect)| order.iter().position(|d| *d == Drawn::Tile(*i)).map(|at| (at, *rect))))
        .collect();
    places.sort_by(|a, b| a.1.min.y.total_cmp(&b.1.min.y));
    let (Some(first), Some(last)) = (places.first().map(|p| p.1), places.last().map(|p| p.1)) else { return };
    // A group's layers (expanded under its header) count with the group: the pointer over them
    // drops below the group.
    let bottom = rows.iter().map(|r| r.rect.max.y).fold(last.max.y, f32::max);
    if pointer.y < first.min.y || pointer.y > bottom {
        return;
    }
    let gap = places.iter().position(|(_, r)| pointer.y < r.center().y).unwrap_or(places.len());
    // The place among the other layers: that of the row below the gap, one less past itself.
    let to = places.get(gap).map_or(order.len() - 1, |(at, _)| if *at > from { at - 1 } else { *at });
    if to == from {
        return;
    }
    let (y, r) = match places.get(gap) {
        Some((_, r)) => (r.min.y, *r),
        None => (bottom, last),
    };
    ui.painter().line_segment([pos2(first.min.x + 8.0, y), pos2(r.max.x - 8.0, y)], Stroke::new(2.0, t.accent));
    if ui.input(|i| i.pointer.any_released()) {
        let _ = app.run("map.setTiles", json!({"index": dragged.0, "to": to}));
    }
}

/// A layer row's visibility checkbox, ticked when the layer is shown.
fn visibility_box(ui: &Ui, cb: Rect, visible: bool, t: &Tokens) {
    ui.painter().rect_filled(cb, CornerRadius::same(3), if visible { t.accent } else { t.input });
    ui.painter().rect_stroke(
        cb,
        CornerRadius::same(3),
        Stroke::new(1.0, if visible { t.accent } else { t.input_border }),
        egui::StrokeKind::Inside,
    );
    if visible {
        ui.painter().add(egui::Shape::line(
            vec![cb.min + vec2(3.0, 7.0), cb.min + vec2(6.0, 10.0), cb.min + vec2(11.0, 4.0)],
            Stroke::new(1.8, egui::Color32::WHITE),
        ));
    }
}

/// A web tile layer's row (index `i` of `count`, top first as the map lists them): a click picks
/// it (`map.selectTiles`: the Selected in Layers pop-up mode identifies it); its checkbox
/// shows or hides it; right-click zooms to it (known bounds, an archive or GeoTIFF), sets its
/// opacity, moves it up or down (not with `reorder` off: the list is filtered), or removes it.
fn tile_row(app: &mut RustGisApp, ui: &mut Ui, i: usize, moves: [bool; 2], reorder: bool, tile: &TileLayer, t: &Tokens) -> Rect {
    let name = crate::i18n::shaped(&tile.name);
    let mut shown = if tile.overlay { format!("{name} · {}", tl!("overlay")) } else { name };
    let disk = disk_note(app, None, Some(i));
    if let Some((note, _, _)) = disk.as_ref().filter(|(note, _, _)| !note.is_empty()) {
        shown = format!("{shown}  {note}");
    }
    let name = row_name(ui, shown.clone(), regular(12.5), ui.available_width() - NAME_X - 8.0);
    let sense = crate::widgets::reorder_sense(ui, reorder);
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), name.row_h), sense);
    // Named for screen readers as a layer's row is.
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &tile.name));
    // Dragged to another place in the drawing order, as a layer's row is.
    if crate::widgets::reorder_drag(ui, &resp, reorder) {
        egui::DragAndDrop::set_payload(ui.ctx(), DraggedTile(i));
    }
    let dragging = egui::DragAndDrop::payload::<DraggedTile>(ui.ctx()).is_some_and(|d| d.0 == i);
    // Picked, it looks as an active layer's row does.
    let picked = app.session.selected_tile() == Some(i);
    if picked {
        ui.painter().rect_filled(r.shrink2(vec2(4.0, 1.0)), CornerRadius::same(5), t.selection);
    } else if resp.hovered() || dragging {
        ui.painter().rect_filled(r.shrink2(vec2(4.0, 1.0)), CornerRadius::same(5), t.hover);
    }
    active_outline(ui, r, picked, t);
    // Lined up with the layer rows' arrows, checkboxes, icons and names.
    let cy = r.min.y + 13.0;
    // A WMS or WMTS layer's legend, a vector archive's source layers, open under it, as a feature
    // layer's classes do.
    let has_legend = !tile.legends.is_empty();
    let sources = rustgis_engine::render::tile_source_layers(tile).filter(|n| !n.is_empty());
    let expands = has_legend || sources.is_some();
    let ar = Rect::from_center_size(pos2(r.min.x + 16.0, cy), vec2(14.0, 14.0));
    if expands {
        icons::paint(ui.painter(), ar, if tile.expanded { "chevron_down" } else { "chevron_right" }, t.text_dim, t.accent);
    }
    let ar_resp = expands.then(|| {
        let r = ui.interact(hit(ar), egui::Id::unique(("tile_expand", i)), Sense::click());
        let what = match (tile.expanded, has_legend, sources.is_some()) {
            (true, true, true) => tl!("Hide legend and source layers"),
            (false, true, true) => tl!("Show legend and source layers"),
            (true, true, false) => tl!("Hide legend"),
            (false, true, false) => tl!("Show legend"),
            (true, false, _) => tl!("Hide source layers"),
            (false, false, _) => tl!("Show source layers"),
        };
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, what));
        r
    });
    let mut x = r.min.x + 26.0;
    let cb = Rect::from_center_size(pos2(x + 7.0, cy), vec2(14.0, 14.0));
    let cb_resp = ui.interact(hit(cb), egui::Id::unique(("tile_vis", i)), Sense::click()).on_hover_text(tl!("Show or hide"));
    visibility_box(ui, cb, tile.visible, t);
    x += 22.0;
    icons::paint(ui.painter(), Rect::from_center_size(pos2(x + 9.0, cy), vec2(18.0, 16.0)), "basemap", t.icon, t.accent);
    x += 24.0;
    // Unavailable archives are red; otherwise grey when hidden, transparent, or outside the
    // slider's step (the box still shows the choice to show it).
    let color = if tile.error.is_some() || disk.as_ref().is_some_and(|(_, _, tint)| *tint == Some(true)) {
        t.red
    } else if disk.as_ref().is_some_and(|(_, _, tint)| *tint == Some(false)) {
        t.amber
    } else if tile.draws() && tile.opacity > 0.0 {
        t.text
    } else {
        t.text_disabled
    };
    let elided = name.elided;
    name.paint(ui, r, x, color);
    let mut action: Option<(&str, Value)> = None;
    if cb_resp.clicked() {
        action = Some(("map.setTiles", json!({"index": i, "visible": !tile.visible})));
    } else if ar_resp.is_some_and(|a| a.clicked()) {
        action = Some(("map.expandTiles", json!({"index": i})));
    } else if resp.clicked() && (!picked || crate::graphicformat::selected(app).is_some()) {
        action = Some(("map.selectTiles", json!({"index": i})));
    }
    let mut hover = if elided { format!("{shown}\n{}", tile.url) } else { tile.url.clone() };
    if let Some(error) = &tile.error {
        hover.push('\n');
        hover.push_str(error);
    }
    if let Some((_, detail, _)) = &disk {
        hover.push('\n');
        hover.push_str(detail);
    }
    let resp = resp.on_hover_text(hover);
    let mut format = false;
    crate::widgets::show_context_menu(&resp, |ui| {
        service_login_menu(app, ui, &tile.connection);
        if sources.is_some()
            && (app.session.active_layout.is_none() || crate::layoutview::detached(app) || app.mb.shown())
            && ui.button(tl!("Format source layers…")).clicked()
        {
            format = true;
            action = Some(("map.selectTiles", json!({"index": i})));
            ui.close();
        }
        // Stored bounds, an archive, a GeoTIFF or a TileJSON document say what the layer covers.
        if tile.bounds.is_some()
            || matches!(tile.kind, TileKind::PmTiles | TileKind::Cog)
            || rustgis_engine::cmd::tiles::coverage_in_tilejson(tile)
        {
            if ui.button(tl!("Zoom To Layer")).clicked() {
                action = Some(("map.zoomToTiles", json!({"index": i})));
                ui.close();
            }
            ui.separator();
        }
        ui.horizontal(|ui| {
            let input_label = ui.label(tl!("Opacity"));
            let mut o = tile.opacity * 100.0;
            let slider = ui.add(egui::Slider::new(&mut o, 0.0..=100.0).update_while_editing(false).suffix("%")).labelled_by(input_label.id);
            if slider.drag_stopped() || (crate::widgets::changed(&slider) && !slider.dragged()) {
                action = Some(("map.setTiles", json!({"index": i, "opacity": o / 100.0})));
            }
        });
        // The zooms a layer of tile addresses is drawn at, and its finest tiles (#4088); a style,
        // an archive or a GeoTIFF gives its own.
        if rustgis_engine::cmd::tiles::takes_zoom_range(tile) {
            ui.horizontal(|ui| {
                let max = rustgis_engine::map::tiles::MAX_ZOOM;
                // A drag's values are kept here until it ends, so it runs one command, one Undo step.
                let draft = ui.make_persistent_id(("tile zoom range", i));
                let (mut lo, mut hi) = ui.data(|d| d.get_temp::<(u8, u8)>(draft)).unwrap_or((tile.min_zoom, tile.max_zoom));
                ui.label(tl!("Zoom range"));
                let low = ui
                    .add(egui::DragValue::new(&mut lo).range(0..=hi).update_while_editing(false))
                    .on_hover_text(tl!("Minimum zoom: not drawn when zoomed out past it."));
                ui.label(tl!("to"));
                let high = ui
                    .add(egui::DragValue::new(&mut hi).range(lo..=max).update_while_editing(false))
                    .on_hover_text(tl!("Maximum zoom: its finest tiles, drawn larger when zoomed in past it."));
                if low.dragged() || high.dragged() {
                    ui.data_mut(|d| d.insert_temp(draft, (lo, hi)));
                } else {
                    ui.data_mut(|d| d.remove::<(u8, u8)>(draft));
                }
                // Only the end that was edited: a command run during a drag may have moved the other.
                let done = |r: &egui::Response| r.drag_stopped() || (crate::widgets::changed(r) && !r.dragged());
                if done(&low) && lo != tile.min_zoom {
                    action = Some(("map.setTiles", json!({"index": i, "minZoom": lo})));
                } else if done(&high) && hi != tile.max_zoom {
                    action = Some(("map.setTiles", json!({"index": i, "maxZoom": hi})));
                }
            });
        }
        crate::widgets::submenu(ui, &crate::i18n::fmt("Blend: {mode}", &[("mode", tl_raw!(tile.blend.label()))]), |ui| {
            for b in rustgis_engine::map::effects::Blend::ALL {
                if ui.radio(tile.blend == b, tl!(b.label())).clicked() {
                    action = Some(("map.setTiles", json!({"index": i, "blend": b.code()})));
                    ui.close();
                }
            }
        })
        .on_hover_text(tl!("How the layer's colours combine with the tile layers and basemap beneath."));
        // Greyed, lightened or changed in contrast (#5200), as a raster's Tone menu offers.
        crate::widgets::submenu(ui, tl!("Tone"), |ui| {
            if let Some(mut p) = crate::ribbon::tone_rows(ui, ("tiles", i as u64), tile.tone.clone()) {
                p["index"] = json!(i);
                action = Some(("layer.tone", p));
            }
        });
        // Shown only inside a polygon layer's shapes (#2530), as a layer's Masking menu offers.
        crate::widgets::submenu(ui, tl!("Masking"), |ui| {
            if ui.radio(tile.mask.is_none(), tl!("No mask")).clicked() {
                action = Some(("map.setTiles", json!({"index": i, "mask": null})));
                ui.close();
            }
            let polygons = app.session.map().layers.iter().filter(|l| l.geometry_type() == GeometryType::Polygon);
            for name in polygons.map(|l| l.name.clone()).collect::<Vec<_>>() {
                let on = tile.mask.as_deref().is_some_and(|m| m.eq_ignore_ascii_case(&name));
                if ui.radio(on, crate::i18n::shaped(&name)).clicked() {
                    action = Some(("map.setTiles", json!({"index": i, "mask": name})));
                    ui.close();
                }
            }
        });
        // Picture tiles drawn larger or smaller than their own pixels: blended, or each a block (#2804).
        // Only for pictures: not vector tiles, a style, or an archive holding vector tiles or not
        // read yet.
        if rustgis_engine::render::tile_draws_pictures(tile) == Ok(Some(true)) {
            use rustgis_engine::map::raster::Resampling;
            crate::widgets::submenu(ui, &crate::i18n::fmt("Resampling: {how}", &[("how", tl_raw!(tile.resampling.label()))]), |ui| {
                for r in Resampling::ALL {
                    if ui.radio(tile.resampling == r, tl!(r.label())).clicked() {
                        let code = if r == Resampling::Nearest { "nearest" } else { "bilinear" };
                        action = Some(("map.setTiles", json!({"index": i, "resampling": code})));
                        ui.close();
                    }
                }
            })
            .on_hover_text(tl!("How the layer's pictures are drawn when zoomed past or short of their own pixels: each pixel a crisp block, or blended smooth."));
        }
        // A layer its service draws on request: one picture of the view, or tiles (#1162).
        if tile.on_request() {
            let shown = if tile.single_image {
                tl!("Single image").to_string()
            } else if tile.sized_tiles() {
                crate::i18n::fmt("Tiles of {size} px", &[("size", &tile.tile_size.to_string())])
            } else {
                tl!("Tiles").to_string()
            };
            crate::widgets::submenu(ui, &crate::i18n::fmt("Draw as: {how}", &[("how", &shown)]), |ui| {
                if ui.radio(tile.single_image, tl!("Single image")).on_hover_text(tl!("One picture of the view: symbols and labels aren't cut at tile edges, and the service is asked once a view. Drawn in tiles on the globe, on a tilted map, or in a projection the service doesn't offer.")).clicked() {
                    action = Some(("map.setTiles", json!({"index": i, "singleImage": true})));
                    ui.close();
                }
                if tile.sized_tiles() {
                    for side in [256u32, 512, 1024] {
                        let label = crate::i18n::fmt("Tiles of {size} px", &[("size", &side.to_string())]);
                        if ui.radio(!tile.single_image && tile.tile_size == side, label).clicked() {
                            action = Some(("map.setTiles", json!({"index": i, "singleImage": false, "tileSize": side})));
                            ui.close();
                        }
                    }
                } else if ui.radio(!tile.single_image, tl!("Tiles")).clicked() {
                    action = Some(("map.setTiles", json!({"index": i, "singleImage": false})));
                    ui.close();
                }
            })
            .on_hover_text(tl!("Whether the service is asked for one picture of the view or for tiles."));
        }
        ui.separator();
        if ui.add_enabled(reorder && moves[0], egui::Button::new(tl!("Move up"))).clicked() {
            action = Some(("map.setTiles", json!({"index": i, "move": "up"})));
            ui.close();
        }
        if ui.add_enabled(reorder && moves[1], egui::Button::new(tl!("Move down"))).clicked() {
            action = Some(("map.setTiles", json!({"index": i, "move": "down"})));
            ui.close();
        }
        if crate::extracttiles::remote(tile) && ui.button(tl!("Extract PMTiles…")).clicked() {
            action = Some(("ui.dialog", json!({"name":"extractTiles","index":i})));
            ui.close();
        }
        // Its raster tiles over the view, as a GeoTIFF placed on the ground.
        // Not a vector archive (one whose source layers its header names), and not in the web
        // app (which downloads), which has no thread to fetch the tiles on.
        if matches!(tile.kind, TileKind::Raster | TileKind::PmTiles | TileKind::MbTiles)
            && sources.is_none()
            && app.services.download.is_none()
            && ui.button(tl!("Export Raster…")).clicked()
        {
            action = Some(("ui.exportRaster", json!({"tiles": i})));
            ui.close();
        }
        #[cfg(not(target_arch = "wasm32"))]
        if tile.archive_file().is_some() {
            if ui
                .button(tl!("Reload Data"))
                .on_hover_text(tl!("Manually reread this archive from disk without changing its presentation. Undo cannot restore overwritten file contents."))
                .clicked()
            {
                action = Some(("map.reloadTiles", json!({"index": i})));
                ui.close();
            }
            if ui.button(tl!("Repair Data Source…")).clicked() {
                action = Some(("ui.dialog", json!({"name": "repairTiles", "index": i})));
                ui.close();
            }
        }
        if ui.button(tl!("Remove")).clicked() {
            action = Some(("map.removeTiles", json!({"index": i})));
            ui.close();
        }
    });
    if has_legend && tile.expanded {
        crate::tilelegend::show(app, ui, i, tile, t);
    }
    if let Some(names) = sources.filter(|_| tile.expanded)
        && let Some(a) = source_layer_rows(ui, i, tile, &names, t)
    {
        action = Some(a);
    }
    if let Some((cmd, p)) = action
        && app.run(cmd, p).is_ok()
        && format
    {
        app.ui.open_right(crate::RightPane::Format);
    }
    r
}

/// A vector archive's source layers under its row (tile layer `i`), each with its checkbox; a
/// click switches one on or off (`map.setTiles` with the new `hiddenLayers`).
fn source_layer_rows(ui: &mut Ui, i: usize, tile: &TileLayer, names: &[String], t: &Tokens) -> Option<(&'static str, Value)> {
    let mut action = None;
    let legend = crate::tileformat::legend::samples(ui, i, tile, names);
    for (k, name) in names.iter().enumerate() {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
        let shown = !tile.hidden_layers.contains(name);
        let cb = Rect::from_center_size(pos2(r.min.x + crate::tilelegend::INDENT + 7.0, r.center().y), vec2(14.0, 14.0));
        let cb_resp = ui.interact(hit(cb), egui::Id::unique(("tile_source", i, k)), Sense::click());
        cb_resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, shown, name));
        visibility_box(ui, cb, shown, t);
        let color = if shown && tile.draws() { t.text } else { t.text_disabled };
        let rect = Rect::from_center_size(pos2(cb.max.x + 20.0, r.center().y), vec2(24.0, 16.0));
        if let Some(swatch) = legend.get(name) {
            swatch.show(ui, cb_resp.id.with("swatch"), rect, name, t);
        }
        let x = rect.max.x + 6.0;
        let clip = Rect::from_min_max(pos2(x, r.min.y), pos2(r.max.x - 8.0, r.max.y));
        ui.painter().with_clip_rect(clip).text(pos2(x, r.center().y), Align2::LEFT_CENTER, name, regular(11.5), color);
        if cb_resp.clicked() {
            let hidden: Vec<&str> = if shown {
                tile.hidden_layers.iter().map(String::as_str).chain([name.as_str()]).collect()
            } else {
                tile.hidden_layers.iter().map(String::as_str).filter(|h| h != name).collect()
            };
            action = Some(("map.setTiles", json!({"index": i, "hiddenLayers": hidden})));
        }
    }
    action
}

/// The hit target of a row's 14-point arrow or box at `at`: wider, and the first line's full
/// height, so a click near it lands.
fn hit(at: Rect) -> Rect {
    Rect::from_center_size(at.center(), vec2(at.width() + 4.0, 26.0))
}

/// Where a layer row's name starts: after the expand arrow, the visibility box and the symbol.
const NAME_X: f32 = 10.0 + 16.0 + 22.0 + 24.0;

/// A Layers pane row's name, laid out by [`row_name`].
struct RowName {
    galley: std::sync::Arc<egui::Galley>,
    /// The height of one of its lines.
    line_h: f32,
    /// The row's height: 26 points for one line, a line more for two.
    row_h: f32,
    /// The width it was given.
    room: f32,
    /// Whether some of it doesn't show (the tooltip then shows it whole).
    elided: bool,
}

/// A Layers pane row's name laid out in `room` points: on a second line when it doesn't fit (a
/// word too long for a line is broken anywhere), then cut with "…".
fn row_name(ui: &Ui, name: String, font: egui::FontId, room: f32) -> RowName {
    // Laid out in the room it is clipped to, so the two agree; a point at least.
    let room = room.max(1.0);
    let mut job = egui::text::LayoutJob::simple(name, font, egui::Color32::PLACEHOLDER, room);
    job.wrap.max_rows = 2;
    let galley = ui.painter().layout_job(job);
    let line_h = galley.size().y / galley.rows.len().max(1) as f32;
    let row_h = (galley.size().y + 26.0 - line_h).max(26.0);
    // Cut with "…", or (a glyph wider than the room) by the clip: either way, not all shows.
    let elided = galley.elided || galley.size().x > room + 0.5;
    RowName { galley, line_h, row_h, room, elided }
}

impl RowName {
    /// Paints the name from `x` in row `r`, its first line on the icons' line (13 points down),
    /// clipped to its room: never under the row's badge, count or the pane's edge.
    fn paint(self, ui: &Ui, r: Rect, x: f32, color: egui::Color32) {
        let clip = Rect::from_min_max(pos2(x, r.min.y), pos2(x + self.room, r.max.y));
        ui.painter().with_clip_rect(clip).galley(pos2(x, r.min.y + 13.0 - self.line_h / 2.0), self.galley, color);
    }
}

/// The changed-on-disk note for a layer or tile layer `tile` of the active map (the desktop app
/// watches linked files: see `diskwatch`), as `diskwatch::row_note` words it.
fn disk_note(app: &RustGisApp, layer: Option<&Layer>, tile: Option<usize>) -> Option<(String, String, Option<bool>)> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if !app.watch_files {
            return None;
        }
        // As the notification decides it: a layer with no linked file (an editable GeoPackage
        // table) can't be relinked.
        let (status, repairable) = match (layer, tile) {
            (Some(l), _) => (crate::diskwatch::layer_status(app, l), l.linked_file().is_some()),
            (None, Some(i)) => (crate::diskwatch::tiles_status(app, i), true),
            (None, None) => return None,
        };
        crate::diskwatch::row_note(&status, repairable)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (app, layer, tile);
        None
    }
}

/// The note after a layer's name, its details and tint, as [`disk_note`] gives them. A layer read
/// whole from a Shapefile, GeoJSON file or GeoParquet it publishes to (`source.publish`) also says whether it
/// holds edits the file lacks (`syncmark`). A change on disk with no edits points to adding the
/// file again (and Source File State), not Reload Data, which can't read it again; with edits,
/// Publish to Source refuses to overwrite the change and Export Features keeps them.
pub(crate) fn layer_note(app: &mut RustGisApp, l: &Layer, ctx: &egui::Context) -> Option<(String, String, Option<bool>)> {
    let note = file_note(app, l, ctx);
    linked_note(l, note)
}

/// [`layer_note`] before "(linked)": what [`disk_note`] and `syncmark` say.
fn file_note(app: &mut RustGisApp, l: &Layer, ctx: &egui::Context) -> Option<(String, String, Option<bool>)> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        use crate::diskwatch::Status;
        if !crate::diskwatch::publishes(l) || crate::diskwatch::reloadable(l) {
            return disk_note(app, Some(l), None);
        }
        let edited = crate::syncmark::edited(app, l, ctx) == Some(true);
        let status = if app.watch_files { crate::diskwatch::layer_status(app, l) } else { Status::Unchanged };
        let unpublished = tl!("This layer has edits its file doesn't have yet. Publish to Source writes them to the file.");
        match (status, edited) {
            (Status::Changed, true) => Some((
                tl!("(edits not published, changed on disk)").to_string(),
                tl!("This layer has edits its file doesn't have, and the file changed on disk since it was read. Publish to Source refuses rather than overwrite that change; Export Features keeps the edits in a new file.").to_string(),
                Some(false),
            )),
            (Status::Changed, false) => Some((
                tl!("(changed on disk)").to_string(),
                tl!("Changed on disk: the file may have changed since it was read. Add it again to see the change; Source File State checks it.").to_string(),
                Some(false),
            )),
            (Status::Unchanged | Status::Folder, true) => Some((tl!("(edits not published)").to_string(), unpublished.to_string(), None)),
            // Missing or unreadable: Publish refuses a file unlike its record, so edits can only be
            // exported until it's back.
            (status, edited) => crate::diskwatch::row_note(&status, false).map(|(note, detail, tint)| {
                let blocked = tl!("This layer has edits its file doesn't have. Publish to Source can't write them until the file is back as it was read; Export Features keeps them in a new file.");
                let detail = if edited { crate::i18n::fmt("{detail}\n{blocked}", &[("detail", &detail), ("blocked", blocked)]) } else { detail };
                (note, detail, tint)
            }),
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = ctx;
        disk_note(app, Some(l), None)
    }
}

/// "(linked)" for a layer read in place from a local file (#2350), with the file and what linking
/// means, joined with `other` (a change on disk): "(linked, changed on disk)". A layer streamed
/// from a service or a database has no file and says nothing; a raster is always linked, so it
/// isn't marked either.
fn linked_note(l: &Layer, other: Option<(String, String, Option<bool>)>) -> Option<(String, String, Option<bool>)> {
    let Some(path) = l.linked_file().filter(|_| l.is_streamed()) else { return other };
    let linked = crate::i18n::fmt(
        "Linked to {path}: read in place, a view at a time. The project keeps where the file is, not its features: to edit it or define its projection, Load All Features first.",
        &[("path", path)],
    );
    Some(match other {
        Some((note, detail, tint)) if !note.is_empty() => {
            let inner = note.trim().trim_start_matches('(').trim_end_matches(')');
            (crate::i18n::fmt("(linked, {note})", &[("note", inner)]), join_lines(&linked, &detail), tint)
        }
        Some((_, detail, tint)) => (tl!("(linked)").to_string(), join_lines(&linked, &detail), tint),
        None => (tl!("(linked)").to_string(), linked, None),
    })
}

/// `first` with `second` on the line below it, or `first` alone when `second` is empty (no
/// trailing line break in a hover text).
fn join_lines(first: &str, second: &str) -> String {
    if second.is_empty() { first.to_owned() } else { format!("{first}\n{second}") }
}

/// A read error as a layer row's tip says it: a coded one by its cause, as the Source tab does (the
/// tip has no Technical details; Layer Properties keeps the whole message), in logical order for
/// the sentence around it.
fn tip_cause(error: &str) -> String {
    crate::diagnosticlog::plain_cause(error).unwrap_or_else(|| error.to_owned())
}

/// A layer's row and, expanded, its legend; returns the rectangle of both. With `reorder` off
/// (the list is filtered or children are sorted by name) the row can't be dragged.
fn layer_row(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, scale: f64, reorder: bool, t: &Tokens) -> Rect {
    app.ui.layer_rows.push(l.id);
    let active = app.session.active_layer == Some(l.id);
    let picked = app.ui.layer_picked.contains(&l.id);
    // The name takes two lines when it must (the tooltip has it whole when cut), leaving room for
    // the selection badge.
    let badge = (!l.selection.is_empty()).then(|| {
        let text = l.selection.len().to_string();
        let w = crate::widgets::text_w(ui, &text, regular(10.5)) + 10.0;
        (text, w)
    });
    // The name alone is shaped: the note after it already is.
    let name = crate::i18n::shaped(&l.name);
    let mut shown = if l.definition_query.is_some() { format!("{name}  {}", tl!("(filtered)")) } else { name };
    let disk = layer_note(app, l, ui.ctx());
    if let Some((note, _, _)) = disk.as_ref().filter(|(note, _, _)| !note.is_empty()) {
        shown = format!("{shown}  {note}");
    }
    // Every picked row looks alike; the active one has an outline (`active_outline`), not a
    // bolder name, which would read as the only one picked.
    let font = regular(12.5);
    let room = ui.available_width() - NAME_X - badge.as_ref().map_or(8.0, |(_, w)| w + 18.0);
    let name = row_name(ui, shown.clone(), font, room);
    let sense = crate::widgets::reorder_sense(ui, reorder);
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), name.row_h), sense);
    // The icons and the badge line up with the name's first line.
    let cy = r.min.y + 13.0;
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &l.name));
    if crate::widgets::reorder_drag(ui, &resp, reorder) {
        egui::DragAndDrop::set_payload(ui.ctx(), DraggedLayer(l.id));
    }
    let dragging = egui::DragAndDrop::payload::<DraggedLayer>(ui.ctx()).is_some_and(|d| d.0 == l.id);
    if picked {
        ui.painter().rect_filled(r.shrink2(vec2(4.0, 1.0)), CornerRadius::same(5), t.selection);
    } else if resp.hovered() || dragging {
        ui.painter().rect_filled(r.shrink2(vec2(4.0, 1.0)), CornerRadius::same(5), t.hover);
    }
    active_outline(ui, r, active, t);
    let mut x = r.min.x + 10.0;
    // Expand arrow.
    let raster_legend = l.raster.as_ref().map(|r| r.legend());
    // What the layer draws at this scale, as the layout legend lists it (#207); out of its scale
    // range, what its definition query keeps, so the pane still shows its symbology.
    // A heat map or counted bins are listed by their colour bar, not the symbol and classes they
    // don't draw.
    let heat = l.heat_map();
    let bins = l.aggregation.as_ref().filter(|_| heat.is_none() && l.bins_points());
    let vector_legend = match &raster_legend {
        Some(_) => Vec::new(),
        None if heat.is_some() || bins.is_some() => Vec::new(),
        None => interface_legend(
            &l.renderer,
            l.shown_legend(scale).or_else(|| (!l.in_scale_range(scale)).then(|| l.query_legend())).unwrap_or_default(),
        ),
    };
    let has_legend = match &raster_legend {
        Some(rl) => !rl.is_empty(),
        None => heat.is_some() || bins.is_some() || !vector_legend.is_empty(),
    };
    let ar = Rect::from_center_size(pos2(x + 6.0, cy), vec2(14.0, 14.0));
    if has_legend {
        icons::paint(ui.painter(), ar, if l.expanded { "chevron_down" } else { "chevron_right" }, t.text_dim, t.accent);
    }
    let ar_resp = ui.interact(hit(ar), egui::Id::unique(("expand", l.id)), Sense::click());
    x += 16.0;
    // Visibility checkbox.
    let cb = Rect::from_center_size(pos2(x + 7.0, cy), vec2(14.0, 14.0));
    let cb_resp = ui.interact(hit(cb), egui::Id::unique(("vis", l.id)), Sense::click());
    visibility_box(ui, cb, l.visible, t);
    x += 22.0;
    // Symbol patch (single symbol) or layer-type icon.
    let pr = Rect::from_center_size(pos2(x + 9.0, cy), vec2(18.0, 16.0));
    if l.is_raster() {
        icons::paint(ui.painter(), pr, "raster_layer", t.icon, t.accent);
    } else if has_legend || matches!(l.renderer, Renderer::Unique { .. }) {
        // A Unique Values layer listing nothing shows its type, not a class it doesn't draw.
        let icon = match l.geometry_type() {
            GeometryType::Point => "point_layer",
            GeometryType::Polyline => "line_layer",
            _ => "polygon_layer",
        };
        icons::paint(ui.painter(), pr, icon, t.icon, t.accent);
    } else {
        let base = l.renderer.base_symbol();
        beneath_patch(ui.painter(), pr, &base, l, None);
        patch(ui.painter(), pr, &base, l.geometry_type(), Stack::of(l, &[], &[]));
    }
    x += 24.0;
    let out_of_range = !app.session.map().in_scale_range(l, scale);
    let group_hidden = !app.session.map().shows(l) && l.visible;
    let missing =
        l.raster.as_ref().is_some_and(|r| r.data.is_none() && !r.is_reading()) || l.source.as_ref().is_some_and(|s| s.error.is_some());
    let color = if missing || disk.as_ref().is_some_and(|(_, _, tint)| *tint == Some(true)) {
        t.red
    } else if disk.as_ref().is_some_and(|(_, _, tint)| *tint == Some(false)) {
        t.amber
    } else if !l.visible || out_of_range || group_hidden {
        t.text_disabled
    } else {
        t.text
    };
    let elided = name.elided;
    name.paint(ui, r, x, color);
    if let Some((badge, bw)) = badge {
        let br = Rect::from_center_size(pos2(r.max.x - 12.0 - bw / 2.0, cy), vec2(bw, 16.0));
        ui.painter().rect_filled(br, CornerRadius::same(8), egui::Color32::from_rgb(0x00, 0xA8, 0xC0));
        ui.painter().text(br.center(), Align2::CENTER_CENTER, badge, regular(10.5), egui::Color32::WHITE);
    }
    if cb_resp.clicked() {
        let _ = app.run("layer.visibility", json!({"layer": l.id}));
    } else if ar_resp.clicked() {
        let _ = app.run("layer.expand", json!({"layer": l.id}));
    } else if resp.clicked() {
        click_layer(app, ui, l.id);
    }
    // Not with Ctrl, Command or Shift held: that is picking layers, and would drop the others.
    if resp.double_clicked() && !ui.input(|i| i.modifiers.command || i.modifiers.shift) {
        let _ = app.run("layer.select", json!({"layer": l.id}));
        app.ui.open_right(RightPane::Symbology);
    }
    let tip = match &l.raster {
        Some(rl) => match rl.preview_ok("showing layer properties") {
            Some(d) => crate::i18n::fmt(
                "Raster · {w} × {h} · {n} bands · {renderer}",
                &[
                    ("w", &d.width.to_string()),
                    ("h", &d.height.to_string()),
                    ("n", &d.band_count().to_string()),
                    ("renderer", tl_raw!(rl.style.renderer.label())),
                ],
            ),
            None if rl.loading() => raster_reading(rl).to_string(),
            None => crate::i18n::fmt(
                "The raster's data couldn't be read: {error}",
                &[("error", &tip_cause(rl.error.as_deref().or(rl.path.as_deref()).unwrap_or("")))],
            ),
        },
        None => match &l.source {
            Some(src) if src.error.is_some() => {
                crate::i18n::fmt("The layer's file couldn't be read: {error}", &[("error", &tip_cause(src.error.as_deref().unwrap_or("")))])
            }
            Some(src) => {
                let format = src.info().map(|i| i.format).unwrap_or("");
                let total = src.info().and_then(|i| i.count).map(|c| c.to_string()).unwrap_or_else(|| "?".into());
                match src.sampled() {
                    Some((n, matched)) => {
                        let args = [
                            ("type", tl_raw!(l.geometry_type().label())),
                            ("format", format),
                            ("n", &n.to_string()),
                            ("matched", &matched.to_string()),
                            ("renderer", tl_raw!(l.renderer.kind_label())),
                        ];
                        let narrowed = src.sampled_narrowed();
                        if narrowed == Some(rustgis_engine::data::source::Applied::Part) {
                            crate::i18n::fmt(
                                "{type} · {format}, read in place · a sample of {n} of the {matched} features in view matching part of the definition query (zoom in to see them all) · {renderer}",
                                &args,
                            )
                        } else if narrowed == Some(rustgis_engine::data::source::Applied::Rechecked) {
                            crate::i18n::fmt(
                                "{type} · {format}, read in place · a sample of {n} of the {matched} features in view that the database matched against the definition query, each checked again here (zoom in to see them all) · {renderer}",
                                &args,
                            )
                        } else if src.sampled_matches() {
                            crate::i18n::fmt(
                                "{type} · {format}, read in place · a sample of {n} of the {matched} features in view matching the definition query (zoom in to see them all) · {renderer}",
                                &args,
                            )
                        } else {
                            crate::i18n::fmt(
                                "{type} · {format}, read in place · a sample of {n} of the {matched} features in view (zoom in to see them all) · {renderer}",
                                &args,
                            )
                        }
                    }
                    None => crate::i18n::fmt(
                        "{type} · {format}, read in place · {n} of {total} features in view · {renderer}",
                        &[
                            ("type", tl_raw!(l.geometry_type().label())),
                            ("format", format),
                            ("n", &l.dataset.features.len().to_string()),
                            ("total", &total),
                            ("renderer", tl_raw!(l.renderer.kind_label())),
                        ],
                    ),
                }
            }
            None => crate::i18n::fmt(
                "{type} · {n} features · {renderer}",
                &[
                    ("type", tl_raw!(l.geometry_type().label())),
                    ("n", &l.dataset.features.len().to_string()),
                    ("renderer", tl_raw!(l.renderer.kind_label())),
                ],
            ),
        },
    };
    // A name cut short shows whole above the details.
    let tip = if elided { format!("{shown}\n{tip}") } else { tip };
    let tip = match &disk {
        Some((_, detail, _)) => format!("{tip}\n{detail}"),
        None => tip,
    };
    let resp = resp.on_hover_text(tip);
    crate::widgets::show_context_menu(&resp, |ui| layer_menu(app, ui, l, reorder));
    // Legend classes.
    if l.expanded
        && let Some(entries) = &raster_legend
    {
        raster_legend_rows(ui, entries, l.raster.as_ref().and_then(|r| r.style.renderer.stops()), 74.0, t);
    } else if l.expanded
        && let Some(heat) = heat
    {
        heat_legend(ui, heat, t);
    } else if l.expanded && bins.is_some() {
        bin_legend(ui, t);
    } else if l.expanded && has_legend {
        let heading = l.renderer.heading();
        let field = heading.map_or_else(|| classed_by(&l.renderer), str::to_string);
        // At most 40 classes, then the size rows the legend ends with.
        let sizes = vector_legend.iter().rev().take_while(|e| e.sized).count();
        // A single symbol's line widths by a field (#3684) have no classed field: their rows name
        // it, so no empty heading. Any other layer keeps its heading line.
        if !field.is_empty() || sizes == 0 {
            ui.horizontal(|ui| {
                ui.add_space(74.0);
                let text = egui::RichText::new(field).size(11.0).color(t.text_dim);
                // One set by hand can be long: cut at the pane's edge, whole on hover.
                ui.add(if heading.is_some() { egui::Label::new(text).truncate() } else { egui::Label::new(text) });
            });
        }
        let (classes, sized) = vector_legend.split_at(vector_legend.len() - sizes);
        let k = size_rows_scale(l, sized);
        for (e, scale) in classes.iter().take(40).map(|e| (e, None)).chain(sized.iter().map(|e| (e, Some(k)))) {
            let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &e.label));
            let pr = Rect::from_center_size(pos2(r.min.x + 84.0, r.center().y), vec2(18.0, 14.0));
            beneath_patch(ui.painter(), pr, &e.symbol, l, scale);
            patch_sized(ui.painter(), pr, &e.symbol, l.geometry_type(), scale, Stack::of(l, &e.strokes, &e.fills));
            ui.painter().text(pos2(r.min.x + 100.0, r.center().y), Align2::LEFT_CENTER, &e.label, regular(11.5), t.text);
        }
    }
    Rect::from_min_max(r.min, pos2(r.max.x, ui.min_rect().max.y.max(r.max.y)))
}

/// What a layer's legend in the Layers pane is headed by with no heading of its own: the field its
/// renderer classes by, or the expression, cut short.
fn classed_by(r: &Renderer) -> String {
    if let Renderer::Graduated { field, normalization: Some(by), .. } = r {
        return crate::i18n::fmt("{field} / {by}", &[("field", field), ("by", by)]);
    }
    match r.expression() {
        Some(e) if e.chars().count() > 60 => format!("{}…", e.chars().take(60).collect::<String>()),
        Some(e) => e.to_string(),
        None => r.field().unwrap_or("").to_string(),
    }
}

/// A heat map's colour bar under its layer (#5082), the high end at the top, as a layout's legend
/// draws it: High and Low, or its fixed maximum and 0.
fn heat_legend(ui: &mut Ui, heat: &HeatMap, t: &Tokens) {
    let ends = match heat.max_label() {
        Some(max) => [max, "0".to_string()],
        None => [tl!("High").to_string(), tl!("Low").to_string()],
    };
    colour_bar_legend(ui, ends, |v| c32(heat_colour(&heat.ramp, v)), t);
}

/// Counted hexagon or square bins' colour bar under their layer, from the Ember shades the map
/// draws for its least and most populated bins.
fn bin_legend(ui: &mut Ui, t: &Tokens) {
    colour_bar_legend(ui, [tl!("High").to_string(), tl!("Low").to_string()], |v| c32(bin_colour(v)), t);
}

/// A two-row vertical colour bar in the Layers pane, its high end at the top.
fn colour_bar_legend(ui: &mut Ui, ends: [String; 2], colour: impl Fn(f64) -> egui::Color32, t: &Tokens) {
    let [high, low] = ends.map(|label| {
        let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &label));
        ui.painter().text(pos2(r.min.x + 100.0, r.center().y), Align2::LEFT_CENTER, &label, regular(11.5), t.text);
        r
    });
    // Across both rows, where the class swatches are. A mesh, so the colours that fade to clear
    // are blended once.
    let bar = Rect::from_min_max(pos2(high.min.x + 75.0, high.min.y + 3.0), pos2(high.min.x + 93.0, low.max.y - 3.0));
    const STEPS: u32 = 64;
    let mut mesh = egui::Mesh::default();
    for i in 0..=STEPS {
        let down = i as f32 / STEPS as f32;
        let y = bar.min.y + bar.height() * down;
        let shade = colour(1.0 - f64::from(down));
        mesh.colored_vertex(pos2(bar.min.x, y), shade);
        mesh.colored_vertex(pos2(bar.max.x, y), shade);
    }
    for k in (0..STEPS).map(|i| 2 * i) {
        mesh.add_triangle(k, k + 1, k + 2);
        mesh.add_triangle(k + 1, k + 3, k + 2);
    }
    ui.painter().add(mesh);
    ui.painter().rect_stroke(bar, CornerRadius::ZERO, Stroke::new(1.0, t.border_strong), egui::StrokeKind::Outside);
}

/// Makes a group of layers from a menu, then asks for its name, as the default one says nothing.
fn new_group(app: &mut RustGisApp, params: Value) {
    let Ok(made) = app.run("group.add", params) else { return };
    let Some(id) = made.get("group").and_then(Value::as_u64) else { return };
    let name = app.session.map().groups.iter().find(|g| u64::from(g.id) == id).map(|g| g.name.clone()).unwrap_or_default();
    let _ = app.run("ui.dialog", json!({"name": "renameGroup"}));
    app.dialogs.layer = id.to_string();
    app.dialogs.text = name;
}

/// The several layers' Extrusion and Extrusion Base menus (#2160): the picked polygon layers
/// raised alike by a numeric field every one has, or flattened, and, once all are raised, what
/// they stand on. Two entries one level deep, as the ribbon's Type and Base menus, rather than
/// nested menus three deep. One command for them all, so one undo step. Buttons, not radios: their
/// settings may differ, and the ribbon shows one layer's.
fn extrusion_menu(app: &mut RustGisApp, ui: &mut Ui, picked: &[u32]) {
    let m = app.session.map();
    let polygons: Vec<&Layer> =
        picked.iter().filter_map(|id| m.layer(*id)).filter(|l| l.geometry_type() == GeometryType::Polygon).collect();
    let Some((first, rest)) = polygons.split_first() else {
        for label in ["Extrusion", "Extrusion Base"] {
            ui.add_enabled(false, egui::Button::new(tl!(label))).on_disabled_hover_text(tl!("None of these layers are polygon layers."));
        }
        return;
    };
    // The numeric fields every one has, as the first spells them (the command matches each
    // layer's own spelling).
    let numeric = |l: &Layer, n: &str| l.dataset.field_index(n).and_then(|i| l.dataset.fields.get(i)).is_some_and(|f| f.ty.is_numeric());
    let fields: Vec<String> = first
        .dataset
        .fields
        .iter()
        .filter(|f| f.ty.is_numeric() && rest.iter().all(|l| numeric(l, &f.name)))
        .map(|f| f.name.clone())
        .collect();
    let raised = polygons.iter().all(|l| l.extrusion.is_some());
    let ids: Vec<u32> = polygons.iter().map(|l| l.id).collect();
    let run = |app: &mut RustGisApp, ui: &mut Ui, id: &str, mut p: Value| {
        p["layer"] = json!(ids);
        let _ = app.run(id, p);
        ui.close();
    };
    // What both menus say first: that the others picked are left out, or that no field is shared.
    let only = (ids.len() < picked.len()).then(|| {
        let (n, all) = (ids.len().to_string(), picked.len().to_string());
        crate::i18n::fmt("Polygon layers only: {n} of the {all} selected", &[("n", &n), ("all", &all)])
    });
    let head = |ui: &mut Ui| {
        if let Some(text) = &only {
            ui.weak(text.as_str());
            ui.separator();
        }
    };
    let by = |f: &str| crate::i18n::fmt("By {field}", &[("field", f)]);
    let no_field = tl!("These layers share no numeric field.");
    crate::widgets::filter_submenu(ui, tl!("Extrusion"), FilterOf::Fields, fields.len(), |ui, list| {
        head(ui);
        if ui.button(tl!("None")).clicked() {
            run(app, ui, "layer.extrusion", json!({"type": "none"}));
        }
        for f in fields.iter().filter(|f| list.keeps(f)) {
            if ui.button(by(f)).clicked() {
                run(app, ui, "layer.extrusion", json!({"type": "field", "field": f}));
            }
        }
        if fields.is_empty() {
            ui.weak(no_field);
        }
    });
    if !raised {
        ui.add_enabled(false, egui::Button::new(tl!("Extrusion Base")))
            .on_disabled_hover_text(tl!("Extrude them all first: the base is what their walls stand on."));
        return;
    }
    crate::widgets::filter_submenu(ui, tl!("Extrusion Base"), FilterOf::Fields, fields.len(), |ui, list| {
        head(ui);
        if ui.button(tl!("Ground")).clicked() {
            run(app, ui, "layer.extrusionBase", json!({"field": null, "base": 0}));
        }
        for f in fields.iter().filter(|f| list.keeps(f)) {
            if ui.button(by(f)).clicked() {
                run(app, ui, "layer.extrusionBase", json!({"field": f}));
            }
        }
    });
}

/// The menu of several layers picked together: what acts on all of them; what needs one layer is
/// there, dimmed, so it is known why it can't be used.
fn layers_menu(app: &mut RustGisApp, ui: &mut Ui, picked: &[u32], reorder: bool) {
    let in_service = picked.iter().any(|id| app.session.map().service_groups.iter().any(|g| g.children.iter().any(|c| c.layer == *id)));
    let ids = json!(picked);
    let act = |app: &mut RustGisApp, ui: &mut Ui, id: &str, extra: Value| {
        let mut p = json!({"layer": ids});
        if let (Some(p), Some(extra)) = (p.as_object_mut(), extra.as_object()) {
            p.extend(extra.clone());
        }
        let _ = app.run(id, p);
        ui.close();
    };
    if ui.button(tl!("Zoom To Layers")).clicked() {
        act(app, ui, "layer.zoomTo", Value::Null);
    }
    ui.separator();
    // "Layers", not "Selected": the selection a bare word means is of features, and the next
    // two items are about that one.
    if ui.button(tl!("Show Layers")).clicked() {
        act(app, ui, "layer.visibility", json!({"visible": true}));
    }
    if ui.button(tl!("Hide Layers")).clicked() {
        act(app, ui, "layer.visibility", json!({"visible": false}));
    }
    let tip = tl!("Whether the Select tool picks these layers' features on the map");
    if ui.button(tl!("Allow Feature Selection")).on_hover_text(tip).clicked() {
        act(app, ui, "layer.selectable", json!({"on": true}));
    }
    if ui.button(tl!("Block Feature Selection")).on_hover_text(tip).clicked() {
        act(app, ui, "layer.selectable", json!({"on": false}));
    }
    ui.separator();
    // Not while the list is filtered: the layers would move among hidden ones.
    if ui.add_enabled(reorder, egui::Button::new(tl!("Move To Top"))).clicked() {
        act(app, ui, "layer.move", json!({"to": 0}));
    }
    if ui.add_enabled(reorder, egui::Button::new(tl!("Move To Bottom"))).clicked() {
        act(app, ui, "layer.move", json!({"to": 1_000_000_000u64}));
    }
    // As one layer's Group menu; a service's collections stay in their service group.
    if in_service {
        ui.add_enabled(false, egui::Button::new(tl!("Group")))
            .on_disabled_hover_text(tl!("A service's layers stay in their service group."));
    } else {
        let m = app.session.map();
        let groups: Vec<(u32, String)> = m.groups.iter().map(|g| (g.id, group_path(m, g.id))).collect();
        let grouped = picked.iter().any(|id| m.group_of(*id).is_some());
        // Layers all in one group make a group inside it (#836).
        let shared = picked
            .first()
            .and_then(|id| m.group_of(*id))
            .map(|g| g.id)
            .filter(|g| picked.iter().all(|id| m.group_of(*id).map(|x| x.id) == Some(*g)));
        crate::widgets::submenu(ui, tl!("Group"), |ui| {
            if ui.button(tl!("New Group")).clicked() {
                new_group(app, json!({"layers": picked, "parent": shared}));
                ui.close();
            }
            if grouped && ui.button(tl!("Remove From Group")).clicked() {
                act(app, ui, "layer.group", json!({"group": null}));
            }
            if !groups.is_empty() {
                ui.separator();
                for (id, name) in &groups {
                    if ui.button(crate::i18n::fmt("Move To {group}", &[("group", name)])).clicked() {
                        act(app, ui, "layer.group", json!({"group": id}));
                    }
                }
            }
        });
    }
    extrusion_menu(app, ui, picked);
    ui.separator();
    for label in ["Attribute Table", "Symbology", "Copy Symbology"] {
        ui.add_enabled(false, egui::Button::new(tl!(label))).on_disabled_hover_text(tl!("Pick a single layer."));
    }
    // Onto every picked layer at once (#4060); one that can't draw it is named in a notice.
    if ui.add_enabled(app.session.symbology_clipboard.is_some(), egui::Button::new(tl!("Paste Symbology"))).clicked() {
        // Named, so a recorded step pastes on these layers, not on the active one alone.
        act(app, ui, "layer.pasteSymbology", json!({"layer": picked}));
    }
    ui.separator();
    if ui.button(tl!("Remove")).clicked() {
        act(app, ui, "layer.remove", Value::Null);
    }
}

/// Reopens the login of the saved service a layer records, without guessing from its address.
fn service_login_menu(app: &mut RustGisApp, ui: &mut Ui, connection: &str) {
    let Some(c) = app.session.connections.find(connection).filter(|c| rustgis_engine::service_logins::is_service(c) && !c.auth.is_empty())
    else {
        return;
    };
    if ui.button(crate::i18n::fmt("Log In to {name}…", &[("name", &c.name)])).clicked() {
        let id = c.id.clone();
        crate::connectionui::log_in(app, &id);
        ui.close();
    }
}

/// The button that reads a raster layer again in its other units (`raster.scaled`), shown where
/// its bands have a scale or offset to switch. `true` when clicked.
pub(crate) fn units_button(app: &mut RustGisApp, ui: &mut Ui, l: &Layer) -> bool {
    let Some(scaled) = l.raster.as_ref().and_then(|r| r.other_units()) else { return false };
    let tip = tl!("Read the raster again with its bands' scale and offset applied, or with the values as stored.");
    let clicked = ui.button(tl!(if scaled { "Show Physical Units" } else { "Show Stored Values" })).on_hover_text(tip).clicked();
    if clicked {
        let _ = app.run("raster.scaled", json!({"layer": l.id, "scaled": scaled}));
    }
    clicked
}

/// A layer's Transparency in its menu, as the group's menu has it: letting go of the slider, or a number typed and Enter, runs
/// `layer.transparency` once, so a drag is one Undo step, and the menu stays open on the track and the number (#6097).
fn layer_menu_transparency(app: &mut RustGisApp, ui: &mut Ui, l: &Layer) {
    let mut tr = l.transparency;
    // Kept across a drag of the rail or number box until it is let go.
    let drag = Dragged::lend(ui, egui::Id::unique(("layer_menu_transparency_drag", l.id)), &mut tr);
    ui.horizontal(|ui| {
        let input_label = ui.label(tl!("Transparency"));
        // Clamping only on edits keeps a stored fractional value intact when opening the menu.
        let r = ui
            .add(
                egui::Slider::new(&mut tr, 0.0..=100.0)
                    .clamping(egui::SliderClamping::Edits)
                    .update_while_editing(false)
                    .suffix(" %")
                    .integer(),
            )
            .labelled_by(input_label.id);
        let released = r.drag_stopped().then_some(tr);
        let settled = drag.settled(ui, &r, &mut tr);
        if let Some(at) = released {
            tr = at;
        }
        let typed_key = egui::Id::unique(("layer_menu_transparency_typed", l.id));
        if r.gained_focus() {
            ui.data_mut(|d| d.remove::<bool>(typed_key));
        }
        if (r.has_focus() || r.lost_focus())
            && ui.input(|i| {
                i.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::Text(_)
                            | egui::Event::Paste(_)
                            | egui::Event::Cut
                            | egui::Event::Ime(egui::ImeEvent::Commit(_))
                            | egui::Event::Key {
                                key: egui::Key::Backspace | egui::Key::Delete | egui::Key::ArrowUp | egui::Key::ArrowDown,
                                pressed: true,
                                ..
                            }
                    )
                })
            })
        {
            ui.data_mut(|d| d.insert_temp(typed_key, true));
        }
        let typed = r.lost_focus() && ui.data_mut(|d| d.remove_temp::<bool>(typed_key)).unwrap_or(false);
        // Left with nothing typed, the box commits the text it showed (rounded to an integer), which is not an edit.
        let left_as_it_was = r.lost_focus() && !typed && !r.drag_stopped();
        let tr = tr.clamp(0.0, 100.0);
        // Not when it was let go where it was: that would be an Undo step that changes nothing.
        if settled
            && !left_as_it_was
            && tr != l.transparency
            && let Err(e) = app.run("layer.transparency", json!({"layer": l.id, "value": tr}))
        {
            app.session.notify(e, true);
        }
    });
}

/// A layer's right-click menu (its row in any Layers view). Move Up and Move Down only with
/// `reorder` (the drawing order view, unfiltered).
fn layer_menu(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, reorder: bool) {
    // Once, as the menu opens: a command each frame it stays open would draw the map again each
    // time (a command moves the session's revision).
    // A layer outside the layer selection becomes the only one picked; one inside keeps it.
    if !app.session.selected_layers().contains(&l.id) {
        let _ = app.session.run("layer.select", &json!({"layer": l.id}));
    }
    let picked = app.session.selected_layers();
    if picked.len() > 1 {
        layers_menu(app, ui, &picked, reorder);
        return;
    }
    let service_child = app.session.map().service_groups.iter().any(|g| g.children.iter().any(|c| c.layer == l.id));
    if service_child && ui.add_enabled(app.ui.service_import.is_none(), egui::Button::new(tl!("Refresh"))).clicked() {
        let _ = app.run("ui.refreshService", json!({"layer":l.id}));
        ui.close();
    }
    service_login_menu(app, ui, &l.connection);
    let login = l.source.as_ref().and_then(|s| {
        let (kind, database) = rustgis_engine::connections::layer_database(s)?;
        let connections: Vec<_> = app.session.connections.matching_database(kind, database).into_iter().cloned().collect();
        let (_, key) = rustgis_engine::connections::database_key(database)?;
        if !s.login && !app.session.database_logins.requests(app.session.opened).any(|r| r.kind == kind && r.key == key) {
            return None;
        }
        Some((kind, key, connections))
    });
    if let Some((kind, key, connections)) = login {
        if connections.len() == 1 {
            let c = &connections[0];
            if ui.button(crate::i18n::fmt("Log In to {name}…", &[("name", &c.name)])).clicked() {
                crate::connectionui::log_in(app, &c.id);
                ui.close();
            }
        } else if connections.len() > 1 && ui.button(tl!("Choose Connection…")).clicked() {
            let opened = app.session.opened;
            crate::connectionui::choose(
                app,
                rustgis_engine::connections::LoginRequest {
                    reason: rustgis_engine::connections::LoginReason::Choose,
                    kind,
                    key,
                    connections: connections.iter().map(|c| c.id.clone()).collect(),
                    layers: vec![l.id],
                    tiles: 0,
                    opened,
                    prompted: true,
                },
            );
            ui.close();
        }
    }
    let items: &[(&str, &str)] = if l.is_raster() {
        &[("Zoom To Layer", "layer.zoomTo"), ("Symbology", "ui.pane.symbology")]
    } else {
        &[("Zoom To Layer", "layer.zoomTo"), ("Attribute Table", "table.open"), ("Symbology", "ui.pane.symbology")]
    };
    for &(label, id) in items {
        if ui.button(tl!(label)).clicked() {
            let p = if id.starts_with("ui.") { Value::Null } else { json!({"layer": l.id}) };
            if id == "ui.pane.symbology" {
                app.ui.open_right(RightPane::Symbology);
            } else {
                let _ = app.run(id, p);
            }
            ui.close();
        }
    }
    layer_menu_transparency(app, ui, l);
    if l.is_raster() && crate::analysispane::section_shown(&app.session, "georeference") && ui.button(tl!("Georeference…")).clicked() {
        if let Err(e) = app.run("ui.georeference", json!({"layer": l.id})) {
            app.session.notify(e, true);
        }
        ui.close();
    }
    if units_button(app, ui, l) {
        ui.close();
    }
    if !l.is_raster() && ui.button(tl!(if l.labels.enabled { "Turn Labels Off" } else { "Label" })).clicked() {
        let _ = app.run("labels.enable", json!({"layer": l.id}));
        ui.close();
    }
    if !l.is_raster() && ui.button(tl!("Labeling Properties…")).clicked() {
        if let Err(e) = app.run("ui.pane.labeling", json!({"layer": l.id})) {
            app.session.notify(e, true);
        }
        ui.close();
    }
    // A layer's action, so with the layer's (#858); the Labeling pane keeps the class settings.
    if !l.is_raster()
        && ui.button(tl!("Convert To Annotation")).on_hover_text(tl!("Convert this layer's labels into an annotation layer.")).clicked()
    {
        if let Err(e) = app.run_by_user("labels.convert", json!({"layer": l.id})) {
            app.session.notify(e, true);
        }
        ui.close();
    }
    if l.is_streamed() && ui.button(tl!("Load All Features")).clicked() {
        // Read on a thread of its own in the desktop app (see `readjob`).
        #[cfg(not(target_arch = "wasm32"))]
        let _ = crate::readjob::run(app, "layer.loadAll", json!({"layer": l.id}));
        #[cfg(target_arch = "wasm32")]
        let _ = app.run("layer.loadAll", json!({"layer": l.id}));
        ui.close();
    }
    if l.linked_file().is_some() && ui.button(tl!("Repair Data Source…")).clicked() {
        let _ = app.run("ui.dialog", json!({"name": "repairSource", "layer": l.id}));
        ui.close();
    }
    #[cfg(not(target_arch = "wasm32"))]
    if crate::reloaddata::supported(l) && ui.button(tl!("Reload Data")).on_hover_text(tl!(crate::reloaddata::HELP)).clicked() {
        let _ = app.run("ui.reloadData", json!({"layer": l.id}));
        ui.close();
    }
    ui.separator();
    // Not while the list is filtered: the layer would move among hidden ones. Nor past an end.
    let [up, down] = app.session.map().layer_moves(l.id);
    if ui.add_enabled(reorder && up, egui::Button::new(tl!("Move Up"))).clicked() {
        let _ = app.run("layer.moveUp", json!({"layer": l.id}));
        ui.close();
    }
    if ui.add_enabled(reorder && down, egui::Button::new(tl!("Move Down"))).clicked() {
        let _ = app.run("layer.moveDown", json!({"layer": l.id}));
        ui.close();
    }
    let tip = tl!("Into the group just above it, as its last item");
    let indents = reorder && !service_child && can_indent(app.session.map(), Outline::Layer(l.id));
    if ui.add_enabled(indents, egui::Button::new(tl!("Indent"))).on_hover_text(tip).clicked() {
        let _ = app.run("layer.indent", json!({"layer": l.id}));
        ui.close();
    }
    let tip = tl!("Out of its group, just below that group");
    let grouped = app.session.map().group_of(l.id).is_some();
    if ui.add_enabled(reorder && grouped, egui::Button::new(tl!("Outdent"))).on_hover_text(tip).clicked() {
        let _ = app.run("layer.outdent", json!({"layer": l.id}));
        ui.close();
    }
    ui.separator();
    // Whole layers (#491): pasted on a layer, the copies go above it, or at the top of its group.
    if ui.button(tl!("Copy Layer")).clicked() {
        copy_layers(app, json!({"layer": l.id}));
        ui.close();
    }
    if ui.add_enabled(app.session.layer_clipboard.is_some(), egui::Button::new(paste_label(app))).clicked() {
        let at = paste_above(app, l.id);
        let _ = app.run("layer.paste", at);
        ui.close();
    }
    // How the layer is drawn (#4060), onto this layer, or onto every picked one from their menu. A
    // submenu: the menu is as tall as the smallest window shows.
    crate::widgets::submenu(ui, tl!("Copy / Paste Symbology"), |ui| {
        if ui.button(tl!("Copy Symbology")).clicked() {
            let _ = app.run("layer.copySymbology", json!({"layer": l.id}));
            ui.close();
        }
        if ui.add_enabled(app.session.symbology_clipboard.is_some(), egui::Button::new(tl!("Paste Symbology"))).clicked() {
            let _ = app.run("layer.pasteSymbology", json!({"layer": l.id}));
            ui.close();
        }
    });
    ui.separator();
    // F2 too (`keymap::DEFAULTS`).
    if ui.button(tl!("Rename…")).clicked() {
        let _ = app.run("ui.dialog", json!({"name": "renameLayer"}));
        ui.close();
    }
    // Layer groups (#413): a service's collections stay in their service group.
    if !service_child {
        let m = app.session.map();
        let groups: Vec<(u32, String)> = m.groups.iter().map(|g| (g.id, group_path(m, g.id))).collect();
        let current = m.group_of(l.id).map(|g| g.id);
        crate::widgets::submenu(ui, tl!("Group"), |ui| {
            // In the layer's group, if it has one (#836).
            if ui.button(tl!("New Group")).clicked() {
                new_group(app, json!({"layers": [l.id], "parent": current}));
                ui.close();
            }
            if current.is_some() && ui.button(tl!("Remove From Group")).clicked() {
                let _ = app.run("layer.group", json!({"layer": l.id, "group": null}));
                ui.close();
            }
            let others: Vec<&(u32, String)> = groups.iter().filter(|(id, _)| Some(*id) != current).collect();
            if !others.is_empty() {
                ui.separator();
                for (id, name) in others {
                    if ui.button(crate::i18n::fmt("Move To {group}", &[("group", name)])).clicked() {
                        let _ = app.run("layer.group", json!({"layer": l.id, "group": id}));
                        ui.close();
                    }
                }
            }
        });
    }
    if l.is_raster() {
        if ui.button(tl!("Export Raster…")).clicked() {
            let _ = app.run("ui.exportRaster", Value::Null);
            ui.close();
        }
    } else {
        // The definition query, the time slider binding and Define Projection… are on the Query,
        // Time and Source tabs of Properties… (#1803).
        if ui.button(tl!("Export Features…")).clicked() {
            let _ = app.run("ui.exportLayer", Value::Null);
            ui.close();
        }
    }
    ui.separator();
    if ui.button(tl!("Remove")).clicked() {
        let _ = app.run("layer.remove", json!({"layer": l.id}));
        ui.close();
    }
    // Last, as in other desktop GIS (#1803).
    ui.separator();
    if ui.button(tl!("Properties…")).clicked() {
        if let Err(e) = app.run("ui.pane.layerProperties", json!({"layer": l.id})) {
            app.session.notify(e, true);
        }
        ui.close();
    }
}

// ---------------------------------------------------------------------------------------------
// Catalog

/// Fills the `row` of a Maps or Layouts entry of the Browser while it is `dragging` (what
/// `drag_tab` answered), behind its icon and name: `fill` is the shape reserved before it was drawn.
fn fill_dragged_row(ui: &Ui, fill: egui::layers::ShapeIdx, dragging: bool, row: Rect, t: &Tokens) {
    if dragging {
        ui.painter().set(fill, egui::Shape::rect_filled(row, CornerRadius::same(5), t.hover));
    }
}

/// Draws the Browser; toolbox identities use source names so translations can share labels.
fn catalog(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    let area = egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(10, 8)).show(ui, |ui| {
            egui::CollapsingHeader::new(egui::RichText::new(tl!("Maps")).font(semibold(12.5))).default_open(true).show(ui, |ui| {
                let maps: Vec<String> = app.session.project.maps.iter().map(|m| m.name.clone()).collect();
                let mut rows = Vec::with_capacity(maps.len());
                for (i, m) in maps.iter().enumerate() {
                    // The row spans the list, so the drop line (#2829) and the fill do too (#2956); the fill
                    // is painted once the row's rectangle is known, behind its icon and name.
                    let fill = ui.painter().add(egui::Shape::Noop);
                    let row = ui.horizontal(|ui| {
                        ui.set_min_width(ui.available_width());
                        let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                        icons::paint(ui.painter(), r, "map", t.icon, t.accent);
                        let active = i == app.session.project.active_map;
                        // Dragged to another place among the maps, as its tab is (#2829).
                        let resp = ui.selectable_label(active, crate::i18n::shaped(m)).interact(crate::widgets::reorder_sense(ui, true));
                        let dragging = crate::mapview::drag_tab(ui, &resp, false, m);
                        if resp.clicked() {
                            let _ = app.run("map.activate", json!({"name": m}));
                        }
                        resp.context_menu(|ui| map_menu(app, ui, m));
                        dragging
                    });
                    fill_dragged_row(ui, fill, row.inner, row.response.rect, t);
                    rows.push(row.response.rect);
                }
                crate::mapview::tab_drop(app, ui, t, &rows, &maps, false, true);
            });
            let toolboxes =
                egui::CollapsingHeader::new(egui::RichText::new(tl!("Toolboxes")).font(semibold(12.5))).id_salt("browser_toolboxes");
            toolboxes.default_open(true).show(ui, |ui| {
                let mut boxes: Vec<&str> = tools().map(|t| t.toolbox.split(" › ").next().unwrap_or(t.toolbox)).collect();
                boxes.sort();
                boxes.dedup();
                let link = |app: &mut RustGisApp, ui: &mut Ui, tool: &rustgis_engine::analysis::ToolSpec| {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                        icons::paint(ui.painter(), r, "tools", t.icon, t.accent);
                        if ui.link(tl!(tool.name)).on_hover_text(tl!(tool.summary)).clicked() {
                            let _ = app.run("ui.gp.open", json!({"tool": tool.id}));
                        }
                    });
                };
                for b in boxes {
                    egui::CollapsingHeader::new(crate::i18n::location(b)).id_salt(("toolbox", b)).default_open(false).show(ui, |ui| {
                        let in_box: Vec<&rustgis_engine::analysis::ToolSpec> =
                            tools().filter(|x| x.toolbox.split(" › ").next() == Some(b)).collect();
                        // A large toolbox (the GeoLibre suite) opens one level at a time:
                        // `GeoLibre › Raster › General`.
                        if in_box.len() > 40 {
                            toolbox_levels(app, ui, &in_box, 1, false, &link);
                        } else {
                            for tool in in_box {
                                link(app, ui, tool);
                            }
                        }
                    });
                }
            });
            let layouts: Vec<String> = app.session.project.layouts.iter().map(|l| l.name.clone()).collect();
            if !layouts.is_empty() {
                egui::CollapsingHeader::new(egui::RichText::new(tl!("Layouts")).font(semibold(12.5))).default_open(true).show(ui, |ui| {
                    let mut rows = Vec::with_capacity(layouts.len());
                    for n in &layouts {
                        let fill = ui.painter().add(egui::Shape::Noop);
                        let row = ui.horizontal(|ui| {
                            ui.set_min_width(ui.available_width());
                            let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                            icons::paint(ui.painter(), r, "new_layout", t.icon, t.accent);
                            let resp = ui
                                .selectable_label(
                                    app.session
                                        .project
                                        .layouts
                                        .get(app.session.active_layout.unwrap_or(usize::MAX))
                                        .is_some_and(|l| l.name == *n),
                                    crate::i18n::shaped(n),
                                )
                                .interact(crate::widgets::reorder_sense(ui, true));
                            let dragging = crate::mapview::drag_tab(ui, &resp, true, n);
                            if resp.clicked() {
                                let _ = app.run("layout.activate", json!({"name": n}));
                                app.ui.tab = "Publish".into();
                            }
                            resp.context_menu(|ui| layout_menu(app, ui, n));
                            dragging
                        });
                        fill_dragged_row(ui, fill, row.inner, row.response.rect, t);
                        rows.push(row.response.rect);
                    }
                    crate::mapview::tab_drop(app, ui, t, &rows, &layouts, true, true);
                });
            }
            let styles: Vec<String> = app.session.project.styles.iter().map(|st| st.name.clone()).collect();
            if !styles.is_empty() {
                egui::CollapsingHeader::new(egui::RichText::new(tl!("Styles")).font(semibold(12.5))).default_open(true).show(ui, |ui| {
                    for n in styles {
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                            icons::paint(ui.painter(), r, "symbology", t.icon, t.accent);
                            let resp = ui.link(&n).on_hover_text(tl!("Apply to the selected layer"));
                            if resp.clicked() {
                                let _ = app.run("style.apply", json!({"name": n}));
                            }
                            resp.context_menu(|ui| {
                                if ui.button(tl!("Delete")).clicked() {
                                    let _ = app.run("style.remove", json!({"name": n}));
                                    ui.close();
                                }
                            });
                        });
                    }
                });
            }
            let ramps: Vec<Ramp> = app.session.project.ramps.iter().map(|r| Ramp::Custom(Box::new(r.clone()))).collect();
            if !ramps.is_empty() {
                egui::CollapsingHeader::new(egui::RichText::new(tl!("Color Ramps")).font(semibold(12.5))).default_open(true).show(
                    ui,
                    |ui| {
                        for r in ramps {
                            ui.horizontal(|ui| {
                                ramp_swatch(ui, &r, 16.0, false, t);
                                let resp = ui.link(r.name()).on_hover_text(tl!("Apply to the selected layer"));
                                if resp.clicked() {
                                    let _ = app.run("layer.ramp", json!({"ramp": r.name()}));
                                }
                                resp.context_menu(|ui| {
                                    if ui.button(tl!("Delete")).clicked() {
                                        let _ = app.run("ramp.remove", json!({"name": r.name()}));
                                        ui.close();
                                    }
                                });
                            });
                        }
                    },
                );
            }
            let tasks: Vec<(String, usize)> = app.session.project.tasks.iter().map(|tk| (tk.name.clone(), tk.steps.len())).collect();
            if !tasks.is_empty() {
                egui::CollapsingHeader::new(egui::RichText::new(tl!("Tasks")).font(semibold(12.5))).default_open(true).show(ui, |ui| {
                    for (n, steps) in tasks {
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                            icons::paint(ui.painter(), r, "run", t.icon, t.accent);
                            let resp = ui
                                .link(crate::i18n::fmt("{name} ({n} steps)", &[("name", &n), ("n", &steps.to_string())]))
                                .on_hover_text(tl!("Open the task's steps"));
                            // A click opens the steps; running them all at once is a deliberate
                            // choice, in the context menu.
                            if resp.clicked() {
                                crate::workspacepanes::show_task(app, &n);
                                app.ui.open_right(RightPane::Tasks);
                            }
                            resp.context_menu(|ui| {
                                if ui.button(tl!("Run All Steps")).clicked() {
                                    let _ = app.run("task.run", json!({"task": n}));
                                    app.map.invalidate();
                                    ui.close();
                                }
                                if ui.button(tl!("Delete")).clicked() {
                                    let _ = app.run("task.remove", json!({"task": n}));
                                    ui.close();
                                }
                            });
                        });
                    }
                });
            }
            let folders = app.session.project.folders.clone();
            if !folders.is_empty() && !cfg!(target_arch = "wasm32") {
                egui::CollapsingHeader::new(egui::RichText::new(tl!("Folder Connections")).font(semibold(12.5))).default_open(true).show(
                    ui,
                    |ui| {
                        for f in folders {
                            ui.horizontal(|ui| {
                                let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                                icons::paint(ui.painter(), r, "add_folder", t.icon, t.accent);
                                let resp = ui.link(&f).on_hover_text(tl!("Browse this folder below"));
                                if resp.clicked() {
                                    app.table.folder = Some(std::path::PathBuf::from(&f));
                                }
                                resp.context_menu(|ui| {
                                    if ui.button(tl!("Remove")).clicked() {
                                        let _ = app.run("project.removeFolder", json!({"path": f}));
                                        ui.close();
                                    }
                                });
                            });
                        }
                    },
                );
            }
            egui::CollapsingHeader::new(egui::RichText::new(tl!("Tables")).font(semibold(12.5))).default_open(true).show(ui, |ui| {
                let tables: Vec<(u32, String)> = app.session.project.tables.iter().map(|t| (t.id, t.name.clone())).collect();
                if tables.is_empty() {
                    ui.label(egui::RichText::new(tl!("No standalone tables")).small().weak());
                }
                for (id, n) in tables {
                    if ui.link(crate::i18n::shaped(&n)).clicked() {
                        crate::table::open_standalone(app, id);
                    }
                }
            });
            // A web page can't list local folders.
            if !cfg!(target_arch = "wasm32") {
                egui::CollapsingHeader::new(egui::RichText::new(tl!("Folders")).font(semibold(12.5))).default_open(true).show(ui, |ui| {
                    folder_browser(app, ui, t);
                });
            }
        });
    });
    crate::widgets::yield_touch_drag(ui.ctx(), area.id);
}

fn folder_browser(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    let dir = app
        .table
        .folder
        .clone()
        .or_else(|| app.session.path.as_ref().and_then(|p| p.parent().map(|d| d.to_path_buf())))
        .or_else(|| std::env::current_dir().ok());
    let Some(dir) = dir else { return };
    ui.horizontal(|ui| {
        if ui.small_button("↑").on_hover_text(tl!("Parent folder")).clicked()
            && let Some(p) = dir.parent()
        {
            app.table.folder = Some(p.to_path_buf());
        }
        ui.label(egui::RichText::new(dir.display().to_string()).small().weak());
    });
    let Ok(rd) = std::fs::read_dir(&dir) else {
        ui.label(egui::RichText::new(tl!("Can't read this folder")).small().weak());
        return;
    };
    let mut entries: Vec<(bool, String, std::path::PathBuf)> = rd
        .filter_map(|e| e.ok())
        .map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            // A File Geodatabase's folder is data, listed and added like a file.
            (e.path().is_dir() && !rustgis_engine::data::source::is_gdb_name(&name), name, e.path())
        })
        .filter(|(d, n, _)| {
            !n.starts_with('.')
                && (*d
                    || [
                        "geojson",
                        "json",
                        "csv",
                        "tsv",
                        "txt",
                        "dat",
                        "csv.gz",
                        "tsv.gz",
                        "txt.gz",
                        "dat.gz",
                        "shp",
                        "tif",
                        "tiff",
                        "asc",
                        "grb",
                        "grib",
                        "grb2",
                        "grib2",
                        "hdf",
                        // A GrADS descriptor, read with the data file it names (#3888).
                        "ctl",
                        // A File Geodatabase's folder, listed as data above.
                        "gdb",
                        // Databases holding several layers, which ask which to add (#934).
                        "gpkg",
                        "duckdb",
                        "ddb",
                        // ArcGIS packages, unpacked and their data added (#4159).
                        "ppkx",
                        "mpkx",
                        "lpkx",
                        "mpk",
                        "lpk",
                        "rgis",
                        "rgisx",
                        "rgispkg",
                        "rgisfield",
                        "rgismap",
                        "rgismpk",
                        "rgislyr",
                        "rgislayout",
                        "rgissetup",
                    ]
                    .iter()
                    // SRTM height tiles and DTED.
                    .chain(rustgis_engine::data::raster::ELEVATION_EXTENSIONS.iter())
                    .any(|x| n.to_lowercase().ends_with(&format!(".{x}"))))
        })
        .collect();
    entries.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.to_lowercase().cmp(&b.1.to_lowercase())));
    for (is_dir, name, path) in entries.into_iter().take(300) {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
            let icon = if is_dir {
                "add_folder"
            } else if rustgis_engine::project::is_project_file(&name) {
                "logo"
            } else {
                "add_data"
            };
            icons::paint(ui.painter(), r, icon, t.icon, t.accent);
            let resp = ui.add(egui::Label::new(egui::RichText::new(&name).size(12.0)).sense(Sense::click()));
            let resp = resp.on_hover_text(tl!(if is_dir { "Open folder" } else { "Double-click to add" }));
            if resp.double_clicked() || (is_dir && resp.clicked()) {
                if is_dir {
                    app.table.folder = Some(path.clone());
                } else if rustgis_engine::project::opens_as_project(&name) {
                    let _ = app.run_by_user("project.open", json!({"path": path.display().to_string()}));
                    app.map.invalidate();
                } else if name.ends_with(".rgismap") || name.ends_with(".rgismpk") {
                    let _ = app.run("map.import", json!({"path": path.display().to_string()}));
                    app.map.invalidate();
                } else if name.ends_with(".rgislayout") {
                    let _ = app.run("layout.import", json!({"path": path.display().to_string()}));
                } else {
                    let _ = crate::layerchooser::add_file(app, &path.display().to_string());
                }
            }
        });
    }
}

/// The deepest toolbox level drawn as a group: a toolbox may hold up to 2,000 bytes of ` › `, and
/// every level filters its tools again. Tools below it are listed in their last group.
const MAX_TOOLBOX_LEVELS: usize = 8;

/// The parts of a tool's toolbox (`Plugins › 1. Grid › Variograms`), trimmed and without empty
/// ones, down to [`MAX_TOOLBOX_LEVELS`].
fn toolbox_parts(toolbox: &str) -> impl Iterator<Item = &str> {
    toolbox.split(" › ").map(str::trim).filter(|s| !s.is_empty()).take(MAX_TOOLBOX_LEVELS)
}

/// `tools` grouped by the `depth`-th part of their toolbox (`GeoLibre › Raster › General`), one
/// header per group (open at first when `open`) and nested again below it; tools whose toolbox
/// stops here are listed. `open` is in the headers' identity, so the groups drawn while browsing
/// (closed) and while searching (open) keep their own state: a header only reads `default_open`
/// the first time it is drawn.
fn toolbox_levels(
    app: &mut RustGisApp,
    ui: &mut Ui,
    tools: &[&'static rustgis_engine::analysis::ToolSpec],
    depth: usize,
    open: bool,
    link: &dyn Fn(&mut RustGisApp, &mut Ui, &'static rustgis_engine::analysis::ToolSpec),
) {
    let part = |x: &rustgis_engine::analysis::ToolSpec| toolbox_parts(x.toolbox).nth(depth);
    let mut groups: Vec<&str> = tools.iter().filter_map(|x| part(x)).collect();
    groups.sort();
    groups.dedup();
    for g in groups {
        let inside: Vec<_> = tools.iter().copied().filter(|x| part(x) == Some(g)).collect();
        let path: Vec<&str> = inside.first().map(|x| toolbox_parts(x.toolbox).take(depth + 1).collect()).unwrap_or_default();
        egui::CollapsingHeader::new(crate::i18n::location(g)).id_salt(("toolbox", path, open)).default_open(open).show(ui, |ui| {
            toolbox_levels(app, ui, &inside, depth + 1, open, link);
        });
    }
    for tool in tools.iter().copied().filter(|x| part(x).is_none()) {
        link(app, ui, tool);
    }
}

// ---------------------------------------------------------------------------------------------
// Geoprocessing

#[cfg(target_arch = "wasm32")]
pub(crate) struct WorkerFile {
    pub(crate) id: u32,
    pub(crate) release: Option<fn(u32)>,
}

#[cfg(target_arch = "wasm32")]
impl Drop for WorkerFile {
    fn drop(&mut self) {
        if let Some(release) = self.release {
            release(self.id);
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) struct WorkerRun {
    files: Vec<(&'static str, u32)>,
    pub(crate) recording: Option<u64>,
    id: u64,
    pub(crate) tool: &'static str,
    output: crate::Slot<Result<Vec<u8>, String>>,
    progress: crate::Slot<String>,
}

#[derive(Default)]
pub struct GpForm {
    #[cfg(target_arch = "wasm32")]
    pub(crate) handles: HashMap<&'static str, WorkerFile>,
    #[cfg(target_arch = "wasm32")]
    pub(crate) worker: Option<WorkerRun>,
    #[cfg(target_arch = "wasm32")]
    pub(crate) requests: HashMap<&'static str, u64>,
    #[cfg(target_arch = "wasm32")]
    serial: u64,
    pub tool: Option<&'static str>,
    pub values: HashMap<&'static str, String>,
    /// The standalone table picked for an input, by its id (names can repeat); the input's value
    /// is then the table's name, for show.
    pub tables: HashMap<&'static str, u32>,
    pub search: String,
    pub last: Option<(bool, Vec<String>)>,
    /// The fields that can hold coordinates, for the project revision and the input (its name,
    /// and its id for a table) they were read from: telling them reads rows, too much to do
    /// every frame.
    pub coordinate_fields: Option<((u64, String, Option<u32>), Vec<String>)>,
    /// A GeoLibre runner install in progress (it runs on a background thread).
    pub install: Option<std::sync::Arc<std::sync::Mutex<Install>>>,
    /// Why installing or loading the GeoLibre runner failed, independent of tool-run feedback.
    pub install_error: Option<String>,
    /// The browser's GeoLibre tools loading.
    pub web_load: Option<crate::Slot<Result<String, String>>>,
    /// A tool running in the browser's GeoLibre runner: its run id, where the result lands, and the
    /// recording it was started in.
    pub web_run: Option<(u64, &'static str, crate::Slot<rustgis_engine::cmd::gp::ExternalOutput>, Option<u64>)>,
    /// A GeoLibre run a plugin command left to the app (the browser's, #3890), running in the
    /// browser's runner: what is kept of it, where its answer lands, and whether it was cancelled
    /// (its answer is then dropped; it holds the runner until it comes).
    pub left_run:
        Option<(rustgis_engine::cmd::plugins::geolibre_runs::Running, crate::Slot<rustgis_engine::cmd::gp::ExternalOutput>, bool)>,
    /// The same for a run the assistant's call left to the app, with the assistant's generation:
    /// its call waits for the answer, or is answered with the cancelled error at its Cancel.
    pub assistant_run:
        Option<(u64, rustgis_engine::cmd::plugins::geolibre_runs::Running, crate::Slot<rustgis_engine::cmd::gp::ExternalOutput>, bool)>,
    /// A plugin tool running on a thread of its own, so the window stays responsive.
    pub plugin_run: Option<PluginJob>,
    /// A built-in tool running on a thread of its own, likewise (the browser runs them at once).
    #[cfg(not(target_arch = "wasm32"))]
    pub tool_run: Option<ToolJob>,
    /// The tool whose Run is waiting at a blank output's Save As picker.
    pub picking_save: Option<&'static str>,
    /// Counts tool form openings so a picker answering for an earlier form is discarded.
    pub generation: u64,
    /// Files picked in the browser for file parameters, which have no paths there: (name,
    /// contents), sent with the run while the parameter still shows that name.
    pub files: HashMap<&'static str, (String, Vec<u8>)>,
    /// Paths being typed into a layer list, by its parameter (cleared when a tool opens).
    pub drafts: HashMap<&'static str, String>,
    /// Uninstall was pressed once: the button now asks to confirm.
    pub confirm_uninstall: bool,
    /// Why the last uninstall failed (apart from `last`, which a tool run sets too).
    pub uninstall_error: Option<String>,
    /// GeoLibre tool translations downloading (#2224): the language, and the tools they name
    /// (or why they couldn't be had) once the download is done.
    #[cfg(not(target_arch = "wasm32"))]
    pub language_download: Option<(&'static str, crate::Slot<Result<usize, String>>)>,
    /// Why the last download or removal of tool translations failed.
    #[cfg(not(target_arch = "wasm32"))]
    pub language_error: Option<String>,
}

/// A plugin tool running on a thread of its own.
pub struct PluginJob {
    pub id: u64,
    pub tool: &'static str,
    /// What the run returned, once it has.
    pub slot: crate::Slot<Result<rustgis_engine::analysis::ToolResult, String>>,
    /// Stops the run, and shows what it last logged.
    pub control: std::sync::Arc<rustgis_engine::plugins::tools::Control>,
    /// The recording it was started in: its step goes to no other.
    pub recording: Option<u64>,
}

/// A built-in tool running on a thread of its own.
#[cfg(not(target_arch = "wasm32"))]
pub struct ToolJob {
    pub id: u64,
    pub tool: &'static str,
    /// What the run made, once it has.
    pub slot: crate::Slot<rustgis_engine::cmd::gp::ToolDone>,
    /// Stops the run, and counts its progress.
    pub control: std::sync::Arc<rustgis_engine::analysis::control::Control>,
    /// The recording it was started in: its step goes to no other.
    pub recording: Option<u64>,
}

/// Starts a built-in tool on a thread of its own; [`poll_tool_run`] applies what it made.
#[cfg(not(target_arch = "wasm32"))]
fn start_tool_run(app: &mut RustGisApp, tool: &'static str, params: &Value, ctx: &egui::Context) {
    match rustgis_engine::cmd::gp::tool_start(&mut app.session, tool, params) {
        Ok(run) => {
            let slot = crate::Slot::default();
            // Cancel stops it, so it takes no work cap.
            let control = rustgis_engine::analysis::control::Control::stoppable();
            let (out, ctl, ctx) = (slot.clone(), control.clone(), ctx.clone());
            let id = run.id;
            let spawned = std::thread::Builder::new().name(tool.into()).spawn(move || {
                let done = run.run(&ctl);
                // Filled even when poisoned, or the pane would wait for it forever.
                *out.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(done);
                ctx.request_repaint();
            });
            match spawned {
                Ok(_) => {
                    app.gp.tool_run = Some(ToolJob { id, tool, slot, control, recording: app.current_recording_gen() });
                    app.gp.last = None;
                }
                Err(e) => {
                    rustgis_engine::cmd::gp::tool_abandon(&mut app.session, id);
                    app.gp.last = Some((false, vec![e.to_string()]));
                }
            }
        }
        Err(e) => app.gp.last = Some((false, vec![e])),
    }
}

/// Runs a built-in tool from outside the Geoprocessing pane (a Needs attention row's Check again),
/// as the pane's Run does: on a thread of its own, with progress and Cancel in the pane, on the
/// desktop. While another tool runs, its form opens with these values instead, to run from there.
/// A shell's interface ([`RustGisApp::chrome`]) has no Tools pane: it says so, and why a run
/// couldn't start, in a notice.
pub(crate) fn run_tool_now(app: &mut RustGisApp, tool: &'static str, params: Value, ctx: &egui::Context) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        if app.gp.tool_run.is_some() || app.gp.plugin_run.is_some() {
            if app.chrome.is_some() {
                app.session.notify(tl!("Another tool is running. Try again when it has finished."), true);
            } else {
                let _ = app.run("ui.gp.open", json!({"tool": tool, "values": params}));
            }
            return;
        }
        start_tool_run(app, tool, &params, ctx);
        if app.chrome.is_some()
            && let Some((false, messages)) = &app.gp.last
        {
            let text = messages.join("\n");
            app.gp.last = None;
            app.session.notify(text, true);
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = ctx;
        let r = app.run("gp.run", json!({"tool": tool, "params": params}));
        app.gp.last = Some(match r {
            Ok(_) => (true, app.session.project.gp_history.last().map(|h| h.messages.clone()).unwrap_or_default()),
            Err(e) => (false, vec![e]),
        });
    }
}

/// Applies a built-in tool run that finished on its thread.
#[cfg(not(target_arch = "wasm32"))]
pub fn poll_tool_run(app: &mut RustGisApp, ctx: &egui::Context) {
    let Some(job) = &app.gp.tool_run else { return };
    // Its project was closed: stop it, as its result has nowhere to go, and say so.
    if !rustgis_engine::cmd::gp::tool_waiting(&app.session, job.id) {
        job.control.cancel();
        dropped(app, job.tool);
        app.gp.tool_run = None;
        return;
    }
    let Some(done) = take(&job.slot) else {
        // Its progress moves as it works.
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        return;
    };
    let (id, tool, recording) = (job.id, job.tool, job.recording);
    app.gp.tool_run = None;
    let mark = app.session.notice_mark();
    let r = rustgis_engine::cmd::gp::tool_complete(&mut app.session, id, done).and_then(|_| app.finish_gp(id, recording));
    finished(app, tool, r, mark);
}

/// Starts a plugin tool on a thread of its own; [`poll_plugin_run`] applies what it returns.
#[cfg(not(target_arch = "wasm32"))]
fn start_plugin_run(app: &mut RustGisApp, tool: &'static str, params: &Value, ctx: &egui::Context) {
    match rustgis_engine::cmd::gp::plugin_start(&mut app.session, tool, params) {
        Ok(run) => {
            let slot = crate::Slot::default();
            let control = std::sync::Arc::new(rustgis_engine::plugins::tools::Control::default());
            let (out, ctl, ctx) = (slot.clone(), control.clone(), ctx.clone());
            let id = run.id;
            let spawned = std::thread::Builder::new().name(tool.into()).spawn(move || {
                let r = run.run(&ctl);
                // Filled even when poisoned, or the pane would wait for it forever.
                *out.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(r);
                ctx.request_repaint();
            });
            match spawned {
                Ok(_) => {
                    app.gp.plugin_run = Some(PluginJob { id, tool, slot, control, recording: app.current_recording_gen() });
                    app.gp.last = None;
                }
                Err(e) => {
                    rustgis_engine::cmd::gp::plugin_abandon(&mut app.session, id);
                    app.gp.last = Some((false, vec![e.to_string()]));
                }
            }
        }
        Err(e) => app.gp.last = Some((false, vec![e])),
    }
}

/// Applies a plugin tool run that finished on its thread.
pub fn poll_plugin_run(app: &mut RustGisApp, ctx: &egui::Context) {
    let Some(job) = &app.gp.plugin_run else { return };
    // Its project was closed: stop it, as its result has nowhere to go, and say so.
    if !rustgis_engine::cmd::gp::plugin_waiting(&app.session, job.id) {
        job.control.cancel();
        dropped(app, job.tool);
        app.gp.plugin_run = None;
        return;
    }
    let Some(result) = take(&job.slot) else {
        // Its progress line changes as it logs.
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
        return;
    };
    let (id, tool, recording) = (job.id, job.tool, job.recording);
    app.gp.plugin_run = None;
    let mark = app.session.notice_mark();
    let r = rustgis_engine::cmd::gp::plugin_complete(&mut app.session, id, result).and_then(|_| app.finish_gp(id, recording));
    finished(app, tool, r, mark);
}

/// Says that a tool's run was dropped: its project closed while it ran.
fn dropped(app: &mut RustGisApp, tool: &'static str) {
    let name = rustgis_engine::analysis::tool(tool).map(|t| t.name).unwrap_or(tool);
    app.session.notify(crate::i18n::fmt("{tool} was stopped: its project was closed while it ran.", &[("tool", tl_raw!(name))]), false);
}

/// Says a background run's failure as an error notice, unless what it ran since `mark` already
/// said it: `gp.finish`, as any command, says its own failure, under its command's name.
pub(crate) fn notify_failure_once(app: &mut RustGisApp, mark: u64, error: &str) {
    let text = Session::redacted(error);
    if !app.session.notices_since(mark).iter().any(|notice| notice.error && notice.text == text.as_str()) {
        app.session.notify_redacted(text, true);
    }
}

/// Shows how an asynchronous tool run went: under its form when it's open and drawn (not hidden
/// behind a shell's interface), else as a notice, said once (`mark`: before it was delivered, see
/// [`notify_failure_once`]).
fn finished(app: &mut RustGisApp, tool: &'static str, r: Result<Value, String>, mark: u64) {
    let last = match r {
        Ok(_) => (true, app.session.project.gp_history.last().map(|h| h.messages.clone()).unwrap_or_default()),
        Err(e) => (false, vec![e]),
    };
    // Under its own form only when the desktop draws it; otherwise a notification says how it went.
    if app.chrome.is_none() && app.gp.tool == Some(tool) {
        app.gp.last = Some(last);
    } else if !last.0 {
        notify_failure_once(app, mark, &last.1.join("\n"));
    } else {
        let name = rustgis_engine::analysis::tool(tool).map(|t| t.name).unwrap_or(tool);
        app.session.notify(crate::i18n::fmt("Finished: {tool}", &[("tool", tl_raw!(name))]), false);
    }
    app.map.invalidate();
}

/// Starts loading the browser's GeoLibre tools (the runner downloads once, then the browser
/// caches it).
pub fn start_geolibre_load(app: &mut RustGisApp) {
    if app.gp.web_load.is_some() {
        return;
    }
    let Some(load) = &app.services.geolibre_manifests else { return };
    app.gp.install_error = None;
    let slot = crate::Slot::default();
    load(slot.clone());
    app.gp.web_load = Some(slot);
}

/// What a slot holds, taken out; a poisoned slot is still read, as its writer fills it anyway.
fn take<T>(slot: &crate::Slot<T>) -> Option<T> {
    slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
}

#[cfg(target_arch = "wasm32")]
fn cancel_worker(app: &mut RustGisApp) {
    let Some(job) = &app.gp.worker else { return };
    if let Some(cancel) = app.services.analysis_cancel {
        cancel();
    }
    // A file selected since this run started belongs to the next run.
    for &(key, id) in &job.files {
        if app.gp.handles.get(key).is_some_and(|file| file.id == id) {
            app.gp.handles.remove(key);
            app.gp.values.remove(key);
        }
    }
}

/// Picks up what the browser's GeoLibre runner finished: the tool list, or a tool run.
pub fn poll_geolibre(app: &mut RustGisApp, ctx: &egui::Context) {
    #[cfg(target_arch = "wasm32")]
    if let Some(job) = &app.gp.worker {
        use rustgis_engine::cmd::gp;
        let (id, tool, recording) = (job.id, job.tool, job.recording);
        if !gp::plugin_waiting(&app.session, id) {
            cancel_worker(app);
            app.gp.worker = None;
        } else if let Some(packet) = take(&job.output) {
            app.gp.worker = None;
            let mark = app.session.notice_mark();
            let result = packet.and_then(|p| gp::worker::decode(&p));
            let r = gp::plugin_complete(&mut app.session, id, result).and_then(|_| app.finish_gp(id, recording));
            finished(app, tool, r, mark);
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
    if let Some(r) = app.gp.web_load.as_ref().and_then(take) {
        app.gp.web_load = None;
        match r.and_then(|json| rustgis_engine::cmd::gp::external_load_manifests(&json)) {
            Ok(_) => {
                app.gp.install_error = None;
                if let Some(save) = &app.services.save_pref {
                    save("geolibre_web", "on");
                }
            }
            Err(e) => {
                let error = Session::redacted(&e);
                app.gp.install_error = Some(error.as_str().to_string());
                app.session.notify_redacted(error, true);
            }
        }
    }
    if let Some((id, tool, out, recording)) =
        app.gp.web_run.as_ref().and_then(|(id, tool, slot, recording)| take(slot).map(|o| (*id, *tool, o, *recording)))
    {
        app.gp.web_run = None;
        let mark = app.session.notice_mark();
        let r = rustgis_engine::cmd::gp::external_complete(&mut app.session, id, out).and_then(|_| app.finish_gp(id, recording));
        finished(app, tool, r, mark);
    }
    // A GeoLibre run a plugin command left to the app (#3890): its answer handed back, after which
    // the command runs again; then the next one started, one at a time and never beside the pane's.
    if let Some((running, out, cancelled)) = app.gp.left_run.as_ref().and_then(|(r, slot, c)| take(slot).map(|o| (r.clone(), o, *c))) {
        app.gp.left_run = None;
        // A cancelled run's answer is dropped: its command was answered when it was cancelled.
        if !cancelled {
            // Landing mid-drag, as a Tools pane run does: the drag's preview is taken out first (#4604).
            without_drag_previews(app, true, |app| app.session.geolibre_run_landed(&running, out));
            app.map.invalidate();
        }
    }
    // Retire a queued assistant run whose call stopped waiting or whose project or map changed,
    // even while another browser run holds the runner, so its staged input files are freed at once.
    crate::assistant::retire_stale_geolibre_run(app, ctx);
    // The assistant's run likewise, its call then going on; a cancelled one was answered already.
    // One its call stopped waiting for (the run ended or the project or map changed) shows as
    // cancelled and interrupts its waiting call.
    if let Some((generation, running, _, cancelled)) = &app.gp.assistant_run
        && !*cancelled
        && !crate::assistant::waits_for_geolibre_run(app, *generation, running.id)
    {
        let (generation, running) = (*generation, running.clone());
        if let Some((.., cancelled)) = app.gp.assistant_run.as_mut() {
            *cancelled = true;
        }
        crate::assistant::geolibre_landed(app, generation, &running, None, ctx);
    }
    if let Some((generation, running, out, cancelled)) =
        app.gp.assistant_run.as_ref().and_then(|(g, r, slot, c)| take(slot).map(|o| (*g, r.clone(), o, *c)))
    {
        app.gp.assistant_run = None;
        if !cancelled {
            crate::assistant::geolibre_landed(app, generation, &running, Some(out), ctx);
            app.map.invalidate();
        }
    }
    if app.gp.left_run.is_none() && app.gp.assistant_run.is_none() && app.gp.web_run.is_none() && app.services.geolibre_run.is_some() {
        // The assistant's call waiting goes first: its reply waits for it.
        if let Some((generation, left)) = crate::assistant::take_geolibre_run(app, ctx)
            && let Some(start) = &app.services.geolibre_run
        {
            let (run, running) = left.start();
            let slot = crate::Slot::default();
            start(run, slot.clone());
            app.gp.assistant_run = Some((generation, running, slot, false));
        } else if let Some(left) = app.session.next_geolibre_run()
            && let Some(start) = &app.services.geolibre_run
        {
            let (run, running) = left.start();
            let slot = crate::Slot::default();
            start(run, slot.clone());
            app.gp.left_run = Some((running, slot, false));
        }
    }
    if app.gp.web_load.is_some() || app.gp.web_run.is_some() || app.gp.left_run.is_some() || app.gp.assistant_run.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

/// Progress of a one-click GeoLibre runner install.
#[derive(Default)]
pub struct Install {
    pub cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub done: u64,
    pub total: Option<u64>,
    /// The installed program, or why it failed; set when the install ends.
    pub result: Option<Result<String, String>>,
}

/// A parameter taking several layers in order (a GeoLibre tool's list of rasters, such as the
/// bands of a composite): one row per layer, which can be moved up, down or removed, and a list
/// adding one of the `offered` layers not yet in it. The value is the names separated by `;`.
fn layer_list(form: &mut GpForm, ui: &mut Ui, param: &'static str, cur: &str, offered: Vec<String>) {
    let mut names: Vec<String> = cur.split(';').map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).collect();
    let mut changed = false;
    let mut action: Option<(usize, i8)> = None;
    let count = names.len();
    for (i, name) in names.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(format!("{}.", i + 1)).size(12.0));
            // The buttons on the right, the name in what they leave.
            let row = vec2(ui.available_width(), ui.spacing().interact_size.y);
            ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if crate::widgets::icon_button(ui, "close", tl!("Remove")).clicked() {
                    action = Some((i, 0));
                }
                if ui.add_enabled(i + 1 < count, egui::Button::new("▼").small()).on_hover_text(tl!("Move down")).clicked() {
                    action = Some((i, 1));
                }
                if ui.add_enabled(i > 0, egui::Button::new("▲").small()).on_hover_text(tl!("Move up")).clicked() {
                    action = Some((i, -1));
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(egui::RichText::new(crate::i18n::shaped(name)).size(12.0)).truncate());
                });
            });
        });
    }
    match action {
        Some((i, 0)) if i < names.len() => {
            names.remove(i);
            changed = true;
        }
        Some((i, -1)) if i > 0 && i < names.len() => {
            names.swap(i, i - 1);
            changed = true;
        }
        Some((i, 1)) if i + 1 < names.len() => {
            names.swap(i, i + 1);
            changed = true;
        }
        _ => {}
    }
    // A name holding the separator would come back as two entries: not offered.
    let left: Vec<String> = offered.into_iter().filter(|o| !o.contains(';') && !names.contains(o)).collect();
    ui.add_enabled_ui(!left.is_empty(), |ui| {
        egui::ComboBox::from_id_salt(("gp_list", param))
            .selected_text(tl!("Add"))
            .width(ui.available_width() - 4.0)
            .show_ui(ui, |ui| {
                for o in left {
                    if ui.selectable_label(false, crate::i18n::shaped(&o)).clicked() {
                        names.push(o);
                        changed = true;
                    }
                }
            })
            .response
            .on_hover_text(tl!("Add"));
    });
    // A file not opened as a layer, typed in (the runner reads paths on disk).
    #[cfg(not(target_arch = "wasm32"))]
    {
        let path = form.drafts.entry(param).or_default();
        let edit = ui.add(egui::TextEdit::singleline(path).hint_text(tl!("Add a file path")).desired_width(ui.available_width() - 4.0));
        let path_name = path.trim();
        if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !path_name.is_empty() && !path_name.contains(';') {
            names.push(path_name.to_string());
            changed = true;
            path.clear();
        }
    }
    if changed {
        form.values.insert(param, names.join(";"));
    }
}

/// Whether a layer parameter's picker offers no layer (`—`), to leave it out again once one is
/// picked: when it is optional and names no layer as its default. One that does would run with
/// that layer when left empty (its default is filled in then), so `—` would show one layer and
/// run with another (#1517). A built-in tool's `layer` picker offers none (Generate Tessellation's
/// follows the active layer).
fn no_layer_offered(p: &rustgis_engine::analysis::ParamSpec) -> bool {
    !p.required && serde_json::from_str::<String>(p.default).map_or(true, |n| n.is_empty())
}

impl GpForm {
    /// Opens a tool, pre-filling layer parameters from the active layer. An external tool's
    /// optional input stays empty until it's picked: it changes what the tool does, as a weight
    /// or a mask would (#1517). A built-in tool's is filled as before; the form shows Generate
    /// Tessellation's, the only one, when its options ask for it (`applies`).
    pub fn open(&mut self, tool: Option<&'static str>, s: &Session) {
        self.generation = self.generation.wrapping_add(1);
        self.picking_save = None;
        self.tool = tool;
        self.values.clear();
        self.tables.clear();
        self.files.clear();
        #[cfg(target_arch = "wasm32")]
        {
            self.handles.clear();
            self.requests.clear();
        }
        self.drafts.clear();
        self.last = None;
        let Some(spec) = tool.and_then(rustgis_engine::analysis::tool) else { return };
        let active = s.active_layer.and_then(|id| s.map().layer(id));
        let external = rustgis_engine::analysis::is_external(spec);
        for p in spec.params {
            let v = match p.kind {
                // Picking the active polygon for both Clip fields can reproduce the input.
                ParamKind::PolygonLayer if spec.id == "clip" && p.name == "clip" => None,
                ParamKind::Layer
                | ParamKind::PolygonLayer
                | ParamKind::PointLayer
                | ParamKind::LineLayer
                | ParamKind::RasterLayer
                | ParamKind::VectorLayer
                    if (external || matches!(spec.id, "lidarGrid" | "traceNetwork" | "streetsFromOsm" | "transitAccess"))
                        && !p.required =>
                {
                    // A layer it names as its default is what a run without one uses (the
                    // default is filled in then): shown, so the form runs with what it shows.
                    serde_json::from_str::<String>(p.default).ok().filter(|n| !n.is_empty())
                }
                ParamKind::LineLayer => active
                    .filter(|l| l.geometry_type() == GeometryType::Polyline)
                    .or_else(|| s.map().layers.iter().find(|l| l.geometry_type() == GeometryType::Polyline))
                    .map(|l| l.name.clone()),
                ParamKind::Layer => active.map(|l| l.name.clone()),
                ParamKind::PolygonLayer => active
                    .filter(|l| l.geometry_type() == GeometryType::Polygon)
                    .or_else(|| s.map().layers.iter().find(|l| l.geometry_type() == GeometryType::Polygon))
                    .map(|l| l.name.clone()),
                ParamKind::PointLayer => active
                    .filter(|l| l.geometry_type() == GeometryType::Point)
                    .or_else(|| s.map().layers.iter().find(|l| l.geometry_type() == GeometryType::Point))
                    .map(|l| l.name.clone()),
                ParamKind::RasterLayer => {
                    active.filter(|l| l.is_raster()).or_else(|| s.map().layers.iter().find(|l| l.is_raster())).map(|l| l.name.clone())
                }
                ParamKind::VectorLayer => {
                    active.filter(|l| !l.is_raster()).or_else(|| s.map().layers.iter().find(|l| !l.is_raster())).map(|l| l.name.clone())
                }
                _ => serde_json::from_str::<Value>(p.default).ok().map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())),
            };
            if let Some(v) = v {
                self.values.insert(p.name, v);
            }
        }
    }

    /// Puts a standalone table, by its id, in the open tool's input that takes one: a required
    /// one before an optional one.
    pub fn pick_table(&mut self, id: u32, s: &Session) {
        let spec = self.tool.and_then(rustgis_engine::analysis::tool);
        // Into a required input that takes a table before an optional one, as `first_layer`
        // orders them.
        let layers = || spec.into_iter().flat_map(|t| t.params.iter()).filter(|p| p.kind == ParamKind::Layer);
        let input = layers().find(|p| p.required).or_else(|| layers().next());
        if let (Some(p), Some(t)) = (input, s.project.table(id)) {
            self.values.insert(p.name, t.name.clone());
            self.tables.insert(p.name, id);
        }
    }

    /// Fills the open tool's form with `given` values by parameter name, over its own (a run
    /// opened again from the History pane, #539), as text in the form each field takes and sends
    /// back: several layers `;`-separated, a standalone table (given by its id) by its name and
    /// picked by its id, a switch `true`/`false`.
    pub fn fill(&mut self, given: &serde_json::Map<String, Value>) {
        let Some(spec) = self.tool.and_then(rustgis_engine::analysis::tool) else { return };
        for p in spec.params {
            let text = match (p.kind, given.get(p.name)) {
                (ParamKind::Fields { .. } | ParamKind::FieldStatistics { .. }, Some(v)) => v.to_string(),
                (_, None | Some(Value::Null)) => continue,
                (ParamKind::RasterLayers | ParamKind::VectorLayers, Some(Value::Array(a))) => {
                    a.iter().map(|x| x.as_str().map_or_else(|| x.to_string(), str::to_string)).collect::<Vec<_>>().join(";")
                }
                (ParamKind::Layer, Some(Value::Number(n))) => {
                    let Some(id) = n.as_u64().and_then(|id| u32::try_from(id).ok()) else { continue };
                    self.tables.insert(p.name, id);
                    given.get(&format!("{}_name", p.name)).and_then(Value::as_str).map_or_else(|| id.to_string(), str::to_string)
                }
                (_, Some(Value::String(t))) => t.clone(),
                (_, Some(other)) => other.to_string(),
            };
            self.values.insert(p.name, text);
        }
    }
}

/// The card that stands for the GeoLibre tools on a phone, which can't run their program.
fn no_geolibre_here(ui: &mut Ui, t: &Tokens) {
    ui.add_space(6.0);
    egui::Frame::NONE.stroke(Stroke::new(1.0, t.border)).corner_radius(CornerRadius::same(6)).inner_margin(egui::Margin::same(10)).show(
        ui,
        |ui| {
            ui.set_width(ui.available_width());
            ui.label(egui::RichText::new(tl!("Whitebox and GeoLibre tools")).font(semibold(13.0)));
            ui.label(
                egui::RichText::new(tl!(
                    "Not on a phone: these tools run as a program of their own, which a phone can't run. Use them in RustGIS on a computer."
                ))
                .size(11.5)
                .color(t.text_dim),
            );
        },
    );
}

/// Collects an install even when the Tools pane is closed. Preferences belong to the
/// application, so completion is independent of which project is currently open.
/// Installer feedback never replaces the result of a tool run.
pub(crate) fn poll_geolibre_install(app: &mut RustGisApp, ctx: &egui::Context) {
    // An install that just finished: use the runner, and remember it.
    let finished = app.gp.install.as_ref().and_then(|st| {
        let mut st = st.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        st.result.take()
    });
    if let Some(result) = finished {
        app.gp.install = None;
        // The worker's cancellation result is distinct from a failure followed by a late click.
        if result.as_ref().is_err_and(|error| error == "GeoLibre installation cancelled") {
            app.session.notify(tl!("GeoLibre installation cancelled"), false);
            app.gp.install_error = None;
            return;
        }
        let mark = app.session.notice_mark();
        match result.and_then(|path| app.run("gp.setGeolibre", json!({"path": path})).map(|_| path)) {
            Ok(path) => {
                if let Some(save) = &app.services.save_pref {
                    save("geolibre_runner", &path);
                }
                app.gp.install_error = None;
                let count = geolibre_status()["tools"].as_u64().unwrap_or(0);
                let key = if count == 1 { "GeoLibre tool installed: {count} tool" } else { "GeoLibre tools installed: {count} tools" };
                app.session.notify(crate::i18n::fmt(key, &[("count", &count.to_string())]), false);
            }
            Err(e) => {
                app.command_failed("gp.installGeolibre", &e, mark);
                app.gp.install_error = Some(Session::redacted(&e).as_str().to_string());
            }
        }
    }
    if app.gp.install.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

/// Draws the running install's received bytes and acknowledges Cancel while a read unwinds.
fn geolibre_install_progress(ui: &mut Ui, install: &std::sync::Mutex<Install>) {
    let (done, total, cancel) = {
        let st = install.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        (st.done, st.total, st.cancel.clone())
    };
    let cancelled = cancel.load(std::sync::atomic::Ordering::Relaxed);
    let text = crate::i18n::fmt(
        if cancelled { "Cancelling… {size}" } else { "Downloading… {size}" },
        &[("size", &rustgis_engine::grids::size_text(done))],
    );
    let bar = egui::ProgressBar::new(total.map(|t| done as f32 / t.max(1) as f32).unwrap_or(0.0)).text(text);
    ui.add(if total.is_some() { bar } else { bar.animate(true) });
    if ui.add_enabled(!cancelled, egui::Button::new(tl!("Cancel"))).clicked() {
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
}

/// Where to get the GeoLibre tools when the runner isn't installed (desktop and CLI builds only).
/// Sets the GeoLibre runner chosen in Locate and remembers it.
#[cfg(not(target_arch = "wasm32"))]
fn geolibre_located(app: &mut RustGisApp, picked: Option<String>) -> Result<Value, String> {
    let Some(path) = picked else { return Ok(Value::Null) };
    match app.run("gp.setGeolibre", json!({"path": path})) {
        Ok(_) => {
            if let Some(save) = &app.services.save_pref {
                save("geolibre_runner", &path);
            }
            app.gp.install_error = None;
        }
        Err(e) => app.gp.install_error = Some(Session::redacted(&e).as_str().to_string()),
    }
    Ok(Value::Null)
}

fn geolibre_card(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    // Read directly, not through Session::run: a command each frame would bump the session's
    // revision and make the views redraw. The status itself is cached in the runner module.
    let status = geolibre_status();
    if status["supported"] != true {
        // A phone's build leaves the suite out (its runner is a program, which a phone's apps
        // can't start): said where the card would be, so the tools aren't simply missing (#1902).
        if !rustgis_engine::data::RUNS_PROGRAMS && !cfg!(target_arch = "wasm32") {
            no_geolibre_here(ui, t);
        }
        return;
    }
    if status["web"] == true {
        geolibre_web_card(app, ui, t);
        return;
    }
    // An installed runner that lists no tools (broken, or a failed download of its list): it
    // can still be removed from here.
    if status["installed"] == true {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(tl!("The installed GeoLibre runner lists no tools.")).size(11.0).color(t.text_dim));
            geolibre_uninstall(app, ui, t);
        });
        if let Some(e) = &app.gp.uninstall_error {
            ui.push_id("uninstall_error", |ui| crate::diagnosticlog::error_line(ui, e, |text| text.size(11.0).color(t.red)));
        }
    }
    // The pinned release's page, as `gp::geolibre_status` gives it; none, no link (never the latest
    // release, which may be one this version can't run).
    let download = status["download"].as_str().map(str::to_string);
    ui.add_space(6.0);
    egui::Frame::NONE.stroke(Stroke::new(1.0, t.border)).corner_radius(CornerRadius::same(6)).inner_margin(egui::Margin::same(10)).show(
        ui,
        |ui| {
            ui.set_width(ui.available_width());
            ui.label(egui::RichText::new(tl!("Whitebox and GeoLibre tools")).font(semibold(13.0)));
            ui.label(
                egui::RichText::new(tl!(
                    "Over 1,000 raster, vector, LiDAR, hydrology and terrain tools, from an optional download of about 20 MB."
                ))
                .size(11.5)
                .color(t.text_dim),
            );
            geolibre_passed_over(app, ui, t, true);
            ui.add_space(6.0);
            match &app.gp.install {
                Some(install) => geolibre_install_progress(ui, install),
                None => {
                    #[cfg(not(target_arch = "wasm32"))]
                    if crate::widgets::primary_button(ui, tl!("Install Whitebox and GeoLibre tools"), true, vec2(0.0, 28.0)).clicked() {
                        start_geolibre_install(app, ui.ctx());
                    }
                    ui.add_space(2.0);
                    ui.horizontal_wrapped(|ui| {
                        // "Or" only when something follows it: the browser has no download link
                        // and no Locate….
                        if download.is_some() || cfg!(not(target_arch = "wasm32")) {
                            ui.label(egui::RichText::new(tl!("Or")).size(11.0).color(t.text_dim));
                        }
                        if let Some(download) = &download {
                            ui.add(
                                egui::Hyperlink::from_label_and_url(tl!("Download the GeoLibre runner"), download).open_in_new_tab(true),
                            );
                        }
                        #[cfg(not(target_arch = "wasm32"))]
                        if ui.small_button(tl!("Locate…")).clicked() {
                            let _ = app.ask_open_file(Some(tl!("Locate the GeoLibre runner")), &[], None, geolibre_located);
                        }
                    });
                }
            }
            if let Some(error) = &app.gp.install_error {
                ui.push_id("install_error", |ui| crate::diagnosticlog::error_line(ui, error, |text| text.size(11.0).color(t.red)));
            }
        },
    );
}

/// Starts installing the pinned GeoLibre runner on its own thread, which
/// [`poll_geolibre_install`] collects: the card's Install button, and Update for a runner older
/// than the pinned release ([`geolibre_outdated`]).
#[cfg(not(target_arch = "wasm32"))]
fn start_geolibre_install(app: &mut RustGisApp, ctx: &egui::Context) {
    let st = std::sync::Arc::new(std::sync::Mutex::new(Install::default()));
    app.gp.install = Some(st.clone());
    app.gp.install_error = None;
    let ctx = ctx.clone();
    let cancel = st.lock().unwrap_or_else(std::sync::PoisonError::into_inner).cancel.clone();
    let spawned = std::thread::Builder::new().name("geolibre-install".into()).spawn(move || {
        let result = rustgis_engine::cmd::gp::install_geolibre_cancellable(
            &|done, total| {
                if let Ok(mut s) = st.lock() {
                    s.done = done;
                    s.total = total;
                }
            },
            &cancel,
        );
        if let Ok(mut s) = st.lock() {
            s.result = Some(result);
        }
        ctx.request_repaint();
    });
    if let Err(e) = spawned {
        app.gp.install = None;
        let error = Session::redacted(&e.to_string());
        app.gp.install_error = Some(error.as_str().to_string());
        app.session.notify_redacted(error, true);
    }
}

/// That the GeoLibre runner in use is older than the release this RustGIS was built for (#4076),
/// under the tools' heading, with Update, which installs the pinned release (the install's
/// progress while it runs; a failure is said in a notice, by `poll_geolibre_install`). Update waits while a
/// tool, a model, a script or the Assistant runs ([`geolibre_runs_under_way`]).
#[cfg(not(target_arch = "wasm32"))]
fn geolibre_outdated(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    // None under the layout tests, as `geolibre_status` says: what a machine has installed differs.
    #[cfg(all(any(test, feature = "testing"), target_os = "linux"))]
    if crate::i18n::pseudo::on() {
        return;
    }
    let Some(note) = rustgis_engine::cmd::gp::geolibre_outdated() else { return };
    ui.add_space(4.0);
    ui.label(egui::RichText::new(note).size(11.0).color(t.red));
    match &app.gp.install {
        Some(install) => geolibre_install_progress(ui, install),
        None => {
            if ui.add_enabled(!geolibre_runs_under_way(app), egui::Button::new(tl!("Update")).small()).clicked() {
                start_geolibre_install(app, ui.ctx());
            }
        }
    }
}

/// Whether a tool, a model, a script or the Assistant is running (a model or a script runs in the
/// read queue, with file reads, which Update also waits for): a GeoLibre runner switched under one
/// stops its next GeoLibre step ("the GeoLibre runner changed…"), so Update waits for them.
#[cfg(not(target_arch = "wasm32"))]
fn geolibre_runs_under_way(app: &RustGisApp) -> bool {
    app.gp.tool_run.is_some() || app.workflow.job.is_some() || crate::readjob::busy(app) || app.assistant.busy()
}

/// Whether Run of `spec` waits for the GeoLibre install under way: the install switches the
/// runner when it ends, which would stop a GeoLibre tool's run started meanwhile.
#[cfg(not(target_arch = "wasm32"))]
fn waits_for_geolibre_install(app: &RustGisApp, spec: &rustgis_engine::analysis::ToolSpec) -> bool {
    app.gp.install.is_some() && rustgis_engine::cmd::gp::is_geolibre_tool(spec)
}

/// Why a GeoLibre runner that was found (or remembered from Locate…) isn't used, its version
/// being outside the range this RustGIS works with: which one and how to fix it, shown on the card
/// and, while another runner is in use, under the tools' heading. Once: on the card
/// (`shown_below`), not when the Locate… error drawn below it already says it.
fn geolibre_passed_over(app: &RustGisApp, ui: &mut Ui, t: &Tokens, shown_below: bool) {
    // None under the layout tests, as `geolibre_status` says: what a machine has installed differs.
    #[cfg(all(any(test, feature = "testing"), target_os = "linux"))]
    if crate::i18n::pseudo::on() {
        return;
    }
    let Some(note) = rustgis_engine::cmd::gp::geolibre_passed_over() else { return };
    if shown_below && app.gp.install_error.as_deref() == Some(note.as_str()) {
        return;
    }
    ui.add_space(4.0);
    ui.label(egui::RichText::new(note).size(11.0).color(t.red));
}

/// Uninstalls the GeoLibre tools (a second press confirms): natively the runner that Install
/// put in place (not one of the user's own, found with Locate… or on the `PATH`); in the
/// browser, the loaded tools, which then stop loading at startup.
fn geolibre_uninstall(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    let status = geolibre_status();
    let web = status["web"] == true;
    if !web && status["installed"] != true {
        return;
    }
    let label = match (web, app.gp.confirm_uninstall) {
        (_, true) => tl!("Confirm uninstall"),
        (true, false) => tl!("Remove"),
        (false, false) => tl!("Uninstall"),
    };
    let tip = if web {
        tl!("Unload the GeoLibre tools and stop loading them when RustGIS starts.")
    } else {
        tl!("Delete the GeoLibre runner that RustGIS installed. Install it again at any time.")
    };
    let text = egui::RichText::new(label).size(11.0);
    let resp = ui.small_button(if app.gp.confirm_uninstall { text.color(t.red) } else { text }).on_hover_text(tip);
    if !resp.clicked() {
        // A click elsewhere takes back the first press.
        if app.gp.confirm_uninstall && ui.input(|i| i.pointer.any_click()) && !resp.hovered() {
            app.gp.confirm_uninstall = false;
        }
        return;
    }
    if !app.gp.confirm_uninstall {
        app.gp.confirm_uninstall = true;
        return;
    }
    app.gp.confirm_uninstall = false;
    match app.run("gp.uninstallGeolibre", Value::Null) {
        Ok(_) => {
            if let Some(save) = &app.services.save_pref {
                // Forget the runner Install remembered (or, in the browser, the loaded tools).
                if web {
                    save("geolibre_web", "off");
                } else {
                    save("geolibre_runner", "");
                }
            }
            app.gp.uninstall_error = None;
            app.gp.install_error = None;
        }
        Err(e) => app.gp.uninstall_error = Some(e),
    }
}

/// The GeoLibre tools in the interface's language (#2224): **Translate tools** downloads
/// GeoLibre's pack for it, on a thread (one request of about 2 MB); **Remove translations**
/// deletes the kept one. Nothing for English, or a language GeoLibre has no pack for.
#[cfg(not(target_arch = "wasm32"))]
fn geolibre_language(app: &mut RustGisApp, ui: &mut Ui) {
    let lang = crate::i18n::current().code();
    // One download at a time, whatever the language now: a second one would take the first's
    // place, and the first's result (or failure) would never be shown.
    if let Some((_, slot)) = &app.gp.language_download {
        let done = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        match done {
            // A pack that names none of these tools (made for another runner version) would leave
            // them in English under Remove translations, without a word.
            Some(Ok(0)) => {
                app.gp.language_download = None;
                app.gp.language_error = Some(
                    tl!("The downloaded translations name none of these tools: they may be for another GeoLibre version.").to_string(),
                );
            }
            Some(Ok(_)) => {
                app.gp.language_download = None;
                app.gp.language_error = None;
            }
            Some(Err(e)) => {
                app.gp.language_download = None;
                app.gp.language_error = Some(e);
            }
            None => {
                ui.spinner().on_hover_text(tl!("Downloading the tool translations…"));
                return;
            }
        }
    }
    if !rustgis_engine::cmd::gp::geolibre_language_available(lang) {
        return;
    }
    if rustgis_engine::cmd::gp::geolibre_language_in_use(lang) {
        let resp = ui
            .small_button(egui::RichText::new(tl!("Remove translations")).size(11.0))
            .on_hover_text(tl!("Show these tools in English again"));
        if resp.clicked() {
            app.gp.language_error = app.run("gp.uninstallGeolibreLanguage", json!({"locale": lang})).err();
        }
        return;
    }
    let tip = crate::i18n::fmt(
        "Download GeoLibre's translations of these tools into {language} (about 2 MB, from languages.geolibre.app)",
        &[("language", crate::i18n::current().name())],
    );
    if ui.small_button(egui::RichText::new(tl!("Translate tools")).size(11.0)).on_hover_text(tip).clicked() {
        let slot: crate::Slot<Result<usize, String>> = Default::default();
        app.gp.language_download = Some((lang, slot.clone()));
        app.gp.language_error = None;
        let ctx = ui.ctx().clone();
        let spawned = std::thread::Builder::new().name("geolibre-language".into()).spawn(move || {
            let result = rustgis_engine::cmd::gp::install_geolibre_language(lang);
            if let Ok(mut s) = slot.lock() {
                *s = Some(result);
            }
            ctx.request_repaint();
        });
        if let Err(e) = spawned {
            app.gp.language_download = None;
            app.gp.language_error = Some(e.to_string());
        }
    }
}

/// The browser's version of the card: load the WASI runner's tools.
fn geolibre_web_card(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    ui.add_space(6.0);
    egui::Frame::NONE
        .stroke(Stroke::new(1.0, t.border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(egui::RichText::new(tl!("Whitebox and GeoLibre tools")).font(semibold(13.0)));
            ui.label(
                egui::RichText::new(tl!(
                    "Over 1,000 raster, vector, LiDAR, hydrology and terrain tools that run in the browser, from a one-time download of about 25 MB."
                ))
                .size(11.5)
                .color(t.text_dim),
            );
            ui.add_space(6.0);
            if app.gp.web_load.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(egui::RichText::new(tl!("Loading the GeoLibre tools…")).size(11.5));
                });
            } else if crate::widgets::primary_button(ui, tl!("Load Whitebox and GeoLibre tools"), true, vec2(0.0, 28.0)).clicked() {
                app.gp.install_error = None;
                start_geolibre_load(app);
            }
            if let Some(error) = &app.gp.install_error {
                ui.push_id("install_error", |ui| crate::diagnosticlog::error_line(ui, error, |text| text.size(11.0).color(t.red)));
            }
        });
}

/// Whether a tool's parameter of `kind` takes layer `l`, as the tool's form and the Script pane
/// offer layers: by its geometry, or raster or not; any for a `Layer`. False for a kind that isn't
/// a layer's.
pub(crate) fn takes_layer(kind: ParamKind, l: &rustgis_engine::map::Layer) -> bool {
    match kind {
        ParamKind::Layer => true,
        ParamKind::PolygonLayer => l.geometry_type() == GeometryType::Polygon,
        ParamKind::PointLayer => l.geometry_type() == GeometryType::Point,
        ParamKind::LineLayer => l.geometry_type() == GeometryType::Polyline,
        ParamKind::RasterLayer | ParamKind::RasterLayers => l.is_raster(),
        ParamKind::VectorLayer | ParamKind::VectorLayers => !l.is_raster(),
        _ => false,
    }
}

/// Whether a tool's parameter of `kind` takes field `i` of `d`: a numeric one for a
/// `NumericField`, one holding coordinates for a `CoordinateField`, one without a `,` or `;` for
/// `FieldNames` (runners split the text list at commas, some at semicolons too, so such a name
/// can't be one entry), any for a `Field`. False for a kind that isn't a field's.
pub(crate) fn takes_field(kind: ParamKind, d: &rustgis_engine::data::Dataset, i: usize) -> bool {
    match kind {
        ParamKind::Field | ParamKind::Fields { .. } => true,
        ParamKind::FieldNames => d.fields.get(i).is_some_and(|f| !f.name.contains([',', ';'])),
        ParamKind::NumericField => d.fields.get(i).is_some_and(|f| f.ty.is_numeric()),
        ParamKind::CoordinateField => rustgis_engine::analysis::holds_coordinates(d, i),
        _ => false,
    }
}

/// The tool's first layer parameter, whose fields its field parameters take: a required one
/// before an optional one, which an external tool's form leaves empty (#1517).
pub(crate) fn first_layer(spec: &rustgis_engine::analysis::ToolSpec) -> Option<&rustgis_engine::analysis::ParamSpec> {
    let layers = || {
        spec.params.iter().filter(|p| {
            matches!(
                p.kind,
                ParamKind::Layer | ParamKind::PolygonLayer | ParamKind::PointLayer | ParamKind::LineLayer | ParamKind::VectorLayer
            )
        })
    };
    layers().find(|p| p.required).or_else(|| layers().next())
}

/// The layer parameter a new output is named after: a required one of any kind, a raster
/// too (Topo Render's DEM), before `first_layer`. Only the desktop's Save As names one.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn output_layer(spec: &rustgis_engine::analysis::ToolSpec) -> Option<&rustgis_engine::analysis::ParamSpec> {
    spec.params
        .iter()
        .find(|p| {
            p.required
                && matches!(
                    p.kind,
                    ParamKind::Layer
                        | ParamKind::PolygonLayer
                        | ParamKind::PointLayer
                        | ParamKind::LineLayer
                        | ParamKind::VectorLayer
                        | ParamKind::RasterLayer
                )
        })
        .or_else(|| first_layer(spec))
}

/// The most specific `<input>_…` prefix wins; otherwise use the first attribute input.
pub(crate) fn layer_for_param<'a>(
    spec: &'a rustgis_engine::analysis::ToolSpec,
    param_name: &str,
) -> Option<&'a rustgis_engine::analysis::ParamSpec> {
    // Transit Access sums a field on the destinations, even though origins come first.
    if spec.id == "transitAccess" && param_name == "weightField" {
        return spec.params.iter().find(|p| p.name == "destinations");
    }
    spec.params
        .iter()
        .filter(|p| {
            matches!(
                p.kind,
                ParamKind::Layer | ParamKind::PolygonLayer | ParamKind::PointLayer | ParamKind::LineLayer | ParamKind::VectorLayer
            ) && param_name.strip_prefix(p.name).is_some_and(|rest| rest.starts_with('_'))
        })
        .max_by_key(|p| p.name.len())
        .or_else(|| first_layer(spec))
}

/// Editable field names with suggestions: manifests may describe new columns, not just inputs.
/// A list appends names without replacing its earlier entries; manually typed syntax is retained.
/// `hint` shows in the empty box (the default a run uses).
pub(crate) fn field_suggestions<'a>(
    ui: &mut Ui,
    id: egui::Id,
    value: &mut String,
    label: &str,
    hint: &str,
    fields: impl Iterator<Item = &'a str>,
    multiple: bool,
) -> egui::Response {
    let mut picked = None;
    let mut response = ui
        .horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                egui::ComboBox::from_id_salt(id)
                    .selected_text(tl!("Fields"))
                    .width(70.0)
                    .show_ui(ui, |ui| {
                        for field in fields {
                            if ui.selectable_label(false, field).clicked() {
                                picked = Some(field);
                            }
                        }
                    })
                    .response
                    .on_hover_text(tl!("Choose a field"));
                ui.add(egui::TextEdit::singleline(&mut *value).hint_text(hint).desired_width(f32::INFINITY)).on_hover_text(label)
            })
            .inner
        })
        .inner;
    if let Some(field) = picked {
        if !multiple || value.trim().is_empty() {
            value.clear();
            value.push_str(field);
            response.mark_changed();
        } else if !value.split([',', ';']).any(|part| part.trim().eq_ignore_ascii_case(field)) {
            // Tools find a field regardless of ASCII case (`Dataset::field_index`), so `Name` after
            // `name` is the same field.
            let separator = if value.contains(';') { ';' } else { ',' };
            if !value.trim_end().ends_with([',', ';']) {
                value.push(separator);
            }
            value.push_str(field);
            response.mark_changed();
        }
    }
    response
}

/// The layer or table of name `name`, as a tool finds its input: a layer by its name, else a
/// table (by its name, else its id).
pub(crate) fn input_dataset<'a>(session: &'a Session, name: &str) -> Option<&'a rustgis_engine::data::Dataset> {
    session.map().layer_by_name(name).map(|l| &l.dataset).or_else(|| input_table(session, name).map(|t| &t.dataset))
}

/// The standalone table of name `name`, as a tool finds one: by its name, else its id.
pub(crate) fn input_table<'a>(session: &'a Session, name: &str) -> Option<&'a rustgis_engine::project::Table> {
    let tables = &session.project.tables;
    rustgis_engine::project::find_table(tables, name).and_then(|i| tables.get(i))
}

/// Whether Find Tools shows `tool` for `q`, the search as [`TreeNode::fold`] folds it (lower case,
/// no accents): its name or summary as shown (translated) or in English, or its id, holds it.
/// `curvas de nivel` finds `Curvas de nível a partir de raster`, `dissolver` the built-in
/// Dissolve shown as `Dissolver` (#2224).
///
/// [`TreeNode::fold`]: rustgis_engine::plugins::TreeNode::fold
fn tool_matches(q: &str, tool: &rustgis_engine::analysis::ToolSpec) -> bool {
    let fold = rustgis_engine::plugins::TreeNode::fold;
    q.is_empty()
        || tool.id.to_lowercase().contains(q)
        || [tool.name, tool.summary].into_iter().any(|en| {
            let shown = crate::i18n::t_raw(en);
            fold(en).contains(q) || (shown != en && fold(shown).contains(q))
        })
}

/// Whether parameter `name` applies to the options picked in the tool form.
fn param_applies(app: &RustGisApp, spec: &rustgis_engine::analysis::ToolSpec, name: &str) -> bool {
    let value = |n: &str| {
        let text = app.gp.values.get(n).cloned().unwrap_or_default();
        if spec.params.iter().any(|p| p.name == n && crate::fieldlists::input(p.kind).is_some()) {
            let value = crate::fieldlists::form_value(&text);
            value.as_str().map(str::to_string).unwrap_or_else(|| value.to_string())
        } else {
            text
        }
    };
    rustgis_engine::analysis::param_applies(spec.id, name, &value)
}

fn tool_form_number(tool: &str, name: &str, text: &str) -> Value {
    // JSON turns non-finite numbers into null, which these tools read as the
    // default snap distance. Keep the text for their distance validator.
    let snap = name == "snapDistance" && matches!(tool, "traceNetwork" | "serviceArea" | "odCostMatrix");
    match text.trim().parse::<f64>() {
        Ok(n) if !snap || n.is_finite() => json!(n),
        _ => json!(text),
    }
}

/// Builds the form's parameters and starts the tool run.
fn launch_tool_form(app: &mut RustGisApp, spec: &'static rustgis_engine::analysis::ToolSpec, ctx: &egui::Context) {
    #[cfg(target_arch = "wasm32")]
    let _ = ctx;
    // Explain the same refusal as the runner in the interface language, before starting a job.
    if let Some((tool, flag)) = rustgis_engine::cmd::gp::geolibre_output_folder(spec) {
        let mut lines = vec![tl!("RustGIS can't keep output folders.").to_string()];
        if tool == "raster_to_tiles" {
            lines.push(crate::i18n::fmt("For a single tile archive, use {tool}.", &[("tool", tl_raw!("Raster to PMTiles"))]));
        }
        lines.push(crate::i18n::fmt(
            "To save separate files, run `geolibre {tool}` with `--{flag}` in a terminal on your computer.",
            &[("tool", tool), ("flag", flag)],
        ));
        app.gp.last = Some((false, lines));
        return;
    }
    let mut params = serde_json::Map::new();
    // The tools of a suite or a plugin read their inputs as text; a plugin's is handed
    // every parameter, so it gets only those it declares.
    let builtin = rustgis_engine::analysis::external_source(spec).is_none();
    let plugin = spec.id.starts_with(rustgis_engine::plugins::PREFIX);
    for p in spec.params.iter().filter(|p| param_applies(app, spec, p.name)) {
        if let Some(v) = app.gp.values.get(p.name).filter(|v| !v.trim().is_empty()) {
            let val = match (p.kind, app.gp.tables.get(p.name)) {
                // A table goes by its id: a number, which no name is taken for. Its name
                // goes beside it (`input_name`) for whoever reads the run afterwards; the
                // tools read only the parameters they know.
                (ParamKind::Layer, Some(id)) => {
                    let note = format!("{}_name", p.name);
                    if !plugin && !spec.params.iter().any(|q| q.name == note) {
                        params.insert(note, json!(v));
                    }
                    if builtin { json!(id) } else { json!(id.to_string()) }
                }
                (ParamKind::Number, _) => tool_form_number(spec.id, p.name, v),
                // Plugin commands take the selected contents in JSON.
                (ParamKind::Path, _) if !builtin && app.gp.files.get(p.name).is_some_and(|(n, _)| n == v) => {
                    use base64::Engine;
                    let bytes = app.gp.files.get(p.name).map(|(_, b)| b.as_slice()).unwrap_or_default();
                    json!({"name": v, "data": base64::engine::general_purpose::STANDARD.encode(bytes)})
                }
                (ParamKind::Fields { .. } | ParamKind::FieldStatistics { .. }, _) => crate::fieldlists::form_value(v),
                (ParamKind::Bool, _) => json!(v == "true"),
                _ => json!(v),
            };
            params.insert(p.name.to_string(), val);
        }
    }
    let params = Value::Object(params);
    #[cfg(target_arch = "wasm32")]
    if builtin
        && rustgis_engine::cmd::gp::worker::supports(spec.id)
        && let Some(run) = app.services.analysis_run
    {
        match rustgis_engine::cmd::gp::worker::start(&mut app.session, spec.id, &params) {
            Ok((id, packet)) => {
                let output = crate::Slot::default();
                let progress = crate::Slot::default();
                let files: Vec<_> = app.gp.handles.iter().filter(|(k, _)| params.get(**k).is_some()).map(|(&k, v)| (k, v.id)).collect();
                run(packet, files.clone(), output.clone(), progress.clone());
                app.gp.worker = Some(WorkerRun { files, id, tool: spec.id, output, progress, recording: app.current_recording_gen() });
                app.gp.last = None;
            }
            Err(e) => app.gp.last = Some((false, vec![e])),
        }
        return;
    }
    if rustgis_engine::cmd::gp::is_geolibre_tool(spec) && app.services.geolibre_run.is_some() {
        // The browser's runner is asynchronous: start it, and `poll_geolibre` finishes.
        match rustgis_engine::cmd::gp::external_start(&mut app.session, spec.id, &params) {
            Ok(run) => {
                let (id, slot) = (run.id, crate::Slot::default());
                if let Some(start) = &app.services.geolibre_run {
                    start(run, slot.clone());
                }
                app.gp.web_run = Some((id, spec.id, slot, app.current_recording_gen()));
                app.gp.last = None;
            }
            Err(e) => app.gp.last = Some((false, vec![e])),
        }
    } else if plugin && !cfg!(target_arch = "wasm32") {
        // On a thread of its own: a plugin tool may run for minutes.
        #[cfg(not(target_arch = "wasm32"))]
        start_plugin_run(app, spec.id, &params, ctx);
    } else if !cfg!(target_arch = "wasm32") {
        // A built-in tool too, with its progress and Cancel; the browser has no threads.
        #[cfg(not(target_arch = "wasm32"))]
        start_tool_run(app, spec.id, &params, ctx);
    } else {
        let r = app.run("gp.run", json!({"tool": spec.id, "params": params}));
        app.gp.last = Some(match r {
            Ok(_) => (true, app.session.project.gp_history.last().map(|h| h.messages.clone()).unwrap_or_default()),
            Err(e) => (false, vec![e]),
        });
        app.map.invalidate();
    }
}

/// A resolved input binding for a tool form, kept across its asynchronous output pickers.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
enum GpBinding {
    /// A layer input the tool resolves by this name; also keeps the id/instance it resolved to.
    Layer {
        id: u32,
        instance: u64,
        name: String,
    },
    Table {
        id: u32,
        instance: u64,
    },
}

/// Resolves the tool form's non-empty layer/table inputs to live identities before a picker opens.
#[cfg(not(target_arch = "wasm32"))]
fn input_bindings(app: &RustGisApp, spec: &'static rustgis_engine::analysis::ToolSpec) -> Vec<(&'static str, GpBinding)> {
    let map = app.session.map();
    spec.params
        .iter()
        .filter_map(|p| {
            let value = app.gp.values.get(p.name).filter(|v| !v.trim().is_empty())?;
            match p.kind {
                ParamKind::Layer => {
                    if let Some(id) = app.gp.tables.get(p.name).copied() {
                        app.session.project.table(id).map(|t| (p.name, GpBinding::Table { id, instance: t.instance_id() }))
                    } else {
                        map.layer_by_name(value)
                            .map(|l| (p.name, GpBinding::Layer { id: l.id, instance: l.instance_id(), name: value.clone() }))
                    }
                }
                ParamKind::PolygonLayer
                | ParamKind::PointLayer
                | ParamKind::LineLayer
                | ParamKind::RasterLayer
                | ParamKind::VectorLayer => map
                    .layer_by_name(value)
                    .map(|l| (p.name, GpBinding::Layer { id: l.id, instance: l.instance_id(), name: value.clone() })),
                _ => None,
            }
        })
        .collect()
}

/// Whether every captured input binding still resolves to the same live layer/table.
#[cfg(not(target_arch = "wasm32"))]
fn bindings_alive(app: &RustGisApp, bindings: &[(&'static str, GpBinding)]) -> bool {
    let map = app.session.map();
    bindings.iter().all(|(_, binding)| match binding {
        GpBinding::Layer { id, instance, name } => {
            map.layer(*id).is_some_and(|l| l.instance_id() == *instance)
                && map.layer_by_name(name).is_some_and(|l| l.id == *id && l.instance_id() == *instance)
        }
        GpBinding::Table { id, instance } => app.session.project.table(*id).is_some_and(|t| t.instance_id() == *instance),
    })
}

/// Fills a blank Save File output through Save As, one after another, then starts the tool run.
/// Cancelling leaves the tool unrun.
#[cfg(not(target_arch = "wasm32"))]
fn finish_tool_run(
    app: &mut RustGisApp,
    spec: &'static rustgis_engine::analysis::ToolSpec,
    ctx: egui::Context,
    opened: u64,
    owner: crate::dialogs::MapOwner,
    bindings: Vec<(&'static str, GpBinding)>,
) -> Result<Value, String> {
    let generation = app.gp.generation;
    if app.session.opened != opened || app.gp.tool != Some(spec.id) || !owner.holds(&app.session) || !bindings_alive(app, &bindings) {
        if app.gp.generation == generation && app.gp.picking_save == Some(spec.id) {
            app.gp.picking_save = None;
        }
        return Ok(Value::Null);
    }
    for p in spec.params {
        if let ParamKind::SaveFile { ext } = p.kind
            && app.gp.values.get(p.name).is_none_or(|v| v.trim().is_empty())
        {
            let input = output_layer(spec).and_then(|p| app.gp.values.get(p.name)).cloned().unwrap_or_else(|| "output".to_string());
            let name = format!("{input}.{ext}");
            let param = p.name;
            let next = ctx.clone();
            app.gp.picking_save = Some(spec.id);
            let result = app.ask_save(&name, &[ext], tl!(p.label), move |app, picked| {
                if app.gp.generation != generation {
                    if picked.is_some() {
                        crate::stale_pick(app, crate::tl!("the tool form"));
                    }
                    return Ok(Value::Null);
                }
                if app.gp.picking_save == Some(spec.id) {
                    app.gp.picking_save = None;
                }
                let Some(path) = picked else { return Ok(Value::Null) };
                if app.session.opened != opened || app.gp.tool != Some(spec.id) || !owner.holds(&app.session) {
                    crate::stale_pick(app, crate::tl!("the project, map or tool"));
                    return Ok(Value::Null);
                }
                if !bindings_alive(app, &bindings) {
                    crate::stale_pick(app, crate::tl!("the input layer or table"));
                    return Ok(Value::Null);
                }
                app.gp.values.insert(param, path);
                finish_tool_run(app, spec, next, opened, owner, bindings)
            });
            if result.is_err() && app.gp.generation == generation && app.gp.picking_save == Some(spec.id) {
                app.gp.picking_save = None;
            }
            return result;
        }
    }
    app.gp.picking_save = None;
    launch_tool_form(app, spec, &ctx);
    Ok(Value::Null)
}

fn geoprocessing(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    let Some(spec) = app.gp.tool.and_then(rustgis_engine::analysis::tool) else {
        // Tool finder, under the tool running, if one is.
        let running = app.gp.web_run.is_some() || app.gp.plugin_run.is_some();
        #[cfg(not(target_arch = "wasm32"))]
        let running = running || app.gp.tool_run.is_some();
        #[cfg(target_arch = "wasm32")]
        let running = running || app.gp.worker.is_some();
        if running {
            run_status(app, ui, t);
            ui.add_space(8.0);
        }
        crate::widgets::search_field(ui, &mut app.gp.search, tl!("Find Tools"));
        ui.separator();
        ui.add_space(4.0);
        let q = rustgis_engine::plugins::TreeNode::fold(&app.gp.search);
        let matches = |x: &rustgis_engine::analysis::ToolSpec| tool_matches(&q, x);
        let row = |app: &mut RustGisApp, ui: &mut Ui, tool: &'static rustgis_engine::analysis::ToolSpec| {
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tl!(tool.name)));
            if resp.hovered() {
                ui.painter().rect_filled(r, CornerRadius::same(6), t.hover);
            }
            icons::paint(
                ui.painter(),
                Rect::from_center_size(pos2(r.min.x + 16.0, r.center().y), vec2(20.0, 20.0)),
                tool_icon(tool.id),
                t.icon,
                t.accent,
            );
            ui.painter().text(pos2(r.min.x + 34.0, r.min.y + 13.0), Align2::LEFT_CENTER, tl!(tool.name), semibold(12.5), t.accent_text);
            let summary: String = tl!(tool.summary).chars().take(52).collect();
            ui.painter().text(pos2(r.min.x + 34.0, r.min.y + 29.0), Align2::LEFT_CENTER, summary, regular(11.0), t.text_dim);
            if resp.on_hover_text(tl!(tool.summary)).clicked() {
                app.gp.open(Some(tool.id), &app.session);
            }
        };
        // The GeoLibre suite: a thousand tools, so its toolboxes stay closed until opened (or,
        // without the runner, a card says where to get it). Above the built-in tools when
        // browsing, so it isn't lost below them; after them when searching.
        let external = geolibre_tools();
        let geolibre_section = |app: &mut RustGisApp, ui: &mut Ui| {
            if external.is_empty() {
                if q.is_empty() {
                    geolibre_card(app, ui, t);
                    ui.add_space(8.0);
                }
                return;
            }
            if q.is_empty() {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(tl!("GeoLibre")).size(11.0).color(t.text_dim));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        geolibre_uninstall(app, ui, t);
                        #[cfg(not(target_arch = "wasm32"))]
                        geolibre_language(app, ui);
                    });
                });
                if let Some(e) = &app.gp.uninstall_error {
                    ui.push_id("uninstall_error", |ui| crate::diagnosticlog::error_line(ui, e, |text| text.size(11.0).color(t.red)));
                }
                #[cfg(not(target_arch = "wasm32"))]
                if let Some(e) = &app.gp.language_error {
                    ui.push_id("language_error", |ui| crate::diagnosticlog::error_line(ui, e, |text| text.size(11.0).color(t.red)));
                } else if let Some(e) =
                    rustgis_engine::cmd::gp::geolibre_language_error(crate::i18n::current().code()).filter(|_| !crate::i18n::pseudo_on())
                {
                    let e = crate::diagnosticlog::lead_code(&e, |e| {
                        crate::i18n::fmt_raw("The kept tool translations can't be read: {error}", &[("error", e)])
                    });
                    ui.push_id("language_error", |ui| crate::diagnosticlog::error_line(ui, &e, |text| text.size(11.0).color(t.red)));
                }
                geolibre_passed_over(app, ui, t, false);
                #[cfg(not(target_arch = "wasm32"))]
                geolibre_outdated(app, ui, t);
                // As in GeoLibre's Processing menu: category › subcategory › tools
                // (`GeoLibre › Terrain › Derivatives`; a tool without a subcategory sits
                // directly in its category).
                let level = |tool: &rustgis_engine::analysis::ToolSpec, i: usize| tool.toolbox.split(" › ").nth(i);
                let mut tops: Vec<&str> = external.iter().filter_map(|x| level(x, 1)).collect();
                tops.sort();
                tops.dedup();
                for top in tops {
                    let in_top: Vec<_> = external.iter().filter(|x| level(x, 1) == Some(top)).collect();
                    egui::CollapsingHeader::new(format!("{} ({})", crate::i18n::location(top), in_top.len()))
                        .id_salt(("gp-box", top))
                        .default_open(false)
                        .show(ui, |ui| {
                            let mut subs: Vec<&str> = in_top.iter().filter_map(|x| level(x, 2)).collect();
                            subs.sort();
                            subs.dedup();
                            for sub in subs {
                                let in_sub: Vec<_> = in_top.iter().copied().filter(|x| level(x, 2) == Some(sub)).collect();
                                egui::CollapsingHeader::new(format!("{} ({})", crate::i18n::location(sub), in_sub.len()))
                                    .id_salt(("gp-box", top, sub))
                                    .default_open(false)
                                    .show(ui, |ui| {
                                        for tool in in_sub {
                                            row(app, ui, tool);
                                        }
                                    });
                            }
                            for tool in in_top.iter().copied().filter(|x| level(x, 2).is_none()) {
                                row(app, ui, tool);
                            }
                        });
                }
                ui.add_space(8.0);
            } else {
                const MAX: usize = 60;
                let found: Vec<_> = external.iter().filter(|x| matches(x)).collect();
                if !found.is_empty() {
                    ui.label(egui::RichText::new(tl!("GeoLibre")).size(11.0).color(t.text_dim));
                }
                for tool in found.iter().take(MAX) {
                    row(app, ui, tool);
                }
                if found.len() > MAX {
                    let more = crate::i18n::fmt("Refine the search to see {n} more", &[("n", &(found.len() - MAX).to_string())]);
                    ui.label(egui::RichText::new(more).size(11.0).color(t.text_dim));
                }
            }
        };
        // Plugin tools, by toolbox ("Plugins › 1. Grid › Variograms"): first when browsing (a user
        // who just installed a plugin looks for it), with the matches when searching. One group
        // per toolbox name below "Plugins", nested by the ` › ` in it; the groups below the first
        // open when searching, so the matches show.
        let plugin_tools: Vec<&'static rustgis_engine::analysis::ToolSpec> =
            rustgis_engine::analysis::external_tools_of(rustgis_engine::plugins::tools::SOURCE).iter().filter(|x| matches(x)).collect();
        if !plugin_tools.is_empty() {
            ui.label(egui::RichText::new(tl!("Plugins")).size(11.0).color(t.text_dim));
            let top = |x: &rustgis_engine::analysis::ToolSpec| toolbox_parts(x.toolbox).nth(1);
            let mut tops: Vec<&str> = plugin_tools.iter().filter_map(|x| top(x)).collect();
            tops.sort();
            tops.dedup();
            for b in tops {
                let in_box: Vec<_> = plugin_tools.iter().copied().filter(|x| top(x) == Some(b)).collect();
                egui::CollapsingHeader::new(format!("{} ({})", crate::i18n::location(b), in_box.len()))
                    .id_salt(("gp-plugin", b))
                    .default_open(true)
                    .show(ui, |ui| toolbox_levels(app, ui, &in_box, 2, !q.is_empty(), &row));
            }
            // A toolbox of only separators names no group: its tools sit under "Plugins".
            for tool in plugin_tools.iter().copied().filter(|x| top(x).is_none()) {
                row(app, ui, tool);
            }
            ui.add_space(6.0);
        }
        if q.is_empty() {
            geolibre_section(app, ui);
        }
        let builtin = rustgis_engine::analysis::TOOLS;
        if q.is_empty() {
            // Browsing: one collapsible toolbox per top-level group, like the GeoLibre ones
            // (open: there are only a few built-in tools).
            ui.label(egui::RichText::new(tl!("RustGIS")).size(11.0).color(t.text_dim));
            let mut tops: Vec<&str> = builtin.iter().map(|t| t.toolbox.split(" › ").next().unwrap_or(t.toolbox)).collect();
            tops.sort();
            tops.dedup();
            for top in tops {
                let in_top: Vec<_> = builtin.iter().filter(|x| x.toolbox.split(" › ").next() == Some(top)).collect();
                egui::CollapsingHeader::new(format!("{} ({})", crate::i18n::location(top), in_top.len()))
                    .id_salt(("gp-builtin", top))
                    .default_open(true)
                    .show(ui, |ui| {
                        for tool in in_top {
                            row(app, ui, tool);
                        }
                    });
            }
            ui.add_space(6.0);
        } else {
            // Searching: the matches under their toolbox.
            let mut boxes: Vec<&str> = builtin.iter().map(|t| t.toolbox).collect();
            boxes.sort();
            boxes.dedup();
            for b in boxes {
                let found: Vec<_> = builtin.iter().filter(|x| x.toolbox == b && matches(x)).collect();
                if found.is_empty() {
                    continue;
                }
                ui.label(egui::RichText::new(crate::i18n::location(b)).size(11.0).color(t.text_dim));
                for tool in found {
                    row(app, ui, tool);
                }
                ui.add_space(6.0);
            }
        }
        if !q.is_empty() {
            geolibre_section(app, ui);
        }
        return;
    };
    // Tool form.
    ui.horizontal(|ui| {
        if crate::widgets::icon_button(ui, "back", tl!("Back to tools")).clicked() {
            app.gp.tool = None;
        }
        let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
        icons::paint(ui.painter(), r, tool_icon(spec.id), t.icon, t.accent);
        ui.label(egui::RichText::new(tl!(spec.name)).font(semibold(15.0)));
    });
    ui.label(egui::RichText::new(tl!(spec.summary)).size(11.5).color(t.text_dim));
    ui.add_space(4.0);
    ui.separator();
    ui.add_space(4.0);
    // A standalone table is picked by its id, since names can repeat, and shown by its name.
    let tables: Vec<(u32, String)> = app.session.project.tables.iter().map(|t| (t.id, t.name.clone())).collect();
    let layer_names = |kind: ParamKind| -> Vec<String> {
        app.session.map().layers.iter().filter(|l| takes_layer(kind, l)).map(|l| l.name.clone()).collect()
    };
    let plugin_tool = spec.id.starts_with(rustgis_engine::plugins::PREFIX);
    #[cfg(not(target_arch = "wasm32"))]
    let named_after = output_layer(spec).map(|p| p.name);
    // The file parameter whose Browse was pressed: picked once the form is drawn.
    let mut browse_for = None;
    // A parameter that doesn't apply to the options picked (Spatial Join's search distance with
    // Intersects) is hidden, and left out of the run.
    for p in spec.params {
        if !param_applies(app, spec, p.name) {
            continue;
        }
        let label = ui.label(egui::RichText::new(format!("{}{}", tl!(p.label), if p.required { " *" } else { "" })).size(12.0));
        if !p.help.is_empty() {
            label.on_hover_text(tl!(p.help));
        }
        let mut cur = app.gp.values.get(p.name).cloned().unwrap_or_default();
        if let Some(input) = crate::fieldlists::input(p.kind) {
            let name = app.gp.values.get(input).map(String::as_str).unwrap_or_default();
            let dataset = match app.gp.tables.get(input) {
                Some(id) => app.session.project.table(*id).map(|t| &t.dataset),
                None => input_dataset(&app.session, name),
            };
            let value = crate::fieldlists::form_value(&cur);
            if let Some(value) = ui
                .push_id(("gp_list", p.name), |ui| crate::fieldlists::show(ui, p.kind, &value, dataset.map(|d| d.fields.as_slice())))
                .inner
                .value
            {
                app.gp.values.insert(p.name, value.to_string());
            }
            ui.add_space(4.0);
            continue;
        }
        let options: Option<Vec<String>> = match p.kind {
            // Layers by their names, then tables: the value is the name shown, and a table
            // picked is kept by its id beside it.
            ParamKind::Layer => {
                let picked = app.gp.tables.get(p.name).copied();
                let shown = if cur.is_empty() { "—" } else { cur.as_str() };
                egui::ComboBox::from_id_salt(("gp", p.name))
                    .selected_text(crate::i18n::shaped(shown))
                    .width(ui.available_width() - 4.0)
                    .show_ui(ui, |ui| {
                        // An external tool's optional layer, once picked, can be left out again.
                        if (rustgis_engine::analysis::is_external(spec) || matches!(spec.id, "streetsFromOsm" | "transitAccess"))
                            && no_layer_offered(p)
                            && ui.selectable_label(cur.is_empty(), "—").clicked()
                        {
                            app.gp.values.remove(p.name);
                            app.gp.tables.remove(p.name);
                        }
                        for name in layer_names(ParamKind::Layer) {
                            if ui.selectable_label(picked.is_none() && name == cur, crate::i18n::shaped(&name)).clicked() {
                                app.gp.values.insert(p.name, name);
                                app.gp.tables.remove(p.name);
                            }
                        }
                        for (id, name) in &tables {
                            if ui.selectable_label(picked == Some(*id), crate::i18n::shaped(name)).clicked() {
                                app.gp.values.insert(p.name, name.clone());
                                app.gp.tables.insert(p.name, *id);
                            }
                        }
                    })
                    .response
                    .on_hover_text(tl!(p.label));
                ui.add_space(4.0);
                continue;
            }
            ParamKind::PolygonLayer | ParamKind::PointLayer | ParamKind::LineLayer => {
                let mut v = layer_names(p.kind);
                if no_layer_offered(p) {
                    v.insert(0, String::new());
                }
                Some(v)
            }
            ParamKind::Field | ParamKind::FieldNames | ParamKind::NumericField | ParamKind::CoordinateField => {
                let target_param = layer_for_param(spec, p.name).map(|p| p.name);
                let lname = target_param.and_then(|n| app.gp.values.get(n)).cloned().unwrap_or_default();
                let table = target_param.and_then(|n| app.gp.tables.get(n)).copied();
                // The table picked; else the layer or table of that name, as the tool finds it.
                let ds = match table {
                    Some(id) => app.session.project.table(id).map(|t| &t.dataset),
                    None => input_dataset(&app.session, &lname),
                };
                let fields = |d: &rustgis_engine::data::Dataset| -> Vec<String> {
                    d.fields.iter().enumerate().filter(|(i, _)| takes_field(p.kind, d, *i)).map(|(_, f)| f.name.clone()).collect()
                };
                // Telling which fields hold coordinates reads their rows, too much for every frame:
                // the list is kept until the project or the input changes.
                let coordinates = p.kind == ParamKind::CoordinateField;
                let key = (app.session.revision, lname, table);
                let kept = match &app.gp.coordinate_fields {
                    Some((of, kept)) if coordinates && *of == key => Some(kept.clone()),
                    _ => None,
                };
                let mut v: Vec<String> = match (ds, kept) {
                    (None, _) => Vec::new(),
                    (Some(_), Some(kept)) => kept,
                    (Some(d), None) => {
                        let v = fields(d);
                        if coordinates {
                            app.gp.coordinate_fields = Some((key, v.clone()));
                        }
                        v
                    }
                };
                if spec.id.starts_with("geolibre:") || p.kind == ParamKind::FieldNames {
                    if field_suggestions(
                        ui,
                        egui::Id::unique(("gp", p.name)),
                        &mut cur,
                        tl!(p.label),
                        "",
                        v.iter().map(String::as_str),
                        p.kind == ParamKind::FieldNames,
                    )
                    .changed()
                    {
                        app.gp.values.insert(p.name, cur);
                    }
                    ui.add_space(4.0);
                    continue;
                }
                // A field picked for another layer, which this one doesn't have: unset.
                if ds.is_some() && !cur.is_empty() && !v.iter().any(|f| f.eq_ignore_ascii_case(&cur)) {
                    app.gp.values.remove(p.name);
                    cur.clear();
                }
                if !p.required {
                    v.insert(0, String::new());
                }
                Some(v)
            }
            ParamKind::Choice(c) => Some(c.iter().map(|s| s.to_string()).collect()),
            ParamKind::RasterLayer | ParamKind::VectorLayer => {
                let mut v = layer_names(p.kind);
                if no_layer_offered(p) {
                    v.insert(0, String::new());
                }
                Some(v)
            }
            ParamKind::RasterLayers | ParamKind::VectorLayers => {
                let offered = layer_names(p.kind);
                layer_list(&mut app.gp, ui, p.name, &cur, offered);
                ui.add_space(4.0);
                continue;
            }
            ParamKind::Bool => {
                let mut on = cur == "true";
                if ui.checkbox(&mut on, "").on_hover_text(tl!(p.label)).changed() {
                    app.gp.values.insert(p.name, on.to_string());
                }
                ui.add_space(4.0);
                continue;
            }
            _ => None,
        };
        match options {
            Some(opts) => {
                let choice = matches!(p.kind, ParamKind::Choice(_));
                let shown = |v: &str| {
                    if v.is_empty() && spec.id == "clip" && p.name == "clip" {
                        tl!("Choose a polygon layer").to_string()
                    } else if v.is_empty() {
                        "—".to_string()
                    } else if choice {
                        tl!(v).to_string()
                    } else {
                        crate::i18n::shaped(v)
                    }
                };
                egui::ComboBox::from_id_salt(("gp", p.name))
                    .selected_text(shown(&cur))
                    .width(ui.available_width() - 4.0)
                    .show_ui(ui, |ui| {
                        for o in opts {
                            if ui.selectable_label(o == cur, shown(&o)).clicked() {
                                app.gp.values.insert(p.name, o);
                            }
                        }
                    })
                    .response
                    .on_hover_text(tl!(p.label));
            }
            None => {
                let mut v = cur;
                let plugin_param = plugin_tool.then(|| rustgis_engine::plugins::tools::path_param(spec.id, p.name)).flatten();
                let saves = matches!(p.kind, ParamKind::SaveFile { .. })
                    || plugin_param.as_ref().is_some_and(|d| d.mode == rustgis_engine::plugins::manifest::FileMode::Save);
                let hint = match p.kind {
                    _ if plugin_param.as_ref().is_some_and(|d| d.kind == "folder") => tl!("folder path"),
                    ParamKind::Number => tl!("number"),
                    ParamKind::Path if cfg!(target_arch = "wasm32") => tl!("Browse"),
                    ParamKind::Path => tl!("file path"),
                    ParamKind::SaveFile { .. } if cfg!(target_arch = "wasm32") => tl!("File name"),
                    ParamKind::SaveFile { .. } => tl!("file path"),
                    _ => "",
                };
                let mut browse = false;
                // Browse picks a file to read: on the desktop for any file input (GeoLibre's too);
                // in the browser for built-ins and plugins that accept the picked contents.
                let browsable = (p.kind == ParamKind::Path
                    && (app.opens_files() || plugin_tool || rustgis_engine::analysis::external_source(spec).is_none()))
                    || (matches!(p.kind, ParamKind::SaveFile { .. }) && !cfg!(target_arch = "wasm32"));
                let changed = if browsable {
                    // One row: the path box takes what the button leaves.
                    let row = vec2(ui.available_width(), ui.spacing().interact_size.y);
                    ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        browse = ui.button(if saves { tl!("Save As") } else { tl!("Browse") }).clicked();
                        ui.add(egui::TextEdit::singleline(&mut v).hint_text(hint).desired_width(f32::INFINITY))
                            .on_hover_text(tl!(p.label))
                            .changed()
                    })
                    .inner
                } else {
                    ui.add(egui::TextEdit::singleline(&mut v).hint_text(hint).desired_width(f32::INFINITY))
                        .on_hover_text(tl!(p.label))
                        .changed()
                };
                if changed {
                    // A path typed in replaces a file picked in the browser.
                    app.gp.files.remove(p.name);
                    #[cfg(target_arch = "wasm32")]
                    {
                        app.gp.handles.remove(p.name);
                        app.gp.requests.remove(p.name);
                    }
                    app.gp.values.insert(p.name, v);
                }
                if browse {
                    browse_for = Some(p.name);
                }
            }
        }
        ui.add_space(4.0);
    }
    if let Some(param) = browse_for
        && let Some(p) = spec.params.iter().find(|p| p.name == param)
    {
        if let ParamKind::SaveFile { ext } = p.kind {
            #[cfg(not(target_arch = "wasm32"))]
            {
                let name = app.gp.values.get(param).filter(|v| !v.trim().is_empty()).cloned().unwrap_or_else(|| {
                    format!("{}.{}", named_after.and_then(|n| app.gp.values.get(n)).map(String::as_str).unwrap_or("output"), ext)
                });
                let tool = spec.id;
                let generation = app.gp.generation;
                let owner = crate::dialogs::MapOwner::of(&app.session);
                let _ = app.ask_save(&name, &[ext], tl!(p.label), move |app, picked| {
                    if let Some(path) = picked {
                        if app.gp.tool != Some(tool) || app.gp.generation != generation || !owner.holds(&app.session) {
                            crate::stale_pick(app, crate::tl!("the project, map or tool form"));
                            return Ok(Value::Null);
                        }
                        app.gp.values.insert(param, path);
                    }
                    Ok(Value::Null)
                });
            }
            #[cfg(target_arch = "wasm32")]
            let _ = ext;
        } else {
            browse_file(app, spec.id, param, tl!(p.label));
        }
    }
    ui.add_space(8.0);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
        // One browser run at a time, and one background run.
        let idle = app.gp.web_run.is_none() && app.gp.plugin_run.is_none() && app.gp.left_run.is_none() && app.gp.assistant_run.is_none();
        #[cfg(not(target_arch = "wasm32"))]
        let idle = idle && app.gp.tool_run.is_none() && app.gp.picking_save != Some(spec.id) && !waits_for_geolibre_install(app, spec);
        #[cfg(target_arch = "wasm32")]
        let idle = idle && app.gp.worker.is_none();
        let needs_clip_mask = spec.id == "clip" && app.gp.values.get("clip").is_none_or(|name| name.trim().is_empty());
        if crate::widgets::primary_button(ui, tl!("Run"), idle && !needs_clip_mask, vec2(96.0, 30.0)).clicked() {
            // A blank output opens Save As before any work starts. Cancelling writes nothing.
            #[cfg(not(target_arch = "wasm32"))]
            {
                let owner = crate::dialogs::MapOwner::of(&app.session);
                let bindings = input_bindings(app, spec);
                let _ = finish_tool_run(app, spec, ui.ctx().clone(), app.session.opened, owner, bindings);
            }
            #[cfg(target_arch = "wasm32")]
            launch_tool_form(app, spec, ui.ctx());
        }
    });
    run_status(app, ui, t);
    if let Some((ok, msgs)) = &app.gp.last {
        ui.add_space(8.0);
        let (fill, stroke, head) =
            if *ok { (t.green.gamma_multiply(0.12), t.green, "Completed") } else { (t.red.gamma_multiply(0.12), t.red, "Failed") };
        egui::Frame::NONE
            .fill(fill)
            .stroke(Stroke::new(1.0, stroke))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(egui::RichText::new(tl!(head)).font(semibold(12.5)).color(stroke));
                for (i, m) in msgs.iter().enumerate() {
                    if *ok {
                        ui.label(egui::RichText::new(m).size(11.5));
                    } else {
                        ui.push_id(i, |ui| crate::diagnosticlog::error_line(ui, m, |text| text.size(11.5)));
                    }
                }
            });
    }
}

/// The tool running, if one is: in the tool's form and in the finder, so that it can be cancelled
/// from either.
fn run_status(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    #[cfg(target_arch = "wasm32")]
    if let Some(job) = &app.gp.worker {
        let cancel = ui
            .horizontal(|ui| {
                ui.spinner();
                let progress = job.progress.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default();
                ui.label(tl!("Running…"));
                ui.label(progress);
                ui.button(tl!("Cancel")).clicked()
            })
            .inner;
        if cancel {
            cancel_worker(app);
        }
    }
    if app.gp.web_run.is_some() {
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(egui::RichText::new(tl!("Running…")).size(12.0));
        });
    }
    if let Some(job) = &app.gp.plugin_run {
        ui.add_space(8.0);
        let mut cancel = false;
        ui.horizontal(|ui| {
            ui.spinner();
            let name = rustgis_engine::analysis::tool(job.tool).map(|t| t.name).unwrap_or(job.tool);
            // Two labels, not one sentence put together from translated pieces.
            ui.label(egui::RichText::new(tl!("Running…")).size(12.0));
            ui.label(egui::RichText::new(tl!(name)).size(12.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                cancel = ui.add_enabled(!job.control.is_cancelled(), egui::Button::new(tl!("Cancel"))).clicked();
            });
        });
        // What the tool last logged, as its progress.
        if let Some(line) = job.control.last_log() {
            ui.label(egui::RichText::new(line).size(11.0).color(t.text_dim));
        }
        if cancel {
            job.control.cancel();
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(job) = &app.gp.tool_run {
        ui.add_space(8.0);
        let mut cancel = false;
        ui.horizontal(|ui| {
            ui.spinner();
            let name = rustgis_engine::analysis::tool(job.tool).map(|t| t.name).unwrap_or(job.tool);
            // Two labels, not one sentence put together from translated pieces.
            ui.label(egui::RichText::new(tl!("Running…")).size(12.0));
            ui.label(egui::RichText::new(tl!(name)).size(12.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                cancel = ui.add_enabled(!job.control.is_cancelled(), egui::Button::new(tl!("Cancel"))).clicked();
            });
        });
        // How far its current step has come, when it counts its work.
        if let Some((done, total)) = job.control.progress() {
            ui.add(egui::ProgressBar::new(done as f32 / total.max(1) as f32).show_percentage().desired_height(14.0));
        }
        if cancel {
            job.control.cancel();
        }
    }
}

/// The name Save As starts with: what's typed, else the plugin's suggestion.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn save_name(typed: Option<&String>, default: Option<&str>, exts: &[&str]) -> String {
    // A pick leaves the whole path in the box; the dialog takes only a name.
    let typed = typed.and_then(|v| std::path::Path::new(v.trim()).file_name()).and_then(|n| n.to_str());
    typed.map(str::to_string).unwrap_or_else(|| match default {
        Some(name) => name.to_string(),
        None => exts.first().map_or_else(|| "output".to_string(), |e| format!("output.{e}")),
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn save_as_starts_with_a_file_name() {
    let typed = |t: &str| save_name(Some(&t.to_string()), Some("result.gpkg"), &["gpkg"]);
    // A box a pick filled holds the whole path; the dialog takes a name.
    let picked = std::env::temp_dir().join("out.gpkg").display().to_string();
    assert_eq!(typed(&picked), "out.gpkg");
    assert_eq!(typed("mine.gpkg"), "mine.gpkg");
    assert_eq!(typed("  "), "result.gpkg");
    assert_eq!(save_name(None, None, &["gpkg"]), "output.gpkg");
    assert_eq!(save_name(None, None, &[]), "output");
}

/// Opens the folder or Save As picker for a plugin tool's folder or file-to-write parameter.
#[cfg(not(target_arch = "wasm32"))]
fn pick_tool_folder_or_save(
    app: &mut RustGisApp,
    tool: &'static str,
    d: &rustgis_engine::plugins::ParamDecl,
    param: &'static str,
    label: &str,
) {
    let generation = app.gp.generation;
    let owner = crate::dialogs::MapOwner::of(&app.session);
    if d.kind == "folder" {
        let _ = app.ask_folder(None, move |app, picked| {
            if let Some(path) = picked {
                if app.gp.tool != Some(tool) || app.gp.generation != generation || !owner.holds(&app.session) {
                    crate::stale_pick(app, crate::tl!("the project, map or tool form"));
                    return Ok(Value::Null);
                }
                app.gp.values.insert(param, path);
            }
            Ok(Value::Null)
        });
    } else {
        let exts: Vec<&str> = d.extensions.iter().map(String::as_str).collect();
        let name = save_name(app.gp.values.get(param), d.default.as_ref().and_then(Value::as_str), &exts);
        let _ = app.ask_save(&name, &exts, label, move |app, picked| {
            if let Some(path) = picked {
                if app.gp.tool != Some(tool) || app.gp.generation != generation || !owner.holds(&app.session) {
                    crate::stale_pick(app, crate::tl!("the project, map or tool form"));
                    return Ok(Value::Null);
                }
                app.gp.values.insert(param, path);
            }
            Ok(Value::Null)
        });
    }
}

/// Picks what a tool's path parameter names: its path on the desktop, and in the browser, which
/// has no paths, the file itself (it arrives in [`received_file`]). A plugin's folder or file to
/// write opens the folder or Save As picker; only process plugins have those, so desktop only.
fn browse_file(app: &mut RustGisApp, tool: &'static str, param: &'static str, label: &str) {
    let decl = rustgis_engine::plugins::tools::path_param(tool, param);
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(d) = decl.as_ref().filter(|d| d.kind == "folder" || d.mode == rustgis_engine::plugins::manifest::FileMode::Save) {
        pick_tool_folder_or_save(app, tool, d, param, label);
        return;
    }
    #[cfg(target_arch = "wasm32")]
    let _ = label;
    let exts = decl.map(|d| d.extensions).unwrap_or_else(|| match (tool, param) {
        ("streetsFromOsm" | "transitTravelTimes" | "transitIsochrone" | "transitAccess", "streets") => vec!["pbf".to_owned()],
        ("transitTravelTimes" | "transitIsochrone" | "transitAccess", "timetable") => vec!["zip".to_owned()],
        ("transitAccess", "workplaces" | "crosswalk") => vec!["csv".to_owned()],
        _ => Vec::new(),
    });
    if let Some(open) = &app.services.open_async {
        #[cfg(target_arch = "wasm32")]
        if app.services.analysis_run.is_some() && rustgis_engine::cmd::gp::worker::supports(tool) {
            app.gp.serial = app.gp.serial.wrapping_add(1);
            app.gp.requests.insert(param, app.gp.serial);
            open(&format!("{}@{}:{param}|{}", crate::TOOL_FILE_PURPOSE, app.gp.serial, exts.join(",")));
            return;
        }
        app.ui.pending_tool_file = Some((tool, param));
        if let Some(snapshot) = &app.services.open_options {
            snapshot(&app.ui);
        }
        open(&format!("{}{}", crate::TOOL_FILE_PURPOSE, exts.join(",")));
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let exts: Vec<&str> = exts.iter().map(String::as_str).collect();
        let dialog = crate::filedialog::FileDialog::new();
        let dialog = if exts.is_empty() { dialog } else { dialog.add_filter(exts.join(", "), &exts).add_filter(tl!("All files"), &["*"]) };
        if let Some(path) = dialog.pick_file() {
            app.gp.files.remove(param);
            app.gp.values.insert(param, path.display().to_string());
        }
    }
}

/// A file the desktop's asynchronous picker chose for a tool's file parameter: kept for the run,
/// if that tool is still open.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn picked_path(app: &mut RustGisApp, path: &str) {
    let Some((_, param)) = app.ui.pending_tool_file.take().filter(|(t, _)| app.gp.tool == Some(*t)) else { return };
    app.gp.files.remove(param);
    app.gp.values.insert(param, path.to_string());
}

/// A file the browser's picker chose for a tool's file parameter: kept for the run, if that
/// tool is still open.
pub fn received_file(app: &mut RustGisApp, name: &str, bytes: &[u8]) {
    let Some((_, param)) = app.ui.pending_tool_file.take().filter(|(t, _)| app.gp.tool == Some(*t)) else { return };
    if bytes.len() > rustgis_engine::plugins::tools::MAX_FILE {
        let mb = rustgis_engine::plugins::tools::MAX_FILE / (1024 * 1024);
        app.gp.last = Some((false, vec![crate::i18n::fmt("{name} is larger than {mb} MB", &[("name", name), ("mb", &mb.to_string())])]));
        return;
    }
    app.gp.values.insert(param, name.to_string());
    app.gp.files.insert(param, (name.to_string(), bytes.to_vec()));
}

pub fn tool_icon(id: &str) -> &'static str {
    match id {
        "buffer" => "buffer",
        "clip" => "clip",
        "erase" => "erase",
        "intersect" => "intersect",
        "identity" => "identity",
        "union" => "union",
        "symmetricalDifference" => "symDiff",
        "update" => "updatePolygons",
        "split" => "split",
        "near" => "near",
        "dissolve" => "dissolve",
        "convexHull" => "hull",
        "featureToPoint" => "centroid",
        "simplify" => "simplify",
        "selectByLocation" => "select_loc",
        "selectByAttributes" => "select_attr",
        "countPoints" => "count",
        "calculateGeometry" => "calc_geom",
        "summaryStatistics" => "stats",
        "exportFeatures" => "export_layer",
        "idwInterpolation" => "relief",
        _ => "tools",
    }
}

// ---------------------------------------------------------------------------------------------
// Symbology

fn ramp_swatch(ui: &mut Ui, ramp: &Ramp, w: f32, selected: bool, t: &Tokens) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(w, 18.0), Sense::click());
    paint_ramp(ui.painter(), r, ramp);
    ui.painter().rect_stroke(
        r,
        CornerRadius::same(2),
        Stroke::new(if selected { 2.0 } else { 1.0 }, if selected { t.accent } else { t.border_strong }),
        egui::StrokeKind::Outside,
    );
    resp
}

/// A ramp's colours across `r`, low to high.
fn paint_ramp(painter: &egui::Painter, r: Rect, ramp: &Ramp) {
    let n = 24;
    for i in 0..n {
        // A qualitative ramp's `at` picks the nearest of all its swatches (tab20 shows all 20).
        let c = ramp.at(i as f64 / (n - 1) as f64);
        let x0 = r.min.x + r.width() * i as f32 / n as f32;
        let x1 = r.min.x + r.width() * (i + 1) as f32 / n as f32 + 0.5;
        painter.rect_filled(Rect::from_min_max(pos2(x0, r.min.y), pos2(x1, r.max.y)), 0.0, c32(c));
    }
}

const PENDING_SYMBOLOGY: &str = "symbology_pending_field";

/// A renderer switch that failed, kept so the pane can offer a field to retry with. It belongs to
/// one layer of one map in one project, and to the renderer the layer had when it failed.
#[derive(Clone)]
struct PendingSymbology {
    project: u64,
    map: usize,
    layer: u32,
    kind: &'static str,
    error: std::sync::Arc<str>,
    renderer: std::sync::Arc<Renderer>,
}

fn clear_pending_symbology(ctx: &egui::Context) {
    ctx.data_mut(|data| data.remove::<PendingSymbology>(egui::Id::unique(PENDING_SYMBOLOGY)));
}

/// The pending retry, unless another project, map or layer is in view or the layer's renderer
/// changed since the switch failed (an edit from the pane, the ribbon, an agent or undo
/// supersedes it); a stale one is dropped.
fn pending_symbology(app: &RustGisApp, ctx: &egui::Context) -> Option<PendingSymbology> {
    let pending = ctx.data(|data| data.get_temp::<PendingSymbology>(egui::Id::unique(PENDING_SYMBOLOGY)))?;
    let current = pending.project == app.session.opened
        && pending.map == app.session.project.active_map
        && Some(pending.layer) == app.session.active_layer
        && app.session.map().layer(pending.layer).is_some_and(|l| l.renderer == *pending.renderer);
    if !current {
        clear_pending_symbology(ctx);
    }
    current.then_some(pending)
}

/// The Symbology pane's Merge features box (`layer.mergeFeatures`) for a polygon or line layer `l`.
fn merge_features_box(app: &mut RustGisApp, ui: &mut Ui, l: &rustgis_engine::map::Layer, g: GeometryType) {
    let mut on = l.merged;
    let tip = if g == GeometryType::Polygon {
        tl!(
            "Draw the polygons of each class as one shape, without the outlines between neighbours; selection, labels and editing keep the features"
        )
    } else {
        tl!(
            "Join the lines of each class end to end where two meet, so dashes and markers run on; selection, labels and editing keep the features"
        )
    };
    if ui.checkbox(&mut on, tl!("Merge features")).on_hover_text(tip).changed() {
        let _ = app.run("layer.mergeFeatures", json!({"on": on}));
    }
}

/// The Symbology pane's Fill outside box (`layer.invertPolygons`) for a polygon layer `l`.
fn fill_outside_box(app: &mut RustGisApp, ui: &mut Ui, l: &rustgis_engine::map::Layer) {
    let mut on = l.inverted;
    let tip = tl!(
        "Fill the map outside the polygons with each class's symbol, for a mask around a study area; with Merge features, outlined along the merged edges only"
    );
    if ui.checkbox(&mut on, tl!("Fill outside")).on_hover_text(tip).changed() {
        let _ = app.run("layer.invertPolygons", json!({"on": on}));
    }
}

/// Under the Fill outside box: a layer set to be filled outside its polygons that draws them as
/// they are ([`rustgis_engine::map::Layer::inverted_apart_on`]).
fn inverted_but_drawn(ui: &mut Ui, l: &rustgis_engine::map::Layer, globe: bool, t: &Tokens) {
    let Some(_) = l.inverted_apart_on(globe, l.source.is_some()) else { return };
    let text = if !l.inverts() {
        tl!("Not filled outside while features are styled one by one (by expression, by field or proportional) or extruded")
    } else if l.source.is_some() {
        tl!("Not filled outside while read in place from its file: Load All Features fills outside them")
    } else {
        tl!("Not filled outside on the globe: the flat map fills outside them")
    };
    ui.label(egui::RichText::new(text).size(11.0).color(t.text_dim));
}

/// Under the Merge features box: a layer set to merge whose features are styled one by one, so
/// drawn apart.
fn merged_but_apart(ui: &mut Ui, l: &rustgis_engine::map::Layer, globe: bool, t: &Tokens) {
    let text = if l.merged_apart().is_some() {
        tl!("Not merged while features are styled one by one (by expression, by field or proportional) or extruded")
    } else if l.merged_apart_on(globe).is_some() && l.source.is_some() && globe {
        tl!("Not merged while read in place from its file and on the globe: Load All Features and the flat map merge them")
    } else if l.merged_apart_on(globe).is_some() && l.source.is_some() {
        tl!("Not merged while read in place from its file: Load All Features merges them")
    } else if l.merged_apart_on(globe).is_some() {
        tl!("Not merged on the globe: the flat map merges them")
    } else {
        return;
    };
    ui.label(egui::RichText::new(text).size(11.0).color(t.text_dim));
}

/// Roads by Type (`layer.styleRoads`), for a line layer that has road types.
fn roads_by_type(app: &mut RustGisApp, ui: &mut Ui, l: &Layer) {
    if !app.road_types.has(ui.ctx(), l, !cfg!(target_arch = "wasm32")) {
        // It ends by itself when another layer is selected or the pane is closed.
        if app.road_types.looking() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tl!("Looking for road types…"));
            });
        }
        return;
    }
    ui.menu_button(tl!("Roads by Type"), |ui| {
        for (palette, label) in [("classic", tl!("Classic")), ("quiet", tl!("Quiet Greys")), ("night", tl!("Night"))] {
            if ui.button(label).clicked() {
                ui.close();
                match app.run("layer.styleRoads", json!({"layer": l.id, "palette": palette})) {
                    Ok(_) => {
                        clear_pending_symbology(ui.ctx());
                        app.ui.symbology_pending = None;
                    }
                    Err(e) => app.session.notify(e, true),
                }
            }
        }
    })
    .response
    .on_hover_text(tl!("Draw each type of road with its own width, colour and casing, the more important ones on top."));
    ui.add_space(6.0);
}

/// Shows the active layer's renderer controls, including No Fill for polygon layers.
fn symbology(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    if app.ui.symbology_pending.as_ref().is_some_and(|pending| !pending.is_current(&app.session)) {
        app.ui.symbology_pending = None;
    }
    let Some(l) = app.session.active_layer.and_then(|id| app.session.map().layer(id)).cloned() else {
        ui.label(egui::RichText::new(tl!("Select a layer in the Layers pane.")).color(t.text_dim));
        return;
    };
    if l.is_raster() {
        raster_symbology(app, ui, &l, t);
        return;
    }
    let g = l.geometry_type();
    let numeric: Vec<String> = l.dataset.fields.iter().filter(|f| f.ty.is_numeric()).map(|f| f.name.clone()).collect();
    let all: Vec<String> = l.dataset.fields.iter().map(|f| f.name.clone()).collect();
    ui.label(egui::RichText::new(crate::i18n::shaped(&l.name)).font(semibold(14.0)));
    ui.add_space(6.0);
    ui.label(egui::RichText::new(tl!("Primary symbology")).size(11.5).color(t.text_dim));
    let kinds: Vec<(&str, &str)> = if g == GeometryType::Point {
        vec![
            ("single", "Single Symbol"),
            ("unique", "Unique Values"),
            ("graduated", "Graduated Colors"),
            ("proportional", "Proportional Symbols"),
        ]
    } else {
        vec![("single", "Single Symbol"), ("unique", "Unique Values"), ("graduated", "Graduated Colors")]
    };
    let cur_kind = l.renderer.kind_label();
    ui.horizontal_wrapped(|ui| {
        for (code, label) in &kinds {
            let icon = match *code {
                "single" => "single",
                "unique" => "unique",
                "graduated" => "graduated",
                _ => "proportional",
            };
            let sel = if app.ui.symbology_pending.is_some() { *code == "unique" } else { cur_kind == *label };
            // The caption is the label's first word; the button grows to it where a language's
            // first word runs long, and the row wraps.
            let short = tl!(label).split(' ').next().unwrap_or(label);
            let width = (crate::widgets::text_w(ui, short, regular(11.0)) + 12.0).max(68.0);
            let (r, resp) = ui.allocate_exact_size(vec2(width, 56.0), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, sel, tl!(*label)));
            ui.painter().rect_filled(
                r,
                CornerRadius::same(6),
                if sel {
                    t.checked
                } else if resp.hovered() {
                    t.hover
                } else {
                    t.pane
                },
            );
            ui.painter().rect_stroke(
                r,
                CornerRadius::same(6),
                Stroke::new(1.0, if sel { t.accent } else { t.border }),
                egui::StrokeKind::Inside,
            );
            icons::paint(
                ui.painter(),
                Rect::from_center_size(pos2(r.center().x, r.min.y + 19.0), vec2(24.0, 24.0)),
                icon,
                t.icon,
                t.accent,
            );
            ui.painter().text(pos2(r.center().x, r.max.y - 11.0), Align2::CENTER_CENTER, short, regular(11.0), t.text);
            if resp.on_hover_text(tl!(*label)).clicked() && !sel {
                if *code == "unique" && !all.is_empty() {
                    let field = l.dataset.fields.iter().find(|f| !f.ty.is_numeric()).or_else(|| l.dataset.fields.first());
                    if let Some(field) = field {
                        app.ui.symbology_pending = Some(crate::PendingUniqueSymbology::new(&app.session, &l, field.name.clone()));
                        clear_pending_symbology(ui.ctx());
                    }
                    continue;
                }
                // Back to the type the layer already has (any kind, not only Graduated): drop the
                // unapplied Unique Values choice and any failed-switch retry without re-running
                // layer.symbology.
                if app.ui.symbology_pending.is_some() && cur_kind == *label {
                    app.ui.symbology_pending = None;
                    clear_pending_symbology(ui.ctx());
                    continue;
                }
                match app.run("layer.symbology", json!({"type": code})) {
                    Err(error) => {
                        let pending = PendingSymbology {
                            project: app.session.opened,
                            map: app.session.project.active_map,
                            layer: l.id,
                            kind: code,
                            error: error.into(),
                            renderer: std::sync::Arc::new(l.renderer.clone()),
                        };
                        ui.data_mut(|data| data.insert_temp(egui::Id::unique(PENDING_SYMBOLOGY), pending));
                    }
                    Ok(_) => {
                        clear_pending_symbology(ui.ctx());
                        app.ui.symbology_pending = None;
                    }
                }
            }
        }
    });
    ui.add_space(8.0);
    if let Some(mut pending) = app.ui.symbology_pending.clone() {
        let pending_field = pending.field.clone();
        let mut selected = if all.contains(&pending_field) { pending_field.clone() } else { all.first().cloned().unwrap_or_default() };
        ui.horizontal(|ui| {
            let input_label = ui.label(tl!("Field"));
            egui::ComboBox::from_id_salt("sym_pending_field")
                .selected_text(&selected)
                .width(200.0)
                .show_ui(ui, |ui| {
                    for field in &all {
                        ui.selectable_value(&mut selected, field.clone(), field);
                    }
                })
                .response
                .labelled_by(input_label.id);
            let applied = ui.button(tl!("Apply")).clicked()
                && match app.run("layer.symbology", json!({"type": "unique", "field": selected.clone()})) {
                    Ok(_) => true,
                    Err(error) => {
                        app.session.notify(error, true);
                        false
                    }
                };
            if applied {
                app.ui.symbology_pending = None;
            } else if selected != pending_field {
                pending.field = selected;
                app.ui.symbology_pending = Some(pending);
            }
        });
        // Or by an expression's values, as under the field once applied (the same box, so what is
        // typed here stays in it): classing by it ends the field choice.
        let id = egui::Id::unique(("unique_expression", crate::labelpane::layer_key(app, &l)));
        if let Some(text) = expression_box(ui, id, tl!("Expression"), None, &l.dataset, t) {
            match app.run("layer.symbology", json!({"type": "unique", "expression": text})) {
                Ok(_) => app.ui.symbology_pending = None,
                Err(error) => app.session.notify(error, true),
            }
        }
        ui.add_space(6.0);
    }
    if l.has_geometry(GeometryType::Polygon) && !l.graphics {
        let hidden = l.no_fill.is_some();
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(tl!(if hidden { "Restore Fill" } else { "No Fill" }))
                .on_hover_text(tl!(if hidden {
                    "Restore polygon fills hidden by No Fill, keeping their colors and outlines."
                } else {
                    "Draw only polygon outlines, keeping their colors and widths."
                }))
                .clicked()
            {
                let _ = app.run(if hidden { "layer.restoreFill" } else { "layer.noFill" }, Value::Null);
            }
            // On No Fill's row: the pane keeps its height.
            if g == GeometryType::Polygon {
                merge_features_box(app, ui, &l, g);
                fill_outside_box(app, ui, &l);
            }
        });
        merged_but_apart(ui, &l, app.session.map().projection.is_globe(), t);
        if g == GeometryType::Polygon {
            inverted_but_drawn(ui, &l, app.session.map().projection.is_globe(), t);
        }
        ui.add_space(6.0);
    }
    if g == GeometryType::Polyline && !l.graphics {
        merge_features_box(app, ui, &l, g);
        merged_but_apart(ui, &l, app.session.map().projection.is_globe(), t);
        ui.add_space(6.0);
    }
    if g == GeometryType::Polyline && !l.graphics {
        roads_by_type(app, ui, &l);
    }
    if let Some(pending) = pending_symbology(app, ui.ctx()) {
        ui.label(egui::RichText::new(pending.error.as_ref()).color(ui.visuals().error_fg_color));
        let fields = if pending.kind == "unique" { &all } else { &numeric };
        if !fields.is_empty() {
            ui.horizontal(|ui| {
                let input_label = ui.label(tl!("Choose a field to apply this renderer:"));
                egui::ComboBox::from_id_salt("symbology_pending_field_choice")
                    .selected_text(tl!("Select a field"))
                    .show_ui(ui, |ui| {
                        for field in fields {
                            if ui.selectable_label(false, field).clicked() {
                                match app.run("layer.symbology", json!({"type": pending.kind, "field": field})) {
                                    Ok(_) => clear_pending_symbology(ui.ctx()),
                                    Err(error) => {
                                        let pending = PendingSymbology { error: error.into(), ..pending.clone() };
                                        ui.data_mut(|data| data.insert_temp(egui::Id::unique(PENDING_SYMBOLOGY), pending));
                                    }
                                }
                            }
                        }
                    })
                    .response
                    .labelled_by(input_label.id);
            });
        }
        ui.add_space(6.0);
    }
    match &l.renderer {
        Renderer::Single(s) => {
            if symbol_editor(app, ui, *s, hidden_fill_opacity(&l, None), Stack::of(&l, &[], &[]), g, t) {
                crate::markerpick::pick(app, crate::MarkerImage::symbol(l.id));
            }
        }
        Renderer::Unique { field, classes, ramp, expression, .. } => {
            // How many values become classes (#3586): the number chosen for this layer, with the
            // classes it made, while the layer still has those same classes (Undo or a command
            // can class it again), else the smallest choice that keeps the classes; a new field or
            // expression keeps it too once past the default.
            let chosen_key = egui::Id::unique(("max_classes", l.instance_id()));
            let chosen: Option<(usize, u64)> = ui.data(|d| d.get_temp(chosen_key));
            let now = classes_fingerprint_cached(ui, app.session.revision, &l);
            let most =
                chosen.filter(|(n, made)| *made == now && *n >= classes.len()).map_or_else(|| max_classes_shown(classes.len()), |(n, _)| n);
            let keep = (most > MAX_UNIQUE).then_some(most);
            let cur = if expression.is_some() { tl!("(expression)") } else { field.as_str() };
            // The number classed with, kept with the classes it made: by the choice itself, or by
            // a new field or expression classed with it.
            let mut classed_with = None;
            // (The default too, so a number chosen before isn't taken for it.)
            let mut kept = serde_json::Map::new();
            if let Some(n) = keep {
                kept.insert("maxClasses".into(), json!(n));
            }
            if field_combo_with(app, ui, "Field", cur, &all, "unique", &kept) {
                classed_with = Some(keep.unwrap_or(MAX_UNIQUE));
            }
            // Or by an expression's values: blank goes back to the field.
            let id = egui::Id::unique(("unique_expression", crate::labelpane::layer_key(app, &l)));
            if let Some(text) = expression_box(ui, id, tl!("Expression"), expression.as_deref(), &l.dataset, t) {
                let e = if text.is_empty() { Value::Null } else { json!(text) };
                let p = json!({"type": "unique", "expression": e, "ramp": ramp.name(), "maxClasses": keep});
                if app.run("layer.symbology", p).is_ok() {
                    classed_with = Some(keep.unwrap_or(MAX_UNIQUE));
                }
            }
            heading_box(app, ui, &l);
            if let Some(n) = max_classes_choice(app, ui, most, field, expression.as_deref(), ramp) {
                classed_with = Some(n);
            }
            if let Some(n) = classed_with {
                let made = app.session.map().layer(l.id).map_or(0, |now| classes_fingerprint(&now.renderer));
                ui.data_mut(|d| d.insert_temp(chosen_key, (n, made)));
            }
            ramp_picker_with(app, ui, ramp, t, !l.graphics);
            ui.add_space(6.0);
            // The count, and on its line the order the list keeps (#3319), so the list starts
            // where it did.
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(crate::i18n::fmt("{n} classes", &[("n", &classes.len().to_string())])).size(11.5).color(t.text_dim),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| class_order_choice(app, ui, &l, t));
            });
            legend_list(app, ui, &l, t);
        }
        Renderer::Graduated { field, normalization, breaks, ramp, method, min, .. } => {
            // Re-classing keeps the classes asked for, not the fewer some methods found. An
            // imported style can remember more than the pane and engine allow it to create.
            let asked = graduated_pane_class_count(&l.renderer);
            let (kept, capped) = graduated_kept(&l.renderer);
            if field_combo_with(app, ui, "Field", field, &numeric, "graduated", &kept)
                && let Some((remembered, asked)) = capped
            {
                notify_graduated_class_count_capped(app, &l.name, remembered, asked);
            }
            ui.horizontal(|ui| {
                let input_label = ui.label(tl!("Normalization"));
                let current = normalization.as_deref();
                egui::ComboBox::from_id_salt("sym_normalization")
                    .selected_text(current.unwrap_or(tl!("None")))
                    .width(200.0)
                    .show_ui(ui, |ui| {
                        for by in std::iter::once(None).chain(numeric.iter().map(|f| Some(f.as_str()))) {
                            if ui.selectable_label(by == current, by.unwrap_or(tl!("None"))).clicked() && by != current {
                                let mut p = kept.clone();
                                p.insert("type".into(), json!("graduated"));
                                p.insert("field".into(), json!(field));
                                p.insert("normalization".into(), json!(by));
                                if app.run("layer.symbology", Value::Object(p)).is_ok()
                                    && let Some((remembered, asked)) = capped
                                {
                                    notify_graduated_class_count_capped(app, &l.name, remembered, asked);
                                }
                            }
                        }
                    })
                    .response
                    .labelled_by(input_label.id);
            });
            ui.horizontal(|ui| {
                let input_label = ui.label(tl!("Method"));
                egui::ComboBox::from_id_salt("sym_method")
                    .selected_text(tl!(method.label()))
                    .width(180.0)
                    .show_ui(ui, |ui| {
                        for m in methods_by_name() {
                            if ui.selectable_label(m == *method, tl!(m.label())).clicked() {
                                let remembered = l.renderer.classes_asked();
                                let mut params =
                                    json!({"type": "graduated", "field": field, "method": format!("{m:?}"), "ramp": ramp.name()});
                                if m != ClassMethod::Manual {
                                    params["classes"] = json!(asked);
                                }
                                if app.run("layer.symbology", params).is_ok() && m != ClassMethod::Manual {
                                    notify_graduated_class_count_capped(app, &l.name, remembered, asked);
                                }
                            }
                        }
                    })
                    .response
                    .labelled_by(input_label.id);
            });
            if *method == ClassMethod::Manual {
                let (by, ramp) = (field.clone(), ramp.name().to_string());
                manual_breaks(app, ui, field, breaks, *min, 12, OPEN_ABOVE, move |app, b| {
                    app.run("layer.symbology", json!({"type": "graduated", "field": by, "method": "manual", "breaks": b, "ramp": ramp}))
                });
            } else {
                ui.horizontal(|ui| {
                    let input_label = ui.label(tl!("Classes"));
                    let mut k = asked;
                    let resp = ui.add(egui::DragValue::new(&mut k).update_while_editing(false).range(1..=12)).labelled_by(input_label.id);
                    if crate::widgets::changed(&resp) {
                        crate::widgets::one_step_per_press(app, &resp);
                        let _ = app.run(
                            "layer.symbology",
                            json!({"type": "graduated", "field": field, "method": format!("{method:?}"), "classes": k, "ramp": ramp.name()}),
                        );
                    }
                });
            }
            ramp_picker_with(app, ui, ramp, t, !l.graphics);
            ui.add_space(6.0);
            legend_list(app, ui, &l, t);
        }
        Renderer::Proportional { field, base, min, max, min_size, max_size, legend_values } => {
            field_combo(app, ui, "Field", field, &numeric, "proportional");
            proportional_size_rows(app, ui, l.id, [*min, *max], [*min_size, *max_size]);
            legend_values_row(app, ui, l.id, field, legend_values, t);
            if symbol_editor(app, ui, *base, hidden_fill_opacity(&l, None), Stack::of(&l, &[], &[]), g, t) {
                crate::markerpick::pick(app, crate::MarkerImage::symbol(l.id));
            }
            legend_list(app, ui, &l, t);
        }
    }
    if g == GeometryType::Point && !l.graphics {
        ui.add_space(8.0);
        marker_rotation_row(app, ui, &l);
        if matches!(l.renderer, Renderer::Unique { .. } | Renderer::Graduated { .. }) {
            size_by_rows(app, ui, &l, t);
        }
    }
    if matches!(g, GeometryType::Polyline | GeometryType::Point) && !l.graphics {
        ui.add_space(8.0);
        line_strokes_editor(app, ui, &l, t);
    }
    // A line layer's widths by a field (#3684), as a stream network by its order: after its
    // strokes, whose widths that follow the symbol follow it.
    if g == GeometryType::Polyline && rustgis_engine::map::symbol_by::SizeBy::applies_to(&l) {
        ui.add_space(8.0);
        size_by_rows(app, ui, &l, t);
        width_samples(ui, &l, t);
    }
    if l.has_geometry(GeometryType::Polygon) && !l.graphics {
        ui.add_space(8.0);
        crate::fill_editor::fills_editor(app, ui, &l, t);
    }
    if !l.graphics {
        ui.add_space(10.0);
        ui.separator();
        diagram_section(app, ui, &l, &numeric, t);
        ui.add_space(8.0);
        symbol_by_editor(app, ui, &l, t);
    }
    ui.add_space(10.0);
    ui.separator();
    ui.label(egui::RichText::new(tl!("Layer")).size(11.5).color(t.text_dim));
    transparency_row(app, ui, &l);
    if !l.graphics {
        reference_scale_row(app, ui, &l);
    }
    ui.add_space(6.0);
    if ui.button(tl!("Import QGIS Style…")).on_hover_text(tl!("Style this layer as a QGIS layer style file (.qml) does")).clicked() {
        let _ = app.run("ui.openItem", json!({"kind": "qgisStyle"}));
    }
    if !l.graphics
        && l.raster.is_none()
        && l.geometry_type() != GeometryType::None
        && ui.button(tl!("Export QGIS Style…")).on_hover_text(tl!("Save this layer's look as a QGIS layer style file (.qml)")).clicked()
    {
        let _ = app.run("ui.saveItem", json!({"kind": "qgisStyle"}));
    }
}

fn graduated_pane_class_count(renderer: &Renderer) -> usize {
    renderer.classes_asked().clamp(1, 12)
}

/// The method and class count a Graduated Colors layer keeps when another field is chosen, as
/// `layer.symbology` parameters, plus `(remembered, asked)` when an imported style's class count
/// exceeds the pane's limit. Manual keeps neither: its bounds are the old field's.
pub(crate) fn graduated_kept(renderer: &Renderer) -> (serde_json::Map<String, Value>, Option<(usize, usize)>) {
    match renderer {
        Renderer::Graduated { method, .. } if *method != ClassMethod::Manual => {
            let remembered = renderer.classes_asked();
            let asked = graduated_pane_class_count(renderer);
            let mut kept = serde_json::Map::new();
            kept.insert("method".into(), json!(format!("{method:?}")));
            kept.insert("classes".into(), json!(asked));
            (kept, (remembered > asked).then_some((remembered, asked)))
        }
        _ => (serde_json::Map::new(), None),
    }
}

/// Reports when a Graduated Colors style remembered more classes than the pane and engine allow,
/// so re-classing asks for the upper bound instead.
pub(crate) fn notify_graduated_class_count_capped(app: &mut RustGisApp, layer_name: &str, remembered: usize, asked: usize) {
    if remembered > asked {
        app.session.notify(
            crate::i18n::fmt(
                "{layer}: its style's {remembered} classes were asked for as {asked}, the most Graduated Colors takes",
                &[("layer", layer_name), ("remembered", &remembered.to_string()), ("asked", &asked.to_string())],
            ),
            false,
        );
    }
}

/// The Symbology pane's Diagram section (#976): a pie or bar chart of several numeric fields
/// drawn on each feature over its symbol, as ArcGIS Pro's Chart symbology and QGIS's Diagrams
/// draw. Every change re-runs `layer.diagram` with the whole setting — one undo step, and the
/// scaled size range is recomputed from the data; `layer.clearDiagram` removes the diagram.
fn diagram_section(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, numeric: &[String], t: &Tokens) {
    use rustgis_engine::map::diagram::{CATEGORY_COLORS, MAX_CATEGORIES};
    use rustgis_engine::map::{DiagramKind, DiagramLabel, DiagramSize};

    // A table has no features to draw a chart on.
    if l.geometry_type() == GeometryType::None {
        return;
    }
    // The layer.diagram call for `cats` with the rest of `d`'s own settings.
    let apply = |app: &mut RustGisApp, d: &rustgis_engine::map::DiagramSettings, cats: Vec<Value>| {
        let fields: Vec<Value> = cats.into_iter().map(|c| json!({"field": c["field"], "color": c["color"]})).collect();
        let params = json!({
            "kind": if d.kind == DiagramKind::Pie { "pie" } else { "bar" },
            "fields": fields,
            "size": match d.size {
                DiagramSize::Fixed(s) => json!(s),
                DiagramSize::Scaled { min_size, max_size, .. } => json!({"from": min_size, "to": max_size}),
            },
            "startAngle": d.start_angle,
            "labels": d.labels.code(),
            "background": d.background.as_ref().map(|c| json!(c.hex())).unwrap_or(Value::Null),
            "outline": {"color": d.stroke.hex(), "width": d.stroke_width},
        });
        if let Err(error) = app.run("layer.diagram", params) {
            app.session.notify(error, true);
        }
    };
    // The held drafts are kept per layer of this map of this project: a layer id repeats across maps.
    let key = crate::labelpane::layer_key(app, l);

    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(tl!("Diagram")).size(11.5).color(t.text_dim))
            .on_hover_text(tl!("A small chart of several numeric fields, drawn on each feature over its symbol"));
        if l.diagram.is_some()
            && ui.small_button(tl!("Remove")).clicked()
            && let Err(error) = app.run("layer.clearDiagram", json!({}))
        {
            app.session.notify(error, true);
        }
    });
    let Some(mut d) = l.diagram.clone() else {
        if numeric.len() < 2 {
            ui.label(egui::RichText::new(tl!("Needs two or more numeric fields.")).color(t.text_dim));
            return;
        }
        ui.horizontal(|ui| {
            // A streamed layer's sums are its view's, so a scaled size is refused: it starts fixed.
            let size = if l.is_streamed() { json!(12.0) } else { Value::Null };
            if ui.button(tl!("Pie Chart")).clicked()
                && let Err(error) = app.run("layer.diagram", json!({"kind": "pie", "fields": [numeric[0], numeric[1]], "size": size}))
            {
                app.session.notify(error, true);
            }
            if ui.button(tl!("Bar Chart")).clicked()
                && let Err(error) = app.run("layer.diagram", json!({"kind": "bar", "fields": [numeric[0], numeric[1]], "size": size}))
            {
                app.session.notify(error, true);
            }
        });
        return;
    };

    // The chart kind.
    ui.horizontal(|ui| {
        ui.label(tl!("Kind"));
        for (kind, label) in [(DiagramKind::Pie, "Pie"), (DiagramKind::Bar, "Bar")] {
            if ui.selectable_label(d.kind == kind, tl!(label)).clicked() && d.kind != kind {
                d.kind = kind;
                apply(app, &d, d.categories.iter().map(|c| json!({"field": c.field, "color": c.colour.hex()})).collect());
            }
        }
    });

    // The categories: a field and its colour each, in draw order.
    ui.add_space(4.0);
    ui.label(egui::RichText::new(tl!("Fields")).size(11.5).color(t.text_dim));
    // The categories as edited, and the colour button's response when a colour picker made the
    // edit (its drag is one undo step).
    let mut edited: Option<(Vec<Value>, Option<egui::Response>)> = None;
    for (i, c) in d.categories.iter().enumerate() {
        ui.horizontal(|ui| {
            let mut field = c.field.clone();
            egui::ComboBox::from_id_salt(("diagram_field", i)).selected_text(&field).width(140.0).show_ui(ui, |ui| {
                for f in numeric {
                    // A field another row draws is not offered twice (the command refuses it).
                    let taken = d.categories.iter().enumerate().any(|(j, o)| j != i && o.field.eq_ignore_ascii_case(f));
                    if ui.add_enabled(!taken, egui::Button::selectable(*f == field, f.as_str())).clicked() {
                        field = f.clone();
                    }
                }
            });
            let mut cats: Vec<Value> = d.categories.iter().map(|c| json!({"field": c.field, "color": c.colour.hex()})).collect();
            let mut changed = false;
            let (resp, picked) = diagram_colour(ui, c.colour);
            let mut press = None;
            if let Some(picked) = picked {
                cats[i]["color"] = json!(picked.hex());
                changed = true;
                press = Some(resp);
            }
            if field != c.field {
                cats[i]["field"] = json!(field);
                changed = true;
            }
            if d.categories.len() > 1 && ui.small_button("✕").on_hover_text(tl!("Drop this field")).clicked() {
                cats.remove(i);
                changed = true;
            }
            if changed {
                edited = Some((cats, press));
            }
        });
    }
    if let Some((cats, press)) = edited {
        if let Some(resp) = press {
            crate::widgets::one_step_per_press(app, &resp);
        }
        apply(app, &d, cats);
    }
    if d.categories.len() < MAX_CATEGORIES.min(numeric.len()) && ui.small_button(tl!("＋ Add field")).clicked() {
        let taken: Vec<&str> = d.categories.iter().map(|c| c.field.as_str()).collect();
        if let Some(next) = numeric.iter().find(|f| !taken.iter().any(|t| t.eq_ignore_ascii_case(f))) {
            let i = d.categories.len();
            let mut cats: Vec<Value> = d.categories.iter().map(|c| json!({"field": c.field, "color": c.colour.hex()})).collect();
            cats.push(json!({"field": next, "color": CATEGORY_COLORS[i % CATEGORY_COLORS.len()].hex()}));
            apply(app, &d, cats);
        }
    }

    // The size: one for every feature, or grown with the categories' sum.
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(tl!("Size"));
        let scaled = !matches!(d.size, DiagramSize::Fixed(_));
        egui::ComboBox::from_id_salt("diagram_size_kind")
            .selected_text(if scaled { tl!("Scaled by sum") } else { tl!("Fixed") })
            .width(120.0)
            .show_ui(ui, |ui| {
                if ui.selectable_label(!scaled, tl!("Fixed")).clicked() && scaled {
                    let mut d2 = d.clone();
                    d2.size = DiagramSize::Fixed(12.0);
                    apply(app, &d2, d2.categories.iter().map(|c| json!({"field": c.field, "color": c.colour.hex()})).collect());
                }
                // A streamed layer holds the view's features only, so its range of sums is unknown.
                let streamed = l.is_streamed();
                let scaled_option = ui
                    .add_enabled(!streamed, egui::Button::selectable(scaled, tl!("Scaled by sum")))
                    .on_disabled_hover_text(tl!("A streamed layer needs Load All Features first"));
                if scaled_option.clicked() && !scaled {
                    let mut d2 = d.clone();
                    d2.size = DiagramSize::Scaled { min_size: 6.0, max_size: 40.0, min: 0.0, max: 0.0 };
                    apply(app, &d2, d2.categories.iter().map(|c| json!({"field": c.field, "color": c.colour.hex()})).collect());
                }
            });
        let mut changed = false;
        match d.size {
            DiagramSize::Fixed(mut s) => {
                if held_drag(ui, ui.make_persistent_id(("diagram-size", key)), &mut s, 1.0..=200.0, Unit::SymbolPt, None) {
                    d.size = DiagramSize::Fixed(s);
                    changed = true;
                }
            }
            DiagramSize::Scaled { ref mut min_size, ref mut max_size, .. } => {
                // Each bound stops at the other, so the pair never crosses (the command refuses that).
                let (from, to) = (*min_size, *max_size);
                let lo = held_drag(ui, ui.make_persistent_id(("diagram-size-min", key)), min_size, 1.0..=to, Unit::SymbolPt, None);
                let hi = held_drag(ui, ui.make_persistent_id(("diagram-size-max", key)), max_size, from..=200.0, Unit::SymbolPt, None);
                changed = lo || hi;
            }
        }
        if changed {
            apply(app, &d, d.categories.iter().map(|c| json!({"field": c.field, "color": c.colour.hex()})).collect());
        }
    });

    // A pie's first slice can start anywhere on the turn.
    if d.kind == DiagramKind::Pie {
        ui.horizontal(|ui| {
            let mut a = d.start_angle;
            let input_label = ui.label(tl!("Start angle"));
            if held_drag(
                ui,
                ui.make_persistent_id(("diagram-start-angle", key)),
                &mut a,
                0.0..=360.0,
                Unit::Other("°"),
                Some(input_label.id),
            ) {
                d.start_angle = a;
                apply(app, &d, d.categories.iter().map(|c| json!({"field": c.field, "color": c.colour.hex()})).collect());
            }
        });
    }

    // What each slice or bar says beside it: nothing, its value, its percent, or both.
    ui.horizontal(|ui| {
        let input_label = ui.label(tl!("Labels"));
        let cur = d.labels;
        egui::ComboBox::from_id_salt("diagram_labels")
            .selected_text(tl!(cur.label()))
            .width(120.0)
            .show_ui(ui, |ui| {
                for mode in DiagramLabel::ALL {
                    if ui.selectable_label(cur == mode, tl!(mode.label())).clicked() && cur != mode {
                        let mut d2 = d.clone();
                        d2.labels = mode;
                        apply(app, &d2, d2.categories.iter().map(|c| json!({"field": c.field, "color": c.colour.hex()})).collect());
                    }
                }
            })
            .response
            .labelled_by(input_label.id)
            .on_hover_text(tl!("What each slice or bar says beside it: its value, its share in percent, or both"));
    });

    // The disc or box behind the chart, and the outline around it all.
    ui.horizontal(|ui| {
        let mut on = d.background.is_some();
        if ui.checkbox(&mut on, tl!("Background")).changed() {
            d.background = on.then(|| rustgis_engine::map::Rgba::new(255, 255, 255, 204));
            apply(app, &d, d.categories.iter().map(|c| json!({"field": c.field, "color": c.colour.hex()})).collect());
        } else if let Some(bg) = d.background {
            let (resp, picked) = diagram_colour(ui, bg);
            if let Some(picked) = picked {
                d.background = Some(picked);
                crate::widgets::one_step_per_press(app, &resp);
                apply(app, &d, d.categories.iter().map(|c| json!({"field": c.field, "color": c.colour.hex()})).collect());
            }
        }
    });
    ui.horizontal(|ui| {
        ui.label(tl!("Outline"));
        let (resp, picked) = diagram_colour(ui, d.stroke);
        let mut changed = false;
        if let Some(picked) = picked {
            d.stroke = picked;
            changed = true;
            crate::widgets::one_step_per_press(app, &resp);
        }
        let mut w = d.stroke_width;
        if held_drag(ui, ui.make_persistent_id(("diagram-outline-width", key)), &mut w, 0.0..=8.0, Unit::SymbolPt, None) {
            d.stroke_width = w;
            changed = true;
        }
        if changed {
            apply(app, &d, d.categories.iter().map(|c| json!({"field": c.field, "color": c.colour.hex()})).collect());
        }
    });
}

/// A colour button in the Diagram section for the stored colour `old`, and the colour picked when
/// it changed. The picker is built from `old`'s own channels, not a premultiplied Color32, so a
/// fully transparent colour keeps its colour through an edit; and an opacity-only edit keeps
/// `old`'s channels, which the picker's rounding would change.
fn diagram_colour(ui: &mut Ui, old: rustgis_engine::map::Rgba) -> (egui::Response, Option<rustgis_engine::map::Rgba>) {
    crate::widgets::rgba_button(ui, old)
}

/// A number dragged or typed in the Diagram section. It is held in the UI's memory while the drag
/// goes on, and `true` once the drag stops or the field is left, when the number is applied: so a
/// drag is one undo step, as [`manual_breaks`] holds its bounds. `v` shows the held number.
fn held_drag(ui: &mut Ui, id: egui::Id, v: &mut f32, range: std::ops::RangeInclusive<f32>, unit: Unit, label: Option<egui::Id>) -> bool {
    if let Some(held) = ui.data(|d| d.get_temp::<f32>(id)) {
        *v = held;
    }
    let mut r = unit.add(ui, egui::DragValue::new(v).range(range));
    if let Some(label) = label {
        r = r.labelled_by(label);
    }
    if r.changed() {
        ui.data_mut(|d| d.insert_temp(id, *v));
    }
    let done = (r.drag_stopped() || r.lost_focus()) && ui.data(|d| d.get_temp::<f32>(id)).is_some();
    // A number held from an edit the widget left mid-way (its layer switched away while typing) is
    // dropped once the widget is drawn again unedited, so the diagram's own number shows.
    if done || (!r.dragged() && !r.has_focus() && !r.changed()) {
        ui.data_mut(|d| d.remove_temp::<f32>(id));
    }
    done
}

/// The scales the Reference scale picker offers, besides none and the map's own.
const REFERENCE_SCALE_CHOICES: [f64; 8] = [5_000.0, 10_000.0, 25_000.0, 50_000.0, 100_000.0, 200_000.0, 500_000.0, 1_000_000.0];

/// The Symbology pane's Reference scale, also on the Layer Properties pane's Display tab (#1803):
/// the scale a layer's symbol and label sizes are set for, so they grow and shrink with the map
/// (`layer.referenceScale`).
pub(crate) fn reference_scale_row(app: &mut RustGisApp, ui: &mut Ui, l: &Layer) {
    let current = app.session.map().scale().round();
    ui.horizontal(|ui| {
        ui.label(tl!("Reference scale")).on_hover_text(tl!(
            "The scale the layer's symbol and label sizes are set for. At other scales they grow and shrink with the map, as on paper."
        ));
        egui::ComboBox::from_id_salt("reference_scale")
            .selected_text(crate::ribbon::scale_label(l.reference_scale))
            .width(130.0)
            .show_ui(ui, |ui| {
                let mut pick = |ui: &mut Ui, label: String, scale: Value, on: bool| {
                    if ui.selectable_label(on, label).clicked() {
                        let _ = app.run("layer.referenceScale", json!({"scale": scale}));
                    }
                };
                pick(ui, crate::ribbon::scale_label(None), Value::Null, l.reference_scale.is_none());
                for c in REFERENCE_SCALE_CHOICES {
                    pick(ui, crate::ribbon::scale_label(Some(c)), json!(c), l.reference_scale == Some(c));
                }
                let label = crate::i18n::fmt("Current scale ({scale})", &[("scale", &crate::ribbon::scale_label(Some(current)))]);
                pick(ui, label, json!("current"), l.reference_scale == Some(current) && !REFERENCE_SCALE_CHOICES.contains(&current));
            })
            .response
            .on_hover_text(tl!("Reference scale"));
    });
}

/// The layer's Transparency row, as the Symbology pane and the Layer Properties pane's Display tab
/// (#1803) show it.
pub(crate) fn transparency_row(app: &mut RustGisApp, ui: &mut Ui, l: &Layer) {
    let mut tr = l.transparency;
    // The slider goes under its label where the pane is too narrow for both.
    ui.horizontal_wrapped(|ui| {
        let input_label = ui.label(tl!("Transparency"));
        // Its value box beside it.
        const VALUE: f32 = 70.0;
        if ui.available_size_before_wrap().x < 100.0 + VALUE {
            ui.end_row();
        }
        ui.spacing_mut().slider_width = (ui.available_size_before_wrap().x - VALUE).clamp(60.0, 150.0);
        let r =
            ui.add(egui::Slider::new(&mut tr, 0.0..=100.0).update_while_editing(false).suffix(" %").integer()).labelled_by(input_label.id);
        transparency_drag(app, ui, &r, l, tr);
    });
}

/// The Symbology pane's Transparency slider: the map follows it while it's dragged, and letting
/// go runs `layer.transparency` once, so the drag is one undo step.
fn transparency_drag(app: &mut RustGisApp, ui: &Ui, r: &egui::Response, l: &Layer, tr: f32) {
    let id = l.id;
    crate::ribbon::live_drag(
        app,
        ui,
        r,
        l.transparency as f64,
        tr as f64,
        |app, x| {
            if let Some(l) = app.session.map_mut().layer_mut(id) {
                l.transparency = x as f32;
            }
        },
        |app, x| {
            let _ = app.run("layer.transparency", json!({"value": x}));
        },
    );
}

/// The GeoLibre runner's status, as `gp::geolibre_status` gives it. The layout tests see none
/// installed on every machine, as most people first do.
fn geolibre_status() -> Value {
    #[cfg(all(any(test, feature = "testing"), target_os = "linux"))]
    if crate::i18n::pseudo::on() {
        return json!({"supported": true, "web": false, "available": false, "installed": false, "tools": 0});
    }
    rustgis_engine::cmd::gp::geolibre_status()
}

/// The GeoLibre runner's tools, as `gp::geolibre_tools` gives them: none under the layout tests,
/// as [`geolibre_status`] says.
pub(crate) fn geolibre_tools() -> &'static [rustgis_engine::analysis::ToolSpec] {
    #[cfg(all(any(test, feature = "testing"), target_os = "linux"))]
    if crate::i18n::pseudo::on() {
        return &[];
    }
    rustgis_engine::cmd::gp::geolibre_tools()
}

/// The classification methods in alphabetical order of their names in the interface language.
fn methods_by_name() -> Vec<ClassMethod> {
    let mut m = ClassMethod::ALL.to_vec();
    m.sort_by_cached_key(|m| crate::i18n::t_raw(m.label()).to_lowercase());
    m
}

fn field_combo(app: &mut RustGisApp, ui: &mut Ui, label: &str, cur: &str, fields: &[String], kind: &str) {
    field_combo_with(app, ui, label, cur, fields, kind, &serde_json::Map::new());
}

/// [`field_combo`], classing by a new field with the extra parameters in `kept` too. Whether a new
/// field was applied.
fn field_combo_with(
    app: &mut RustGisApp,
    ui: &mut Ui,
    label: &str,
    cur: &str,
    fields: &[String],
    kind: &str,
    kept: &serde_json::Map<String, Value>,
) -> bool {
    let mut applied = false;
    ui.horizontal(|ui| {
        let input_label = ui.label(tl!(label));
        egui::ComboBox::from_id_salt(("sym_field", kind))
            .selected_text(cur)
            .width(200.0)
            .show_ui(ui, |ui| {
                for f in fields {
                    if ui.selectable_label(f == cur, f).clicked() {
                        let mut p = kept.clone();
                        p.insert("type".into(), json!(kind));
                        p.insert("field".into(), json!(f));
                        applied = app.run("layer.symbology", Value::Object(p)).is_ok();
                    }
                }
            })
            .response
            .labelled_by(input_label.id);
    });
    applied
}

/// The most rows of a class list drawn whether they're in sight or not: the list's limit before
/// #3586, whose rows draw in a few milliseconds.
const ROWS_ALWAYS_DRAWN: usize = 200;

/// The numbers of Unique Values classes the Symbology pane offers (#3586): the default, then
/// doubling, up to the most a command may ask for.
const MAX_CLASSES_CHOICES: [usize; 5] = [MAX_UNIQUE, 128, 256, 512, MAX_UNIQUE_CLASSES];

/// What a Unique Values renderer classes by and the values of its classes, in any order, as one
/// number: the classes a number of them was chosen for are these classes while it is the same.
/// (Only within the run: the pane keeps it, never a file.) Over every class the layer has, an
/// imported style's included, so it is worked out once per revision rather than once per frame
/// ([`classes_fingerprint_cached`]).
fn classes_fingerprint(r: &Renderer) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    if let Renderer::Unique { field, expression, classes, .. } = r {
        field.hash(&mut h);
        expression.hash(&mut h);
        // Which classes there are, not their order: classes moved with ▲ and ▼ are the same.
        let mut values: Vec<&String> = classes.iter().map(|(value, _)| value).collect();
        values.sort_unstable();
        values.hash(&mut h);
    }
    h.finish()
}

/// [`classes_fingerprint`] of `l`'s renderer, worked out again only when the session changed
/// (`revision`, bumped by every command, Undo and Redo among them), not on every frame. Kept by
/// the live layer, as the choice is.
fn classes_fingerprint_cached(ui: &Ui, revision: u64, l: &Layer) -> u64 {
    let key = egui::Id::unique(("classes_fingerprint", l.instance_id()));
    match ui.data(|d| d.get_temp::<(u64, u64)>(key)) {
        Some((at, fingerprint)) if at == revision => fingerprint,
        _ => {
            let fingerprint = classes_fingerprint(&l.renderer);
            ui.data_mut(|d| d.insert_temp(key, (revision, fingerprint)));
            fingerprint
        }
    }
}

/// The choice a Unique Values layer of `classes` classes shows: the smallest that keeps them all
/// (the most, past it, as an imported style can have).
fn max_classes_shown(classes: usize) -> usize {
    MAX_CLASSES_CHOICES.into_iter().find(|n| *n >= classes).unwrap_or(MAX_UNIQUE_CLASSES)
}

/// The Heading box of Unique Values (#2549): what the Layers pane shows over the classes, with what
/// it shows without one as the hint. It applies when the box loses focus, leaving the classes as
/// they are; blank removes it, and Escape drops what was typed.
fn heading_box(app: &mut RustGisApp, ui: &mut Ui, l: &Layer) {
    let id = egui::Id::unique(("unique_heading", crate::labelpane::layer_key(app, l)));
    let cur = l.renderer.heading().unwrap_or_default();
    // The typing lives in the pane's state while the box has focus, with the heading it was typed
    // over (one set meanwhile, by undo or a command, drops it) and the pass it was last drawn in:
    // egui tells of a focus lost up to two passes later, and older typing is left over from a box
    // that stopped being drawn.
    let typing = id.with("typing");
    let pass = ui.ctx().cumulative_pass_nr();
    let typed = ui.data(|d| d.get_temp::<(String, String, u64)>(typing)).filter(|(was, _, at)| was == cur && pass <= at + 2);
    let mut buf = typed.map_or_else(|| cur.to_string(), |(_, text, _)| text);
    let r = ui
        .horizontal(|ui| {
            let input_label = ui
                .allocate_ui_with_layout(egui::vec2(96.0, 18.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.set_min_width(96.0);
                    ui.label(tl!("Heading"))
                })
                .inner;
            ui.add(
                egui::TextEdit::singleline(&mut buf)
                    .id(id)
                    .hint_text(classed_by(&l.renderer))
                    .char_limit(MAX_LABEL)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(input_label.id)
            .on_hover_text(tl!("Shown over the classes in the Layers pane. Clear it to show the field or expression again."))
        })
        .inner;
    if r.lost_focus() {
        ui.data_mut(|d| d.remove::<(String, String, u64)>(typing));
        // (Not cut: one past the limit, as a file can hold, is refused by the command, which says so.)
        let text = one_line(&buf);
        if text != one_line(cur)
            && !crate::widgets::escaped(&r)
            && let Err(e) = app.run("layer.symbology", json!({"layer": l.id, "type": "unique", "heading": text}))
        {
            app.session.notify(e, true);
        }
    } else if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(typing, (cur.to_string(), buf, pass)));
    }
}

/// The Classes choice of Unique Values: how many values of the field or expression become
/// classes, the rest drawn as `<all other values>`. Choosing one classes the layer again, and gives
/// the number when that worked.
fn max_classes_choice(app: &mut RustGisApp, ui: &mut Ui, cur: usize, field: &str, expression: Option<&str>, ramp: &Ramp) -> Option<usize> {
    let mut chosen = None;
    ui.horizontal(|ui| {
        let input_label = ui.label(tl!("Classes"));
        egui::ComboBox::from_id_salt("sym_max_classes")
            .selected_text(cur.to_string())
            .width(80.0)
            .show_ui(ui, |ui| {
                for n in MAX_CLASSES_CHOICES {
                    if ui.selectable_label(n == cur, n.to_string()).clicked() && n != cur {
                        let by = match expression {
                            Some(e) => ("expression", json!(e)),
                            None => ("field", json!(field)),
                        };
                        let mut p = json!({"type": "unique", "ramp": ramp.name(), "maxClasses": n});
                        if let Some(o) = p.as_object_mut() {
                            o.insert(by.0.into(), by.1);
                        }
                        match app.run("layer.symbology", p) {
                            Ok(_) => chosen = Some(n),
                            Err(e) => app.session.notify(e, true),
                        }
                    }
                }
            })
            .response
            .labelled_by(input_label.id)
            .on_hover_text(tl!("How many values become classes; the rest are drawn as <all other values>"));
    });
    chosen
}

fn ramp_picker(app: &mut RustGisApp, ui: &mut Ui, cur: &Ramp, t: &Tokens) {
    ramp_picker_with(app, ui, cur, t, false);
}

/// The color scheme picker; `invert` adds an Invert Color Ramp button to its heading row, for a
/// layer whose classes take their colors from the scheme (#1355).
fn ramp_picker_with(app: &mut RustGisApp, ui: &mut Ui, cur: &Ramp, t: &Tokens, invert: bool) {
    ui.add_space(4.0);
    let heading = egui::RichText::new(tl!("Color scheme")).size(11.5).color(t.text_dim);
    if invert {
        ui.horizontal(|ui| {
            ui.label(heading);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button(tl!("Invert Color Ramp")).on_hover_text(tl!("Reverse the order of the classes' colors.")).clicked() {
                    let _ = app.run("layer.invertRamp", json!({}));
                }
            });
        });
    } else {
        ui.label(heading);
    }
    let grid = |app: &mut RustGisApp, ui: &mut Ui, id: &str, ramps: Vec<Ramp>| {
        // Two to a row, in the width left inside the group's indent.
        let w = (ui.available_width() - 8.0) / 2.0;
        egui::Grid::new(id).spacing(vec2(8.0, 6.0)).show(ui, |ui| {
            for (i, r) in ramps.iter().enumerate() {
                // Built-in names are translated; a custom ramp's is the user's own.
                let tip = if matches!(r, Ramp::Custom(_)) { r.label() } else { tl!(r.label()) };
                if ramp_swatch(ui, r, w, r == cur, t).on_hover_text(tip).clicked() {
                    let _ = app.run("layer.ramp", json!({"ramp": r.name()}));
                }
                if i % 2 == 1 {
                    ui.end_row();
                }
            }
        });
    };
    // One collapsible list per group; the current scheme's group starts open.
    let custom: Vec<Ramp> = app.session.project.ramps.iter().map(|r| Ramp::Custom(Box::new(r.clone()))).collect();
    for g in RampGroup::ALL {
        let ramps: Vec<Ramp> = match g {
            RampGroup::Custom => custom.clone(),
            RampGroup::Matplotlib => Ramp::matplotlib_library(),
            _ => Ramp::ALL.into_iter().filter(|r| r.group() == g).collect(),
        };
        if ramps.is_empty() {
            continue;
        }
        egui::CollapsingHeader::new(egui::RichText::new(tl!(g.label())).size(11.5).color(t.text_dim))
            .id_salt(("ramp_group", g.label()))
            .default_open(cur.group() == g)
            .show(ui, |ui| if g == RampGroup::Matplotlib { ramp_list(app, ui, &ramps, cur, t) } else { grid(app, ui, g.label(), ramps) });
    }
    if ui
        .small_button(tl!("Add Color Ramp File…"))
        .on_hover_text(tl!("Add color ramps to the project from a .rgisramp file, a QGIS style, a GDAL color file or a GMT palette."))
        .clicked()
    {
        let _ = app.run("ui.openItem", json!({"kind": "ramps"}));
    }
}

/// A long list of ramps, a swatch and its name on each row, scrolling in a box of its own (only
/// the rows in view are drawn).
fn ramp_list(app: &mut RustGisApp, ui: &mut Ui, ramps: &[Ramp], cur: &Ramp, t: &Tokens) {
    const ROW_H: f32 = 24.0;
    let scroll = egui::ScrollArea::vertical().id_salt("ramp_list").max_height(260.0).auto_shrink([false, true]);
    scroll.show_rows(ui, ROW_H, ramps.len(), |ui, rows| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let w = ui.available_width();
        for r in ramps.get(rows).unwrap_or_default() {
            let selected = r == cur;
            let (rect, resp) = ui.allocate_exact_size(vec2(w, ROW_H), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, r.name()));
            if selected || resp.hovered() {
                ui.painter().rect_filled(rect, CornerRadius::same(3), if selected { t.accent.gamma_multiply(0.18) } else { t.hover });
            }
            let swatch = Rect::from_min_size(pos2(rect.min.x + 6.0, rect.center().y - 7.0), vec2(72.0, 14.0));
            paint_ramp(ui.painter(), swatch, r);
            ui.painter().rect_stroke(swatch, CornerRadius::same(2), Stroke::new(1.0, t.border_strong), egui::StrokeKind::Outside);
            // The library's own names, which aren't translated.
            ui.painter().text(
                pos2(swatch.max.x + 10.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                r.name(),
                egui::FontId::proportional(13.0),
                t.text,
            );
            if resp.clicked() {
                let _ = app.run("layer.ramp", json!({"ramp": r.name()}));
            }
        }
    });
}

/// Save as Default and Reset Default: how single-band rasters added from now on are drawn.
fn raster_default_buttons(app: &mut RustGisApp, ui: &mut Ui, style: &RasterStyle) {
    let custom = matches!(style.stretch, Stretch::Custom { .. });
    ui.horizontal(|ui| {
        let tip = if custom {
            tl!("A custom stretch is in this raster's own units: pick another stretch type to save it as the default.")
        } else {
            tl!("Draw single-band rasters added from now on with this color scheme, stretch and resampling.")
        };
        if ui
            .add_enabled(!custom, egui::Button::new(tl!("Save as Default")).small())
            .on_hover_text(tip)
            .on_disabled_hover_text(tip)
            .clicked()
        {
            match app.run("raster.setDefaultStyle", json!({"fromLayer": true})) {
                Ok(_) => app.session.notify(tl!("Saved as the default style for new single-band rasters."), false),
                Err(e) => app.session.notify(e, true),
            }
        }
        let changed = app.session.raster_defaults != RasterDefaults::default();
        if ui
            .add_enabled(changed, egui::Button::new(tl!("Reset Default")).small())
            .on_hover_text(tl!("Draw new single-band rasters with the grey stretch again."))
            .clicked()
            && let Err(e) = app.run("raster.setDefaultStyle", json!({"reset": true}))
        {
            app.session.notify(e, true);
        }
    });
}

/// Lower and upper bounds (as `f64::to_bits`) of one `Classify` raster class.
fn classify_class_bounds(rl: &rustgis_engine::map::RasterLayer, band: usize, breaks: &[f64], index: usize) -> Option<(u64, u64)> {
    let hi = *breaks.get(index)?;
    let lo = if index == 0 {
        let masked = rl.masked_stats();
        masked
            .as_ref()
            .and_then(|m| m.first())
            .or_else(|| rl.preview_ok("statistics for the legend").and_then(|r| r.bands.get(band)).map(|b| &b.stats))
            .map(|s| s.min)
            .unwrap_or(0.0)
    } else {
        *breaks.get(index - 1)?
    };
    Some((lo.to_bits(), hi.to_bits()))
}

/// The pre-drag colour of one raster class, restored on release without touching unrelated edits
/// (such as labels set via an external command) made while the picker was held.
#[derive(Clone, PartialEq)]
enum RasterClassColorBefore {
    UniqueValue {
        band: usize,
        key: String,
        color: rustgis_engine::map::Rgba,
    },
    Classify {
        band: usize,
        bounds: (u64, u64),
        breaks_len: usize,
        ramp: rustgis_engine::map::Ramp,
        index: usize,
        color: Option<rustgis_engine::map::Rgba>,
    },
    Colormap {
        index: usize,
        color: Option<rustgis_engine::map::Rgba>,
    },
}

impl RasterClassColorBefore {
    fn capture(rl: &rustgis_engine::map::RasterLayer, class: &ClassRef) -> Option<Self> {
        match (&rl.style.renderer, class) {
            (RasterRenderer::UniqueValues { band, values, .. }, ClassRef::Value(key)) => values
                .iter()
                .find(|(v, _)| RasterRenderer::exact_value_key(*v) == *key)
                .map(|(_, c)| Self::UniqueValue { band: *band, key: key.clone(), color: *c }),
            (RasterRenderer::Classify { band, breaks, ramp, class_colors, .. }, ClassRef::Index(index)) => {
                let bounds = classify_class_bounds(rl, *band, breaks, *index)?;
                Some(Self::Classify {
                    band: *band,
                    bounds,
                    breaks_len: breaks.len(),
                    ramp: ramp.clone(),
                    index: *index,
                    color: class_colors.get(index).copied(),
                })
            }
            (RasterRenderer::Colormap { class_colors, .. }, ClassRef::Value(raw)) => {
                raw.parse::<usize>().ok().map(|index| Self::Colormap { index, color: class_colors.get(&index).copied() })
            }
            _ => None,
        }
    }

    fn matches_target(&self, rl: &rustgis_engine::map::RasterLayer, class: &ClassRef) -> bool {
        match (self, &rl.style.renderer, class) {
            (Self::UniqueValue { band, key, .. }, RasterRenderer::UniqueValues { band: cur_band, .. }, ClassRef::Value(v)) => {
                cur_band == band && key == v
            }
            (
                Self::Classify { band, bounds, breaks_len, ramp, index, .. },
                RasterRenderer::Classify { band: cur_band, breaks, ramp: cur_ramp, .. },
                ClassRef::Index(i),
            ) => {
                cur_band == band
                    && breaks.len() == *breaks_len
                    && cur_ramp == ramp
                    && index == i
                    && classify_class_bounds(rl, *cur_band, breaks, *i) == Some(*bounds)
            }
            (Self::Colormap { index, .. }, RasterRenderer::Colormap { .. }, ClassRef::Value(raw)) => {
                raw.parse::<usize>().ok() == Some(*index)
            }
            _ => false,
        }
    }

    fn restore(&self, renderer: &mut RasterRenderer) {
        match (self, renderer) {
            (Self::UniqueValue { band, key, color }, RasterRenderer::UniqueValues { band: cur_band, values, .. }) => {
                if cur_band == band
                    && let Some((_, c)) = values.iter_mut().find(|(v, _)| RasterRenderer::exact_value_key(*v) == *key)
                {
                    *c = *color;
                }
            }
            (
                Self::Classify { band, bounds, breaks_len, index, color, .. },
                RasterRenderer::Classify { band: cur_band, breaks, class_colors, .. },
            ) => {
                if cur_band == band && breaks.len() == *breaks_len && breaks.get(*index).map(|b| b.to_bits()) == Some(bounds.1) {
                    match color {
                        Some(c) => {
                            class_colors.insert(*index, *c);
                        }
                        None => {
                            class_colors.remove(index);
                        }
                    }
                }
            }
            (Self::Colormap { index, color }, RasterRenderer::Colormap { class_colors, .. }) => match color {
                Some(c) => {
                    class_colors.insert(*index, *c);
                }
                None => {
                    class_colors.remove(index);
                }
            },
            _ => {}
        }
    }
}

fn vector_class_fill(r: &Renderer, class: &ClassRef) -> Option<rustgis_engine::map::Rgba> {
    match (r, class) {
        (Renderer::Unique { classes, .. }, ClassRef::Value(v)) => classes.iter().find(|(k, _)| k == v).map(|(_, s)| s.fill),
        (Renderer::Unique { other, .. }, ClassRef::Other) => Some(other.fill),
        (Renderer::Graduated { symbols, .. }, ClassRef::Index(i)) => symbols.get(*i).map(|s| s.fill),
        _ => None,
    }
}

/// The pre-drag state restored before committing one `layer.classStyle` undo step.
#[derive(Clone)]
enum ClassColorBefore {
    Vector { renderer: Box<Renderer>, fill: Option<rustgis_engine::map::Rgba> },
    Raster(RasterClassColorBefore),
}

/// A class colour being dragged: it previews in its originating map, and when the pointer is let go
/// `finish_class_color_drag` puts `before` back and runs `params` (a layer.classStyle) once, so a
/// colour pick is one undo step holding the pre-drag renderer or class colour (as `live_drag` does
/// for the ribbon's sliders).
#[derive(Clone)]
pub(crate) struct ClassColorDrag {
    /// Project open counter (`Session::opened`), so opening another project retires the drag.
    opened: u64,
    /// Originating map (`Map::instance_id`), so switching maps cleans up the preview in its own
    /// map rather than editing another map's layer.
    map: u64,
    layer: u32,
    class: ClassRef,
    preview: rustgis_engine::map::Rgba,
    params: Value,
    before: ClassColorBefore,
    /// The window the drag is in, whose input says when it is let go (#4084).
    viewport: egui::ViewportId,
}

impl ClassColorDrag {
    fn same_target(&self, app: &RustGisApp, layer: u32, class: &ClassRef) -> bool {
        self.opened == app.session.opened
            && self.map == app.session.map().instance_id()
            && self.layer == layer
            && match &self.before {
                ClassColorBefore::Vector { .. } => self.class == *class,
                ClassColorBefore::Raster(b) => {
                    app.session.map().layer(layer).and_then(|l| l.raster.as_ref()).is_some_and(|rl| b.matches_target(rl, class))
                }
            }
    }
}

/// Reverts a pending class-colour drag preview on one layer.
fn restore_class_color_on_layer(layer: &mut Layer, drag: &ClassColorDrag) {
    match &drag.before {
        ClassColorBefore::Vector { renderer, .. } => layer.renderer = (**renderer).clone(),
        ClassColorBefore::Raster(before) => {
            if let Some(rl) = &mut layer.raster {
                before.restore(&mut rl.style.renderer);
            }
        }
    }
}

/// Reverts a pending class-colour drag preview in its originating map (without bumping undo state).
fn restore_class_color_preview(session: &mut Session, drag: &ClassColorDrag) {
    if session.opened != drag.opened {
        return;
    }
    let Some(map) = session.project.maps.iter_mut().find(|m| m.instance_id() == drag.map) else {
        return;
    };
    let Some(layer) = map.layer_mut(drag.layer) else { return };
    restore_class_color_on_layer(layer, drag);
}

/// Re-applies a live class-colour drag preview in its originating map.
fn apply_class_color_preview(session: &mut Session, drag: &ClassColorDrag) {
    if session.opened != drag.opened {
        return;
    }
    let Some(map) = session.project.maps.iter_mut().find(|m| m.instance_id() == drag.map) else {
        return;
    };
    let Some(layer) = map.layer_mut(drag.layer) else { return };
    match &drag.before {
        ClassColorBefore::Vector { .. } => {
            let g = layer.geometry_type();
            let _ = layer.renderer.set_class_style(&drag.class, &ClassStyle { color: Some(drag.preview), ..Default::default() }, g);
        }
        ClassColorBefore::Raster(_) => {
            if let Some(rl) = &mut layer.raster {
                let _ = rl.set_class_style(&drag.class, Some(drag.preview), None);
            }
        }
    }
}

/// Checks whether `drag` can continue after an intervening command mutated the session (e.g. a
/// label edit on the same layer) without clobbering that command's changes. Refreshes the vector
/// baseline when valid; returns `false` if the layer/renderer/colour was superseded.
fn refresh_class_color_drag(session: &Session, drag: &mut ClassColorDrag) -> bool {
    let Some(layer) = session.map().layer(drag.layer) else { return false };
    match &mut drag.before {
        ClassColorBefore::Vector { renderer, fill } => {
            let same_kind = std::mem::discriminant(&layer.renderer) == std::mem::discriminant(renderer.as_ref());
            let same_classes = same_class_basis(&layer.renderer, renderer);
            if same_kind && same_classes && fill.is_some() && vector_class_fill(&layer.renderer, &drag.class) == *fill {
                **renderer = layer.renderer.clone();
                true
            } else {
                false
            }
        }
        ClassColorBefore::Raster(before) => {
            layer.raster.as_ref().and_then(|rl| RasterClassColorBefore::capture(rl, &drag.class)).is_some_and(|now| now == *before)
        }
    }
}

/// Whether two vector renderers sort features into classes the same way: the same field or
/// expression for Unique Values, the same field and breaks for Graduated. A drag on a class key
/// stays valid only while that key still names the same features.
fn same_class_basis(now: &Renderer, before: &Renderer) -> bool {
    match (now, before) {
        (Renderer::Unique { field: f1, expression: e1, .. }, Renderer::Unique { field: f2, expression: e2, .. }) => f1 == f2 && e1 == e2,
        (
            Renderer::Graduated { field: f1, normalization: n1, breaks: b1, .. },
            Renderer::Graduated { field: f2, normalization: n2, breaks: b2, .. },
        ) => f1 == f2 && n1 == n2 && b1 == b2,
        _ => true,
    }
}

/// A label colour or label size drag, held in `RustGisApp` beside `class_color_drag`: where its
/// preview is (project and map) and how to take it out of a project and put it back, so
/// `without_drag_previews` and `committed_project_snapshot` treat them as they do a class colour
/// (#4241).
pub(crate) trait LabelDrag {
    /// Project open counter (`Session::opened`) the drag began in.
    fn opened(&self) -> u64;
    /// Originating map (`Map::instance_id`).
    fn map(&self) -> u64;
    /// Puts the pre-drag value back in the originating map of `project`; false when its layer or
    /// class is gone.
    fn restore(&self, project: &mut rustgis_engine::Project) -> bool;
    /// Sets the dragged value in the originating map of `project`; false when its layer or class
    /// is gone.
    fn preview(&self, project: &mut rustgis_engine::Project) -> bool;
    /// Whether the active map still holds the pre-drag value, so an intervening command left it be.
    fn baseline_kept(&self, session: &Session) -> bool;
}

/// Puts a label drag's pre-drag value back in its originating map (without bumping undo state).
pub(crate) fn restore_label_drag(session: &mut Session, drag: &impl LabelDrag) -> bool {
    session.opened == drag.opened() && drag.restore(&mut session.project)
}

/// Re-applies a label drag's preview after a command ran, if it can go on: the project and map are
/// the ones it began in, the command left no earlier undo state behind and left the value alone.
fn reapply_label_drag<D: LabelDrag>(
    app: &mut RustGisApp,
    drag: Option<D>,
    unchanged: bool,
    keep_after_change: bool,
    undo_before: usize,
) -> Option<D> {
    let drag = drag?;
    let kept = unchanged
        || (keep_after_change
            && app.session.opened == drag.opened()
            && app.session.map().instance_id() == drag.map()
            && app.session.undo_depth() >= undo_before
            && drag.baseline_kept(&app.session));
    // A drag whose preview can't land (its layer or class went with the command) ends.
    if kept && drag.preview(&mut app.session.project) { Some(drag) } else { None }
}

/// Clones `app.session.project` with any live drag preview (class colour, label colour, label size)
/// reverted in the clone so autosave and crash-recovery copies contain only committed values while
/// the live preview stays visible in the app.
pub(crate) fn committed_project_snapshot(app: &RustGisApp) -> rustgis_engine::Project {
    let mut project = app.session.project.clone();
    if let Some(drag) = &app.class_color_drag
        && app.session.opened == drag.opened
        && let Some(map) = project.maps.iter_mut().find(|m| m.instance_id() == drag.map)
        && let Some(layer) = map.layer_mut(drag.layer)
    {
        restore_class_color_on_layer(layer, drag);
    }
    if let Some(drag) = &app.label_color_drag
        && app.session.opened == drag.opened()
    {
        drag.restore(&mut project);
    }
    if let Some(drag) = &app.label_size_drag
        && app.session.opened == drag.opened()
    {
        drag.restore(&mut project);
    }
    project
}

/// Runs `f` with any live drag preview (class colour, label colour, label size) temporarily
/// reverted so that an intervening command never captures an uncommitted preview in its undo
/// snapshot.
pub(crate) fn without_drag_previews<T>(app: &mut RustGisApp, keep_after_change: bool, f: impl FnOnce(&mut RustGisApp) -> T) -> T {
    if app.class_color_drag.is_none() && app.label_color_drag.is_none() && app.label_size_drag.is_none() {
        return f(app);
    }
    let class = app.class_color_drag.take();
    let color = app.label_color_drag.take();
    let size = app.label_size_drag.take();
    if let Some(drag) = &class {
        restore_class_color_preview(&mut app.session, drag);
    }
    if let Some(drag) = &color {
        restore_label_drag(&mut app.session, drag);
    }
    if let Some(drag) = &size {
        restore_label_drag(&mut app.session, drag);
    }
    let state_before = app.session.state();
    let undo_before = app.session.undo_depth();
    let opened_before = app.session.opened;
    let map_before = app.session.map().instance_id();
    let out = f(app);
    let rev_after = app.session.revision;
    let unchanged =
        app.session.state() == state_before && app.session.opened == opened_before && app.session.map().instance_id() == map_before;
    app.class_color_drag = class.and_then(|mut drag| {
        let kept = unchanged
            || (keep_after_change
                && app.session.opened == drag.opened
                && app.session.map().instance_id() == drag.map
                && app.session.undo_depth() >= undo_before
                && refresh_class_color_drag(&app.session, &mut drag));
        kept.then(|| {
            apply_class_color_preview(&mut app.session, &drag);
            drag
        })
    });
    app.label_color_drag = reapply_label_drag(app, color, unchanged, keep_after_change, undo_before);
    app.label_size_drag = reapply_label_drag(app, size, unchanged, keep_after_change, undo_before);
    // Keep a revision bump `f` made (a camera move changes no undoable state but must still reach
    // crash recovery); restoring and re-applying the same preview adds none. A command that changed
    // the state moves it on, whether the previews go on or end.
    app.session.revision = if unchanged { rev_after } else { rev_after.wrapping_add(1) };
    out
}

fn finish_class_color_drag(app: &mut RustGisApp, ui: &Ui) {
    let Some(viewport) = app.class_color_drag.as_ref().map(|d| d.viewport) else { return };
    if crate::widgets::drag_held(app, ui.ctx(), viewport) {
        return;
    }
    let Some(drag) = app.class_color_drag.take() else {
        return;
    };
    apply_class_color_drag(app, drag);
}

/// Puts the pre-drag renderer or raster class colour back in its originating map, and—if that
/// project and map are still active—runs the drag's layer.classStyle as one undo step.
fn apply_class_color_drag(app: &mut RustGisApp, drag: ClassColorDrag) {
    let still_active = app.session.opened == drag.opened && app.session.map().instance_id() == drag.map;
    restore_class_color_preview(&mut app.session, &drag);
    if !still_active {
        app.session.revision = app.session.revision.wrapping_add(1);
        return;
    }
    // A layer removed mid-drag took its preview with it: there is nothing to restore or style.
    if app.session.map().layer(drag.layer).is_none() {
        return;
    }
    run_class_style(app, drag.params);
}

/// Unique Values' values in the order the class list shows them, each once (#3319).
fn listed_values(r: &Renderer) -> Vec<String> {
    let Renderer::Unique { classes, .. } = r else { return Vec::new() };
    let mut once = std::collections::HashSet::new();
    r.class_order().into_iter().filter_map(|i| classes.get(i)).map(|(k, _)| k.clone()).filter(|k| once.insert(k.clone())).collect()
}

/// Unique Values classes listed by name (or number), or kept in the order given, which ▲/▼ in the
/// class list then change (#3319). Drawn right to left; nothing for fewer than two classes.
fn class_order_choice(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, t: &Tokens) {
    let listed = listed_values(&l.renderer);
    if listed.len() < 2 {
        return;
    }
    let kept = matches!(&l.renderer, Renderer::Unique { keep_order: true, .. });
    // As tall as the count beside it, so the pane below keeps its place.
    ui.spacing_mut().button_padding.y = 0.0;
    ui.spacing_mut().interact_size.y = 0.0;
    let text = |s: &str| egui::RichText::new(s).size(11.5);
    let as_listed = ui.selectable_label(kept, text(tl!("As listed")));
    if as_listed.on_hover_text(tl!("Kept in the order you give them, with ▲ and ▼")).clicked() && !kept {
        run_order_classes(app, json!({"layer": l.id, "values": listed}));
    }
    let by_name = ui.selectable_label(!kept, text(tl!("By name")));
    if by_name.on_hover_text(tl!("Sorted by name, or by number when the values are numbers")).clicked() && kept {
        run_order_classes(app, json!({"layer": l.id, "by": "name"}));
    }
    ui.label(egui::RichText::new(tl!("Order")).size(11.5).color(t.text));
}

/// Runs a layer.orderClasses from the pane (#3319); a refusal shows as a notice.
fn run_order_classes(app: &mut RustGisApp, params: Value) {
    if let Err(e) = app.run("layer.orderClasses", params) {
        app.session.notify(e, true);
    }
}

/// Runs a layer.classStyle from the pane; a refusal (the class is gone, say) shows as a notice.
fn run_class_style(app: &mut RustGisApp, params: Value) {
    if let Err(e) = app.run("layer.classStyle", params) {
        app.session.notify(e, true);
    }
}

/// The renderer's legend rows. A Unique Values or Graduated Colors class can be edited in place
/// (#314): its colour button and its legend label, which applies when the field loses focus and
/// goes back to the value or range when cleared. Unique Values classes can also be ticked and,
/// two or more of them, grouped into one legend entry (#3308), and, kept as listed, moved with
/// ▲/▼ ([`class_order_choice`], #3319).
fn legend_list(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, t: &Tokens) {
    // Each row's class, as layer.classStyle names it (and as the renderer does); none for
    // renderers without classes.
    let classes: Vec<(Value, ClassRef)> = match &l.renderer {
        Renderer::Unique { classes, .. } => classes
            .iter()
            .map(|(k, _)| (json!({"value": k}), ClassRef::Value(k.clone())))
            .chain(std::iter::once((json!({"other": true}), ClassRef::Other)))
            .collect(),
        Renderer::Graduated { symbols, .. } => (0..symbols.len()).map(|i| (json!({"index": i}), ClassRef::Index(i))).collect(),
        _ => Vec::new(),
    };
    egui::Frame::NONE.stroke(Stroke::new(1.0, t.border)).corner_radius(CornerRadius::same(6)).inner_margin(egui::Margin::same(6)).show(
        ui,
        |ui| {
            ui.set_width(ui.available_width());
            // A row for each class: values that a legend lists as one are edited each on its own.
            let legend = interface_legend(&l.renderer, l.with_row_marks(l.renderer.class_entries()));
            // Unique Values legends sort their classes (by value or by label): row i shows class `order[i]`,
            // and the rows past them (`<all other values>`) keep their place.
            let order = l.renderer.class_order();
            // Unique Values classes sorted by name (or number), or kept in the order given (#3319):
            // the values as shown, each once, are what a move sends.
            let kept = matches!(&l.renderer, Renderer::Unique { keep_order: true, .. });
            let listed = listed_values(&l.renderer);
            // The values the rows drawn show, each once: a value listed twice takes two rows.
            let drawn_values = match &l.renderer {
                Renderer::Unique { classes, .. } => {
                    let shown = order.iter().take(MAX_UNIQUE_CLASSES).filter_map(|&i| classes.get(i)).map(|(k, _)| k.as_str());
                    shown.collect::<std::collections::HashSet<_>>().len()
                }
                _ => 0,
            };
            // As many classes as a command makes (MAX_UNIQUE_CLASSES, #3586), then Unique
            // Values' `<all other values>`, the legend's last row, whatever their number. A
            // categorized style import can bring more: how many aren't listed is said below the
            // list.
            let (rows, unlisted): (Vec<usize>, usize) = match &l.renderer {
                Renderer::Unique { .. } => {
                    let classes = legend.len().saturating_sub(1);
                    let rows = (0..classes).take(MAX_UNIQUE_CLASSES).chain(legend.len().checked_sub(1)).collect();
                    (rows, classes.saturating_sub(MAX_UNIQUE_CLASSES))
                }
                _ => ((0..legend.len()).take(MAX_UNIQUE_CLASSES).collect(), legend.len().saturating_sub(MAX_UNIQUE_CLASSES)),
            };
            // Proportional Symbols' rows compare, as in the Layers pane (#5808).
            let sizes = legend.iter().any(|e| e.sized).then(|| size_rows_scale(l, &legend));
            let mut seen = std::collections::HashSet::new();
            // The classes ticked to be grouped, by value (not by row, which another can take).
            // By the live layer: layer ids and map names repeat across maps and projects.
            let ticks_key = egui::Id::unique(("group_classes", l.instance_id(), l.renderer.field().unwrap_or_default()));
            let ticks: Vec<String> = ui.data(|d| d.get_temp(ticks_key)).unwrap_or_default();
            // Looked up once a row, of up to a thousand rows.
            let ticked_set: std::collections::HashSet<&str> = ticks.iter().map(String::as_str).collect();
            // Those still listed, in the list's order.
            let mut ticked = Vec::new();
            // Past the list's former limit, a row out of sight only takes its place: a thousand
            // rows drawn take most of a frame (#3586). Its height is the last drawn row's.
            let skip_hidden = rows.len() > ROWS_ALWAYS_DRAWN;
            let row_key = ticks_key.with("row_height");
            let mut row_height: f32 = ui.data(|d| d.get_temp(row_key)).unwrap_or(22.0);
            for i in rows {
                let Some(e) = legend.get(i) else { continue };
                // A value listed twice is drawn with its first class (`symbol_for`): the repeat
                // is shown but not editable, since editing it would change the first.
                let editable = classes.get(order.get(i).copied().unwrap_or(i)).filter(|(_, r)| match r {
                    ClassRef::Value(v) => seen.insert(v.clone()),
                    _ => true,
                });
                let Some((class, class_ref)) = editable else {
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
                    patch_sized(
                        ui.painter(),
                        Rect::from_center_size(pos2(r.min.x + 12.0, r.center().y), vec2(18.0, 14.0)),
                        &e.symbol,
                        l.geometry_type(),
                        sizes,
                        Stack::of(l, &e.strokes, &e.fills),
                    );
                    ui.painter().text(pos2(r.min.x + 30.0, r.center().y), Align2::LEFT_CENTER, &e.label, regular(11.5), t.text);
                    continue;
                };
                // The label field's id: the class it names, not the row, which another class
                // can take meanwhile.
                let label_id = || egui::Id::unique(("class_label", l.id, l.renderer.field().unwrap_or_default(), class.to_string()));
                if skip_hidden {
                    let place = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), row_height));
                    // (A row being typed in stays drawn, so what's typed isn't lost; its id is
                    // only made while a field has focus.)
                    let typed_in = || ui.memory(|m| m.focused()).is_some_and(|f| f == label_id());
                    if !ui.is_rect_visible(place) && !typed_in() {
                        if let ClassRef::Value(v) = class_ref
                            && ticked_set.contains(v.as_str())
                        {
                            ticked.push(v.clone());
                        }
                        ui.allocate_exact_size(place.size(), Sense::hover());
                        continue;
                    }
                }
                let with = |key: &str, v: Value| {
                    let mut p = class.clone();
                    if let Some(o) = p.as_object_mut() {
                        o.insert("layer".into(), json!(l.id));
                        o.insert(key.into(), v);
                    }
                    p
                };
                let id = label_id();
                let drawn = ui.horizontal(|ui| {
                    if let ClassRef::Value(v) = class_ref {
                        let mut on = ticked_set.contains(v.as_str());
                        let tick = ui.checkbox(&mut on, "");
                        // Named for screen readers by the class it ticks.
                        tick.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, &e.label));
                        tick.on_hover_text(tl!("Tick two or more classes to group them"));
                        if on {
                            ticked.push(v.clone());
                        }
                        // As listed, a class moves one place up or down: one command, one undo step.
                        if kept && let Some(at) = listed.iter().position(|k| k == v) {
                            let mut moved = None;
                            if ui.add_enabled(at > 0, egui::Button::new("▲").small()).on_hover_text(tl!("Move up")).clicked() {
                                moved = Some(at - 1);
                            }
                            // Not past the last class drawn, which would move out of sight.
                            if ui
                                .add_enabled(at + 1 < drawn_values, egui::Button::new("▼").small())
                                .on_hover_text(tl!("Move down"))
                                .clicked()
                            {
                                moved = Some(at + 1);
                            }
                            if let Some(to) = moved {
                                let mut values = listed.clone();
                                values.swap(at, to);
                                run_order_classes(app, json!({"layer": l.id, "values": values}));
                            }
                        }
                    }
                    // A fill No Fill hides shows the opacity Restore Fill gives back, so a colour
                    // picked here is drawn (#2308).
                    let fill = e.symbol.fill;
                    let fill = hidden_fill_opacity(l, Some(class_ref)).map_or(fill, |a| fill.with_alpha(a));
                    let (response, picked) = crate::widgets::rgba_button(ui, fill);
                    response.on_hover_text(tl!("Class color"));
                    if let Some(color) = picked {
                        // Keep FF too: six-digit polygon colours deliberately preserve translucency.
                        let params = with("color", json!(color.hex8()));
                        let mut dragging = app.class_color_drag.take();
                        // One left pending on another map/layer/class is finished first rather than
                        // dropped with its preview in place.
                        if let Some(other) = dragging.take_if(|d| !d.same_target(app, l.id, class_ref)) {
                            apply_class_color_drag(app, other);
                        }
                        if ui.input(|i| i.pointer.primary_down()) || dragging.is_some() {
                            // A drag in the picker: preview it, and let finish_class_color_drag run
                            // the command once the pointer is let go.
                            let before = dragging.map_or_else(
                                || ClassColorBefore::Vector {
                                    fill: vector_class_fill(&l.renderer, class_ref),
                                    renderer: Box::new(l.renderer.clone()),
                                },
                                |d| d.before,
                            );
                            if let Some(layer) = app.session.map_mut().layer_mut(l.id) {
                                let g = layer.geometry_type();
                                let _ =
                                    layer.renderer.set_class_style(class_ref, &ClassStyle { color: Some(color), ..Default::default() }, g);
                            }
                            app.session.revision = app.session.revision.wrapping_add(1);
                            app.class_color_drag = Some(ClassColorDrag {
                                opened: app.session.opened,
                                map: app.session.map().instance_id(),
                                layer: l.id,
                                class: class_ref.clone(),
                                preview: color,
                                params,
                                before,
                                viewport: ui.ctx().viewport_id(),
                            });
                        } else {
                            run_class_style(app, params);
                        }
                    }
                    // The typing lives in the pane's state while the field has focus, under the
                    // class it names. Enter or clicking away applies it; Escape drops it.
                    let typing = id.with("typing");
                    let focused = ui.memory(|m| m.has_focus(id));
                    let mut buf = match focused {
                        true => ui.data_mut(|d| d.get_temp::<String>(typing)).unwrap_or_else(|| e.label.clone()),
                        false => {
                            // Left over from a field that stopped being drawn while focused.
                            ui.data_mut(|d| d.remove::<String>(typing));
                            e.label.clone()
                        }
                    };
                    let r = ui
                        .add(egui::TextEdit::singleline(&mut buf).id(id).char_limit(MAX_LABEL).desired_width(ui.available_width()))
                        .on_hover_text(tl!("Legend label. Clear it to show the value again."));
                    if r.lost_focus() {
                        ui.data_mut(|d| d.remove::<String>(typing));
                        // Compared as the command keeps labels: spaces, a pasted line break or a
                        // cut alone are no change, and neither is clearing a class with no label
                        // of its own.
                        let text = normalize_label(&buf);
                        let has_label = match (&l.renderer, class_ref) {
                            (Renderer::Unique { class_labels, .. }, ClassRef::Value(v)) => class_labels.contains_key(v),
                            (Renderer::Unique { other_label, .. }, ClassRef::Other) => other_label.is_some(),
                            (Renderer::Graduated { class_labels, .. }, ClassRef::Index(i)) => class_labels.contains_key(i),
                            _ => false,
                        };
                        let changed = text != normalize_label(&e.label) && (has_label || !text.is_empty());
                        if changed && !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                            run_class_style(app, with("label", json!(buf)));
                        }
                    } else if r.has_focus() {
                        ui.data_mut(|d| d.insert_temp(typing, buf));
                    }
                });
                let drawn_height = drawn.response.rect.height();
                if drawn_height.is_finite() && drawn_height > 0.0 {
                    row_height = drawn_height;
                }
            }
            if skip_hidden {
                ui.data_mut(|d| d.insert_temp(row_key, row_height));
            }
            if unlisted > 0 {
                let note = if unlisted == 1 {
                    tl!("1 more class isn't listed: the list's limit doesn't change how it's drawn").to_string()
                } else {
                    crate::i18n::fmt(
                        "{n} more classes aren't listed: the list's limit doesn't change how they're drawn",
                        &[("n", &unlisted.to_string())],
                    )
                };
                ui.label(egui::RichText::new(note).size(11.5).color(t.text_dim));
            }
            let label_key = ticks_key.with("label");
            // A label typed for other ticks doesn't name these; the same ones moved in the list do.
            if ticked.len() != ticks.len() || ticked.iter().any(|v| !ticked_set.contains(v.as_str())) {
                ui.data_mut(|d| d.remove::<String>(label_key));
            }
            if ticked.len() > 1 {
                // The label typed, or the values joined while none is.
                let typed: Option<String> = ui.data(|d| d.get_temp(label_key));
                // Sent whole: the command cuts a long one and says so.
                let joined = ticked.join(", ");
                let mut label = typed.unwrap_or_else(|| joined.clone());
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(tl!("Group as")).size(11.5).color(t.text));
                    // The button at the right, the label in the room left of it.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(tl!("Group")).clicked() {
                            let params = json!({"layer": l.id, "values": ticked, "label": label});
                            match app.run("layer.groupClasses", params) {
                                Ok(_) => {
                                    ticked.clear();
                                    ui.data_mut(|d| d.remove::<String>(label_key));
                                }
                                // The ticks and the label typed stay, to try again.
                                Err(e) => app.session.notify(e, true),
                            }
                        }
                        // Emptied, the command labels the group with the values joined: shown as
                        // the hint, so the box and the legend agree.
                        let edit = egui::TextEdit::singleline(&mut label)
                            .char_limit(MAX_LABEL)
                            .hint_text(joined.as_str())
                            .desired_width(ui.available_width());
                        if ui.add(edit).on_hover_text(tl!("Legend label of the group (blank: the values joined)")).changed() {
                            ui.data_mut(|d| d.insert_temp(label_key, label));
                        }
                    });
                });
            }
            ui.data_mut(|d| d.insert_temp(ticks_key, ticked));
        },
    );
}

/// Graduated Colors' or a raster Classify's bounds typed by hand: each class's upper bound as a
/// number, a button to take a bound out, and one to split the widest class in two while there are
/// fewer than `most` classes. A last bound at `open_above` or more leaves the last class open, with
/// no field. A bound being dragged or typed is held here (by `key`, the field or band) and applied
/// once by `apply_breaks`, when the drag stops or the field is left, so a drag is one undo step.
#[expect(clippy::too_many_arguments, reason = "Graduated Colors and raster Classify differ in each")]
fn manual_breaks(
    app: &mut RustGisApp,
    ui: &mut Ui,
    key: &str,
    breaks: &[f64],
    min: f64,
    most: usize,
    open_above: f64,
    apply_breaks: impl FnOnce(&mut RustGisApp, Vec<f64>) -> Result<Value, String>,
) {
    // On a layer read in place the first class takes every value up to its bound and a last class
    // every value past the bound before it. That last class has no bound to type.
    // A raster's open last class (a QGIS discrete style's "inf") is held at f32's largest value.
    let open_top = breaks.last().is_some_and(|v| *v >= open_above);
    let mut b = breaks.to_vec();
    let typed = b.len().saturating_sub(usize::from(open_top));
    let lowest = if min <= OPEN_BELOW { b.first().copied().unwrap_or(0.0) } else { min };
    let highest = typed.checked_sub(1).and_then(|i| b.get(i)).copied().unwrap_or(lowest);
    // With one bound left there is no span to drag over: its own size sets the pace.
    let span = match (highest > lowest, lowest == 0.0) {
        (true, _) => highest - lowest,
        (false, false) => lowest.abs(),
        (false, true) => 1.0,
    };
    let speed = (span / 200.0).max(1e-9);
    let mut apply = false;
    let mut remove = None;
    let (layer, last) = (app.session.active_layer, b.len().saturating_sub(1));
    for (i, v) in b.iter_mut().take(typed).enumerate() {
        ui.horizontal(|ui| {
            let id = egui::Id::unique(("manual-break", layer, key, i));
            if let Some(held) = ui.data(|d| d.get_temp::<f64>(id)) {
                *v = held;
            }
            let input_label = ui.label(crate::i18n::fmt("Class {n} up to", &[("n", &(i + 1).to_string())]));
            let r = ui.add(egui::DragValue::new(v).update_while_editing(false).speed(speed)).labelled_by(input_label.id);
            if crate::widgets::changed(&r) {
                ui.data_mut(|d| d.insert_temp(id, *v));
            }
            if (r.drag_stopped() || r.lost_focus()) && ui.data(|d| d.get_temp::<f64>(id)).is_some() {
                ui.data_mut(|d| d.remove_temp::<f64>(id));
                apply = true;
            }
            // The last bound closes the classes at the field's largest value: taking it out would
            // only bring it back. Before an open last class, any bound can go while one is left.
            let removable = if open_top { typed > 1 } else { i < last };
            if removable && ui.small_button("×").on_hover_text(tl!("Take this bound out")).clicked() {
                remove = Some(i);
            }
        });
    }
    // (After the bounds, so a bound being dragged shows here as it moves.)
    if let Some(top) = typed.checked_sub(1).and_then(|i| b.get(i)).filter(|_| open_top) {
        let n = (typed + 1).to_string();
        ui.label(crate::i18n::fmt("Class {n} more than {bound}", &[("n", &n), ("bound", &fmt_num(*top))]));
    }
    if let Some(i) = remove {
        b.remove(i);
        apply = true;
    }
    let lower = |i: usize| i.checked_sub(1).and_then(|j| b.get(j)).copied().unwrap_or(min);
    // An open class has no width to halve.
    let widest = (0..b.len())
        .filter_map(|i| Some((i, lower(i), *b.get(i)?)))
        .filter(|&(_, lo, hi)| lo > OPEN_BELOW && hi < open_above)
        .max_by(|x, y| (x.2 - x.1).total_cmp(&(y.2 - y.1)));
    if b.len() < most
        && let Some((i, lo, hi)) = widest
        && ui.button(tl!("Split the widest class")).clicked()
    {
        b.insert(i, lo.midpoint(hi));
        apply = true;
    }
    if apply && let Err(e) = apply_breaks(app, b) {
        app.session.notify(e, true);
    }
}

/// `hidden`: the opacity of a fill No Fill hides, which its swatch shows ([`hidden_fill_opacity`]).
/// Whether Shape's «Image…» was clicked, for the caller to pick the image for its layer.
fn symbol_editor(app: &mut RustGisApp, ui: &mut Ui, s: Symbol, hidden: Option<u8>, stack: Stack, g: GeometryType, t: &Tokens) -> bool {
    let mut image = false;
    egui::Frame::NONE.fill(t.pane_header).corner_radius(CornerRadius::same(8)).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(44.0, 36.0), Sense::hover());
            ui.painter().rect_filled(r, CornerRadius::same(4), t.ribbon);
            patch(ui.painter(), r.shrink(6.0), &s, g, stack);
            ui.label(egui::RichText::new(tl!("Symbol")).font(semibold(12.5)));
        });
        egui::Grid::new("symbol_grid").num_columns(2).spacing(vec2(10.0, 6.0)).show(ui, |ui| {
            if g != GeometryType::Polyline {
                // The same name as the ribbon's Drawing group gives this `layer.color` button.
                ui.label(tl!("Fill"));
                let (resp, picked) = crate::widgets::rgba_button(ui, hidden.map_or(s.fill, |a| s.fill.with_alpha(a)));
                if let Some(c) = picked {
                    crate::widgets::one_step_per_press(app, &resp);
                    let _ = app.run("layer.color", json!({"color": c.hex8()}));
                }
                ui.end_row();
            }
            ui.label(tl!(if g == GeometryType::Polyline { "Line color" } else { "Outline color" }));
            let mut c = c32(s.stroke);
            let resp = crate::widgets::color_button(ui, &mut c);
            if resp.changed() {
                crate::widgets::one_step_per_press(app, &resp);
                let key = if g == GeometryType::Polyline { "layer.color" } else { "layer.outline" };
                let _ = app.run(key, json!({"color": rgba(c).hex()}));
            }
            ui.end_row();
            let input_label = ui.label(tl!(if g == GeometryType::Polyline { "Line width" } else { "Outline width" }));
            let mut w = s.stroke_width;
            let resp = ui
                .add(egui::DragValue::new(&mut w).update_while_editing(false).range(0.0..=12.0).speed(0.05).suffix(Unit::SymbolPt.suffix()))
                .labelled_by(input_label.id);
            let resp = Unit::SymbolPt.hint(resp);
            if crate::widgets::changed(&resp) {
                crate::widgets::one_step_per_press(app, &resp);
                let _ = app.run("layer.outline", json!({"width": w}));
            }
            ui.end_row();
            if g == GeometryType::Point {
                let input_label = ui.label(tl!("Size"));
                let mut sz = s.size;
                let resp = ui
                    .add(
                        egui::DragValue::new(&mut sz)
                            .update_while_editing(false)
                            // The range `layer.marker` takes (#4207).
                            .range(rustgis_engine::map::symbology::MIN_MARKER_SIZE..=rustgis_engine::map::symbology::MAX_MARKER_SIZE)
                            .speed(0.1)
                            .suffix(Unit::SymbolPt.suffix()),
                    )
                    .labelled_by(input_label.id);
                let resp = Unit::SymbolPt.hint(resp);
                // egui adds an arrow key's step after it clamps to the range: kept in it here, so
                // a step past an end sends the end, not a size the command sets back with a notice.
                let sz = sz.clamp(rustgis_engine::map::symbology::MIN_MARKER_SIZE, rustgis_engine::map::symbology::MAX_MARKER_SIZE);
                if crate::widgets::changed(&resp) && sz != s.size {
                    crate::widgets::one_step_per_press(app, &resp);
                    let _ = app.run("layer.marker", json!({"size": sz}));
                }
                ui.end_row();
                let input_label = ui.label(tl!("Shape"));
                egui::ComboBox::from_id_salt("marker_shape")
                    .selected_text(tl!(s.marker.label()))
                    .show_ui(ui, |ui| {
                        for m in Marker::ALL {
                            if ui.selectable_label(m == s.marker, tl!(m.label())).clicked() {
                                let _ = app.run("layer.marker", json!({"shape": m.label()}));
                            }
                        }
                        let on = matches!(s.marker, Marker::Char(_));
                        if ui.selectable_label(on, tl!("Character")).clicked() && !on {
                            let _ = app.run("layer.marker", json!({"char": DEFAULT_CHAR.to_string()}));
                        }
                        image |= crate::markerpick::entry(ui, matches!(s.marker, Marker::Picture(_)));
                    })
                    .response
                    .labelled_by(input_label.id);
                ui.end_row();
                if let Marker::Char(g) = s.marker
                    && let Some((ch, font)) = char_rows(ui, "marker_char", g)
                {
                    let _ = app.run("layer.marker", json!({"char": ch.to_string(), "font": font.unwrap_or_default()}));
                }
            }
        });
    });
    image
}

/// The dash patterns the stroke editor offers, in stroke widths (dash, gap, …).
pub(crate) const DASH_PRESETS: [(&str, Option<&[f32]>); 5] = [
    ("Solid", None),
    ("Dashed", Some(&[4.0, 2.0])),
    ("Dotted", Some(&[1.0, 2.0])),
    ("Dash-dot", Some(&[4.0, 2.0, 1.0, 2.0])),
    ("Long dash", Some(&[8.0, 3.0])),
];

/// A dash pattern being typed in the stroke editor: the layer, the class (`None` for the layer's
/// own strokes) and the text.
type DashDraft = (u32, Option<ClassRef>, String);

/// The text of `draft` if it was typed for `owner`'s stroke, else `None` (the stroke's own pattern
/// shows).
fn draft_for(draft: Option<DashDraft>, owner: &(u32, Option<ClassRef>)) -> Option<String> {
    draft.filter(|(layer, class, _)| *layer == owner.0 && *class == owner.1).map(|(.., text)| text)
}

/// A dash pattern as the stroke editor shows it: `4 2`. Each length is written as it is kept, so
/// the text reads back as the same pattern.
fn dash_text(d: &Dash) -> String {
    d.steps().iter().map(|v| v.to_string()).collect::<Vec<_>>().join(" ")
}

/// The pattern the dash box sets when it loses focus: `None` unless the text was typed (focusing
/// and leaving the box is no change), Escape wasn't what ended it, and it is a pattern other than
/// `current`.
fn dash_commit(typed: bool, escaped: bool, text: &str, current: Option<Dash>) -> Option<Option<Dash>> {
    parse_dash(text).filter(|d| typed && !escaped && *d != current)
}

/// A dash pattern typed in the stroke editor: `Some(None)` for none (solid), `None` when it isn't
/// one ([`Dash::new`]). Lengths are separated by spaces, commas or semicolons.
fn parse_dash(text: &str) -> Option<Option<Dash>> {
    let parts: Vec<&str> = text.split([' ', ',', ';']).filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return Some(None);
    }
    let steps: Vec<f32> = parts.iter().map(|p| p.parse::<f32>().ok()).collect::<Option<_>>()?;
    Dash::new(&steps).map(Some)
}

/// A stroke as `layer.lineStrokes` takes it.
fn stroke_json(st: &LineStroke) -> Value {
    json!({
        "color": st.color.map(|c| c.hex8()),
        "width": st.width,
        "offset": st.offset,
        "cap": st.cap.code(),
        "join": st.join.code(),
        "level": st.level,
        "dash": st.dash.map(|d| d.steps().to_vec()),
        "markers": st.markers.map(|m| markers_json(&m)),
        "arrow": st.arrow.map(|a| arrow_json(&a)),
        "gradient": st.gradient.map(|g| json!({"from": g.from.hex8(), "to": g.to.hex8()})),
    })
}

/// A stroke's arrow as `layer.lineStrokes` takes it.
fn arrow_json(a: &LineArrow) -> Value {
    json!({
        "startWidth": a.start_width,
        "endWidth": a.end_width,
        "headLength": a.head_length,
        "headThickness": a.head_thickness,
        "heads": a.heads.code(),
        "half": a.half.code(),
        "curved": a.curved,
        "perSegment": a.per_segment,
        "outline": a.outline.map(|c| c.hex8()),
    })
}

/// `cur` with the fields `new` changes from `was` (the stroke a row was drawn from) laid over it.
fn stroke_changes(cur: LineStroke, was: LineStroke, new: LineStroke) -> LineStroke {
    fn pick<T: PartialEq>(cur: T, was: T, new: T) -> T {
        if new != was { new } else { cur }
    }
    LineStroke {
        color: pick(cur.color, was.color, new.color),
        width: pick(cur.width, was.width, new.width),
        offset: pick(cur.offset, was.offset, new.offset),
        cap: pick(cur.cap, was.cap, new.cap),
        join: pick(cur.join, was.join, new.join),
        level: pick(cur.level, was.level, new.level),
        dash: pick(cur.dash, was.dash, new.dash),
        markers: pick(cur.markers, was.markers, new.markers),
        arrow: pick(cur.arrow, was.arrow, new.arrow),
        gradient: pick(cur.gradient, was.gradient, new.gradient),
    }
}

/// The row of a stroke's gradient: on or off, and the colours the line starts and ends in. Turned
/// on, it goes from a tint of `own`, the stroke's colour, to that colour: a pale one, or a dark one
/// of a colour that is hard to see on white itself.
fn gradient_row(
    app: &mut RustGisApp,
    ui: &mut Ui,
    st: LineStroke,
    own: rustgis_engine::map::Rgba,
    set: &impl Fn(&mut RustGisApp, LineStroke),
) {
    ui.label(tl!("Gradient"));
    ui.horizontal(|ui| {
        let mut on = st.gradient.is_some();
        let tip = tl!("Changes the color along the line, by distance, from its first vertex to its last");
        if ui.checkbox(&mut on, tl!("Along the line")).on_hover_text(tip).changed() {
            let opaque = egui::Color32::from_rgb(own.r(), own.g(), own.b());
            let towards = if crate::theme::contrast(opaque, egui::Color32::WHITE) < 2.0 { 0 } else { 255 };
            let from = own.lerp(rustgis_engine::map::Rgba::new(towards, towards, towards, own.a()), 0.7);
            set(app, LineStroke { gradient: on.then_some(LineGradient { from, to: own }), ..st });
        }
        let Some(g) = st.gradient else { return };
        let mut now = g;
        for (color, tip) in [(&mut now.from, tl!("The color where the line starts")), (&mut now.to, tl!("The color where the line ends"))] {
            let (resp, picked) = crate::widgets::rgba_button(ui, *color);
            // Read out by which end it is, not as "Color" twice.
            ui.ctx().accesskit_node_builder(resp.id, |node| node.set_label(tip));
            let resp = resp.on_hover_text(tip);
            if let Some(picked) = picked {
                crate::widgets::one_step_per_press(app, &resp);
                *color = picked;
            }
        }
        if now != g {
            set(app, LineStroke { gradient: Some(now), ..st });
        }
    });
    ui.end_row();
}

/// The rows of a stroke's arrow (`a`): its widths, its head, which ends and half, curved, and
/// how often along the line, and its outline.
fn arrow_rows(app: &mut RustGisApp, ui: &mut Ui, i: usize, st: LineStroke, a: LineArrow, set: &impl Fn(&mut RustGisApp, LineStroke)) {
    use rustgis_engine::map::symbology::MAX_ARROW_SIZE;
    // Every row's change this frame, sent once at the end: two rows changed in one frame (a
    // typed width committed by a click on a checkbox) both keep theirs.
    let mut cur = a;
    // `used`: false greys the row out, said on hover (a body with a head at each end is as wide
    // at both, so the start width isn't used).
    let length = |app: &mut RustGisApp,
                  ui: &mut Ui,
                  cur: &mut LineArrow,
                  label: &str,
                  tip: &str,
                  used: bool,
                  field: fn(&mut LineArrow) -> &mut f32| {
        ui.label(label);
        let mut shown = a;
        let v = *field(&mut shown);
        let mut x = v;
        let drag = egui::DragValue::new(&mut x)
            .update_while_editing(false)
            .range(0.0..=MAX_ARROW_SIZE)
            .speed(0.05)
            .suffix(Unit::SymbolPt.suffix());
        let resp = Unit::SymbolPt
            .hint_with(ui.add_enabled(used, drag), tip)
            .on_disabled_hover_text(tl!("Not used with heads at both ends: the body is its end width throughout"));
        // A key's step lands past the range (100.05 at the top), which the command refuses.
        let x = if x.is_nan() { v } else { x.clamp(0.0, MAX_ARROW_SIZE) };
        if crate::widgets::changed(&resp) && x != v {
            crate::widgets::one_step_per_press(app, &resp);
            *field(cur) = x;
        }
        ui.end_row();
    };
    let one_head = a.heads != ArrowHeads::Both;
    length(app, ui, &mut cur, tl!("Start width"), tl!("The arrow's width at its tail"), one_head, |a| &mut a.start_width);
    length(app, ui, &mut cur, tl!("End width"), tl!("The arrow's width where it meets the head"), true, |a| &mut a.end_width);
    length(app, ui, &mut cur, tl!("Head length"), tl!("How long the head is, along the line"), true, |a| &mut a.head_length);
    length(app, ui, &mut cur, tl!("Head thickness"), tl!("How far the head reaches from the line, on each side"), true, |a| {
        &mut a.head_thickness
    });
    let input_label = ui.label(tl!("Heads"));
    egui::ComboBox::from_id_salt(("stroke_arrow_heads", i))
        .selected_text(tl!(a.heads.label()))
        .show_ui(ui, |ui| {
            for h in ArrowHeads::ALL {
                if ui.selectable_label(h == a.heads, tl!(h.label())).clicked() {
                    cur.heads = h;
                }
            }
        })
        .response
        .labelled_by(input_label.id);
    ui.end_row();
    let input_label = ui.label(tl!("Drawn"));
    egui::ComboBox::from_id_salt(("stroke_arrow_half", i))
        .selected_text(tl!(a.half.label()))
        .show_ui(ui, |ui| {
            for h in ArrowHalf::ALL {
                if ui.selectable_label(h == a.half, tl!(h.label())).clicked() {
                    cur.half = h;
                }
            }
        })
        .response
        .on_hover_text(tl!("The whole arrow, or only its half left or right of the line's direction"))
        .labelled_by(input_label.id);
    ui.end_row();
    ui.label("");
    ui.horizontal(|ui| {
        let tip = tl!("Bend the arrow along a circle through the line's vertices; otherwise it runs straight. The preview above draws it straight, on one segment");
        ui.checkbox(&mut cur.curved, tl!("Curved")).on_hover_text(tip);
        let tip = tl!("One arrow per segment (curved, per two segments); otherwise one per part of the line, from its start to its end");
        ui.checkbox(&mut cur.per_segment, tl!("Per segment")).on_hover_text(tip);
    });
    ui.end_row();
    let outline_label = ui.label(tl!("Outline"));
    ui.horizontal(|ui| {
        let mut on = a.outline.is_some();
        let resp = ui.checkbox(&mut on, "").on_hover_text(tl!("Outline the arrow, as wide as the stroke")).labelled_by(outline_label.id);
        if resp.changed() {
            cur.outline = on.then_some(rustgis_engine::map::Rgba::rgb(0, 0, 0));
        }
        if let Some(o) = a.outline {
            // Its hue kept at an opacity of 0, so turning it up again brings it back.
            let (resp, picked) = crate::widgets::rgba_button(ui, o);
            if let Some(picked) = picked.filter(|_| on) {
                crate::widgets::one_step_per_press(app, &resp);
                cur.outline = Some(picked);
            }
        }
    });
    ui.end_row();
    if cur != a {
        set(app, LineStroke { arrow: Some(cur), ..st });
    }
}

/// A stroke's markers as `layer.lineStrokes` takes them: an image with its base64, sent again
/// with every change so the stroke keeps it.
fn markers_json(m: &LineMarkers) -> Value {
    let glyph = match m.mark {
        LineMark::Marker(Marker::Char(g)) => Some(g),
        _ => None,
    };
    let image = match m.mark {
        LineMark::Marker(Marker::Picture(p)) => Some(p.base64()),
        _ => None,
    };
    json!({
        "mark": match m.mark {
            LineMark::Hash => "hash".to_string(),
            LineMark::Marker(shape) => shape.label().to_ascii_lowercase(),
        },
        "char": glyph.map(|g| g.ch.to_string()),
        "font": glyph.map(|g| g.font.as_str()),
        "image": image,
        "size": m.size,
        "at": m.at.codes(),
        "interval": m.interval,
        "offsetAlong": m.offset_along,
        "rotate": m.rotate,
        "averageAngle": m.average_angle,
        "angle": m.angle,
        "outline": m.outline.map(|c| c.hex8()),
    })
}

/// The character a marker switched to a character starts as (one the label font has).
const DEFAULT_CHAR: char = 'A';

/// A character marker's rows (`g`): its character, typed, and the installed family it is drawn
/// from. The character and family (none: the label font) when either changes.
fn char_rows(ui: &mut Ui, salt: impl std::hash::Hash + std::fmt::Debug + Copy, g: Glyph) -> Option<(char, Option<String>)> {
    let font = (!g.font.is_default()).then(|| g.font.as_str().to_string());
    let mut out = None;
    let input_label = ui.label(tl!("Character"));
    let mut text = g.ch.to_string();
    let r = ui.add(egui::TextEdit::singleline(&mut text).desired_width(48.0).char_limit(2)).labelled_by(input_label.id);
    // The character typed: the last one, so typing over the old one replaces it.
    if r.changed()
        && let Some(ch) = text.chars().rfind(|c| *c != g.ch).or_else(|| text.chars().next())
        && ch != g.ch
    {
        out = Some((ch, font.clone()));
    }
    ui.end_row();
    let input_label = ui.label(tl!("Font"));
    let picked = crate::labelpane::family_picker(ui, salt, egui::Id::unique((salt, "search")), font.as_deref());
    picked.response.labelled_by(input_label.id);
    if let Some(f) = picked.chosen {
        out = Some((g.ch, f));
    }
    ui.end_row();
    out
}

/// The places along a line the stroke editor offers for markers.
fn marker_places() -> [(&'static str, Placements); 7] {
    [
        ("At intervals", Placements::INTERVAL),
        ("At vertices", Placements::VERTICES),
        ("At inner vertices", Placements::INNER_VERTICES),
        ("At both ends", Placements::FIRST.with(Placements::LAST)),
        ("At the start", Placements::FIRST),
        ("At the end", Placements::LAST),
        ("In the middle", Placements::MIDDLE),
    ]
}

/// Sets the layer's stacked strokes, or `class`'s own.
fn set_strokes(app: &mut RustGisApp, class: Option<&ClassRef>, strokes: &[LineStroke]) {
    let (p, replaced) = strokes_params(class, strokes);
    if app.run("layer.lineStrokes", p).is_ok() {
        notify_image_replaced(app, replaced);
    }
}

/// `layer.lineStrokes`' parameters for `strokes`, the layer's or `class`'s own, with images that
/// can't be drawn sent as circles ([`drawn_marker`]), and how many were.
fn strokes_params(class: Option<&ClassRef>, strokes: &[LineStroke]) -> (Value, usize) {
    let mut replaced = 0;
    let strokes: Vec<LineStroke> = strokes
        .iter()
        .map(|st| {
            let markers = st.markers.map(|m| match m.mark {
                LineMark::Marker(shape) => {
                    let (shape, lost) = drawn_marker(shape);
                    replaced += usize::from(lost);
                    LineMarkers { mark: LineMark::Marker(shape), ..m }
                }
                LineMark::Hash => m,
            });
            LineStroke { markers, ..*st }
        })
        .collect();
    let mut p = json!({"strokes": strokes.iter().map(stroke_json).collect::<Vec<_>>()});
    match class {
        Some(ClassRef::Value(v)) => p["value"] = json!(v),
        Some(ClassRef::Index(i)) => p["index"] = json!(i),
        Some(ClassRef::Other) => p["other"] = json!(true),
        None => {}
    }
    (p, replaced)
}

/// Stroke `i`'s markers as an image, waiting for its file: the strokes as they are, the layer's
/// (`layer`) or `class`'s own, for `layer.lineStrokes`.
pub(crate) fn stroke_image(layer: u32, class: Option<&ClassRef>, strokes: &[LineStroke], i: usize) -> crate::MarkerImage {
    let mut strokes = strokes.to_vec();
    // The mark the image replaces isn't counted as an image replaced by a circle.
    if let Some(m) = strokes.get_mut(i).and_then(|st| st.markers.as_mut()) {
        m.mark = LineMark::Marker(Marker::Circle);
    }
    let (p, replaced) = strokes_params(class, &strokes);
    crate::MarkerImage::in_list("layer.lineStrokes", p, layer, "strokes", i, replaced)
}

/// A marker as an editor sends it back: an image that can't be drawn (one a file gave that wasn't
/// kept, that doesn't decode or that has too many pixels) becomes the circle it is drawn as, which
/// the command takes where it refuses the image. One drawn as a circle only for what the run has
/// spent is sent as it is, to draw after a restart. Whether it was replaced.
pub(crate) fn drawn_marker(m: Marker) -> (Marker, bool) {
    let lost = |p| rustgis_engine::render::picture_marker_kept_refusal(p).is_some();
    match m {
        Marker::Picture(p) if lost(p) => (Marker::Circle, true),
        m => (m, false),
    }
}

/// Says how many images an editor couldn't draw and replaced with circles ([`drawn_marker`]) on
/// the active layer, which the editors set; nothing when there were none.
pub(crate) fn notify_image_replaced(app: &mut RustGisApp, count: usize) {
    if count == 0 {
        return;
    }
    let layer = app.session.active_layer.and_then(|id| app.session.map().layer(id)).map(|l| l.name.clone()).unwrap_or_default();
    let text = crate::i18n::fmt(
        "Image markers that can't be drawn were replaced by the circles they showed as: {count} on \"{layer}\"",
        &[("count", &count.to_string()), ("layer", &layer)],
    );
    app.session.notify(text, false);
}

/// Legend rows as the panes show them: a Graduated Colors class open at an end, which the
/// renderer names in English for layouts and exports, is named in the interface language. The
/// rows can be a part of the classes, so they are matched by label: not where a label set by hand
/// reads the same.
fn interface_legend(r: &Renderer, mut rows: Vec<LegendEntry>) -> Vec<LegendEntry> {
    let Renderer::Graduated { breaks, min, class_labels, .. } = r else { return rows };
    let mut lo = rustgis_engine::map::symbology::graduated_low(breaks, *min);
    let mut open = Vec::new();
    for (i, &hi) in breaks.iter().enumerate() {
        if class_labels.contains_key(&i) {
            lo = hi;
            continue;
        }
        let said = match (lo <= OPEN_BELOW, hi >= OPEN_ABOVE) {
            (true, true) => Some(tl!("every value").to_string()),
            (true, false) => Some(crate::i18n::fmt("up to {bound}", &[("bound", &fmt_num(hi))])),
            (false, true) => Some(crate::i18n::fmt("more than {bound}", &[("bound", &fmt_num(lo))])),
            (false, false) => None,
        };
        let english = range_label(lo, hi);
        if let Some(said) = said
            && !class_labels.values().any(|own| *own == english)
        {
            open.push((english, said));
        }
        lo = hi;
    }
    for row in &mut rows {
        if let Some((_, said)) = open.iter().find(|(english, _)| *english == row.label) {
            row.label = said.clone();
        }
    }
    rows
}

/// The classes a line layer's strokes can be set for, with their legend labels and symbols.
pub(crate) fn stroke_classes(r: &Renderer) -> Vec<(ClassRef, String, Symbol)> {
    match r {
        Renderer::Unique { classes, other, class_labels, other_label, .. } => {
            // A value listed twice is drawn with its first class, as the legend shows it.
            let mut seen = std::collections::HashSet::new();
            classes
                .iter()
                .filter(|(k, _)| seen.insert(k.as_str()))
                .map(|(k, s)| (ClassRef::Value(k.clone()), class_labels.get(k).cloned().unwrap_or_else(|| k.clone()), *s))
                .chain(std::iter::once((ClassRef::Other, other_label.clone().unwrap_or_else(|| tl!(OTHER_VALUES).to_string()), *other)))
                .collect()
        }
        Renderer::Graduated { symbols, .. } => {
            let legend = interface_legend(r, r.legend());
            symbols
                .iter()
                .enumerate()
                .map(|(i, s)| (ClassRef::Index(i), legend.get(i).map(|e| e.label.clone()).unwrap_or_else(|| i.to_string()), *s))
                .collect()
        }
        Renderer::Single(_) | Renderer::Proportional { .. } => Vec::new(),
    }
}

/// A stroke's markers along the editor's preview line, from `x.0` to `x.1` at `y`, scaled by `k`:
/// markers in their shapes and turned by their angles ([`paint_marker`]) with their outlines `w`
/// wide, as on the map, hash marks as ticks (at least half a point). A sketch, not the map's
/// drawing: inner placements are marked at the middle.
fn marker_preview(p: &egui::Painter, m: &LineMarkers, x: (f32, f32), y: f32, k: f32, c: egui::Color32, w: f32) {
    let mut xs = Vec::new();
    if m.at.has(Placements::INTERVAL) {
        let step = (m.interval * k).max(4.0);
        let mut at = x.0 + (m.offset_along * k).rem_euclid(step);
        while at <= x.1 && xs.len() < 256 {
            xs.push(at);
            at += step;
        }
    }
    if m.at.has(Placements::VERTICES) || m.at.has(Placements::FIRST) {
        xs.push(x.0);
    }
    if m.at.has(Placements::VERTICES) || m.at.has(Placements::LAST) {
        xs.push(x.1);
    }
    if m.at.has(Placements::MIDDLE) || m.at.has(Placements::INNER_VERTICES) || m.at.has(Placements::SEGMENT_MIDDLES) {
        xs.push((x.0 + x.1) / 2.0);
    }
    let half = (m.size * k).max(1.0) / 2.0;
    // (An outline the map draws: a colour to show and a width.)
    let outline = m.outline.filter(|o| o.a() > 0 && w > 0.0).map(|o| Stroke::new(w.max(0.5), c32(o)));
    for at in xs {
        match m.mark {
            LineMark::Hash => {
                let (sin, cos) = m.angle.to_radians().sin_cos();
                let (dx, dy) = (half * sin, half * cos);
                p.line_segment([pos2(at - dx, y + dy), pos2(at + dx, y - dy)], Stroke::new(w.max(0.5), c));
            }
            // Turned by its angle, as along a line running east or at a point the map turns it.
            LineMark::Marker(mark) => paint_marker(p, pos2(at, y), mark, 2.0 * half, m.angle, (c, outline), (2.0 * half).max(6.0)),
        }
    }
}

/// The stroke editor's rows for a stroke of markers or hash marks (`st`, its markers `m`): the
/// shape, its size, where it goes and how far apart, and whether it turns with the line. Whether
/// Shape's «Image…» was clicked, for the caller to pick the image for that stroke.
fn marker_rows(
    app: &mut RustGisApp,
    ui: &mut Ui,
    i: usize,
    st: LineStroke,
    m: LineMarkers,
    points: bool,
    set: &impl Fn(&mut RustGisApp, LineStroke),
) -> bool {
    let mut image = false;
    let with = |m: LineMarkers| LineStroke { markers: Some(m), ..st };
    if let LineMark::Marker(shape) = m.mark {
        let input_label = ui.label(tl!("Shape"));
        egui::ComboBox::from_id_salt(("stroke_marker_shape", i))
            .selected_text(tl!(shape.label()))
            .show_ui(ui, |ui| {
                for s in Marker::ALL {
                    if ui.selectable_label(s == shape, tl!(s.label())).clicked() {
                        set(app, with(LineMarkers { mark: LineMark::Marker(s), ..m }));
                    }
                }
                let on = matches!(shape, Marker::Char(_));
                if ui.selectable_label(on, tl!("Character")).clicked() && !on {
                    set(app, with(LineMarkers { mark: LineMark::Marker(Marker::Char(Glyph::new(DEFAULT_CHAR, ""))), ..m }));
                }
                image |= crate::markerpick::entry(ui, matches!(shape, Marker::Picture(_)));
            })
            .response
            .labelled_by(input_label.id);
        ui.end_row();
        if let Marker::Char(g) = shape
            && let Some((ch, font)) = char_rows(ui, ("stroke_marker_char", i), g)
        {
            let mark = LineMark::Marker(Marker::Char(Glyph::new(ch, font.as_deref().unwrap_or_default())));
            set(app, with(LineMarkers { mark, ..m }));
        }
    }
    let input_label = ui.label(if m.mark == LineMark::Hash { tl!("Length") } else { tl!("Size") });
    let mut size = m.size;
    let resp = ui
        .add(
            egui::DragValue::new(&mut size)
                .update_while_editing(false)
                .range(0.0..=MAX_LINE_MARKER_SIZE)
                .speed(0.1)
                .suffix(Unit::SymbolPt.suffix()),
        )
        .labelled_by(input_label.id);
    let resp = Unit::SymbolPt.hint(resp);
    if crate::widgets::changed(&resp) {
        crate::widgets::one_step_per_press(app, &resp);
        set(app, with(LineMarkers { size, ..m }));
    }
    ui.end_row();
    // A point's mark sits at the point, shifted right (and down, by the stroke's offset).
    if points {
        let input_label = ui.label(tl!("Offset right"));
        let mut along = m.offset_along;
        let drag = egui::DragValue::new(&mut along)
            .update_while_editing(false)
            .range(-MAX_STROKE_OFFSET..=MAX_STROKE_OFFSET)
            .speed(0.05)
            .suffix(Unit::SymbolPt.suffix());
        let resp = Unit::SymbolPt
            .hint_with(ui.add(drag), tl!("Shifts the mark right of the point (left when negative)"))
            .labelled_by(input_label.id);
        if crate::widgets::changed(&resp) {
            crate::widgets::one_step_per_press(app, &resp);
            set(app, with(LineMarkers { offset_along: along, ..m }));
        }
        ui.end_row();
    } else {
        let input_label = ui.label(tl!("Place"));
        let places = marker_places();
        let shown =
            places.iter().find(|(_, p)| *p == m.at).map_or_else(|| tl!("Several places").to_string(), |(label, _)| tl!(label).to_string());
        egui::ComboBox::from_id_salt(("stroke_marker_place", i))
            .selected_text(shown)
            .show_ui(ui, |ui| {
                for (label, p) in places {
                    if ui.selectable_label(p == m.at, tl!(label)).clicked() {
                        set(app, with(LineMarkers { at: p, ..m }));
                    }
                }
            })
            .response
            .labelled_by(input_label.id);
        ui.end_row();
        if m.at.has(Placements::INTERVAL) {
            let input_label = ui.label(tl!("Interval"));
            let mut interval = m.interval;
            let drag = egui::DragValue::new(&mut interval)
                .update_while_editing(false)
                .range(MIN_MARKER_INTERVAL..=MAX_MARKER_INTERVAL)
                .speed(0.2)
                .suffix(Unit::SymbolPt.suffix());
            let resp =
                Unit::SymbolPt.hint_with(ui.add(drag), tl!("The distance between two marks along the line")).labelled_by(input_label.id);
            if crate::widgets::changed(&resp) {
                crate::widgets::one_step_per_press(app, &resp);
                set(app, with(LineMarkers { interval, ..m }));
            }
            ui.end_row();
        }
    }
    ui.label(tl!("Angle"));
    ui.horizontal(|ui| {
        let mut angle = m.angle;
        let drag = egui::DragValue::new(&mut angle).update_while_editing(false).range(0.0..=359.9).speed(1.0).suffix("°");
        let tip = if m.mark == LineMark::Hash { tl!("0° crosses the line square") } else { tl!("Turned further, clockwise") };
        let resp = ui.add(drag).on_hover_text(tip);
        if crate::widgets::changed(&resp) {
            crate::widgets::one_step_per_press(app, &resp);
            set(app, with(LineMarkers { angle, ..m }));
        }
        let mut rotate = m.rotate;
        let (label, tip) = if points {
            (tl!("With the field"), tl!("Turn the mark by the layer's rotation field, its offset with it"))
        } else {
            (tl!("With the line"), tl!("Turn each mark with the line's direction"))
        };
        if ui.checkbox(&mut rotate, label).on_hover_text(tip).changed() {
            set(app, with(LineMarkers { rotate, ..m }));
        }
    });
    ui.end_row();
    image
}

/// A point symbol's marker as a mark (the first of a point layer's marks): its shape, size, fill and
/// outline, taking its colours from the symbol.
fn symbol_mark(s: &Symbol) -> LineStroke {
    let outline = (s.stroke_width > 0.0 && s.stroke.a() > 0).then_some(s.stroke);
    let m = LineMarkers { mark: LineMark::Marker(s.marker), size: s.size, outline, at: Placements::FIRST, ..LineMarkers::default() };
    LineStroke { markers: Some(m), ..LineStroke::default() }
}

/// How far `marker` drawn 1 point in size reaches from its middle when turned `angle` degrees:
/// a shape to its farthest corner, however it's turned (a star's points past its half size); a
/// character or picture, which fills a square of its size, to that square's corner when it is
/// turned off its axes; a circle half its size.
fn marker_reach(marker: Marker, angle: f32) -> f32 {
    match marker {
        Marker::Square | Marker::Triangle | Marker::Diamond | Marker::Star => {
            rustgis_engine::render::marker_outline(marker, 0.0, 0.0, 0.5).iter().map(|(x, y)| x.hypot(*y)).fold(0.5, f32::max)
        }
        Marker::Char(_) | Marker::Picture(_) if angle.rem_euclid(90.0) != 0.0 => std::f32::consts::FRAC_1_SQRT_2,
        _ => 0.5,
    }
}

/// The width of the outline a plain point symbol `s`'s patch draws: its stroke's, at most 2
/// points, or none without a colour.
fn plain_outline(s: &Symbol) -> f32 {
    if s.stroke.a() > 0 { s.stroke_width.clamp(0.0, 2.0) } else { 0.0 }
}

/// How far `marker` drawn 1 point in size and not turned reaches above or below its middle: a
/// shape to its highest or lowest corner (a star's top point past its half size), anything
/// else half its size.
fn upright_reach(marker: Marker) -> f32 {
    match marker {
        Marker::Square | Marker::Triangle | Marker::Diamond | Marker::Star => {
            rustgis_engine::render::marker_outline(marker, 0.0, 0.0, 0.5).iter().map(|(_, y)| y.abs()).fold(0.0, f32::max)
        }
        _ => 0.5,
    }
}

/// How far stroke `st`'s marker reaches from its middle, in points, as it's turned
/// ([`marker_reach`]), and half its outline's width when it draws one (the stroke's width, else
/// `base`'s).
fn mark_reach(st: &LineStroke, m: &LineMarkers, base: &Symbol) -> f32 {
    let outline = if m.outline.is_some_and(|o| o.a() > 0) { st.resolve(base).1.max(0.0) } else { 0.0 };
    let reach = match m.mark {
        LineMark::Marker(marker) => marker_reach(marker, m.angle),
        LineMark::Hash => 0.5,
    };
    m.size * reach + outline / 2.0
}

/// How far a point's marks reach from it, in points (at least 1): their offsets and
/// [`mark_reach`]es.
fn marks_reach(marks: &[LineStroke], base: &Symbol) -> f32 {
    marks.iter().filter_map(|st| st.markers.map(|m| m.offset_along.hypot(st.offset) + mark_reach(st, &m, base))).fold(1.0_f32, f32::max)
}

/// A point layer's `marks` round `centre`, bottom first, scaled by `k`, shifted as they are on the
/// map (their offsets turned with their angles). In `levels`, a mark shows over the lower levels'
/// (ties keep their stack order), as the map has it.
fn marks_preview(p: &egui::Painter, centre: egui::Pos2, marks: &[LineStroke], base: &Symbol, k: f32, levels: bool) {
    let mut order: Vec<usize> = (0..marks.len()).collect();
    if levels {
        order.sort_by_key(|&i| marks[i].level_at(i));
    }
    for st in order.into_iter().map(|i| &marks[i]) {
        let Some(m) = st.markers else { continue };
        let (c, w) = st.resolve(base);
        // A mark of no colour of its own takes the symbol's fill.
        let c = if st.color.is_none() { base.fill } else { c };
        let (sin, cos) = m.angle.to_radians().sin_cos();
        let (ox, oy) = (m.offset_along * k, st.offset * k);
        let at = centre + vec2(ox * cos - oy * sin, ox * sin + oy * cos);
        let one = LineMarkers { at: Placements::FIRST, ..m };
        marker_preview(p, &one, (at.x, at.x), at.y, k, c32(c), w * k);
    }
}

/// How far a line's stacked `strokes` reach either side of it, in points (at least 1): their
/// offsets and half widths (a marker's [`mark_reach`]).
fn strokes_reach(strokes: &[LineStroke], base: &Symbol) -> f32 {
    let reach = |st: &LineStroke| {
        // An arrow's widest, and its outline past it (a stroke wide, for its mitred corners).
        let outline = |a: &LineArrow| if a.outline.is_some_and(|o| o.a() > 0) { st.resolve(base).1.max(0.0) } else { 0.0 };
        let arrow = st.arrow.map_or(0.0, |a| a.head_thickness.max(a.start_width / 2.0).max(a.end_width / 2.0) + outline(&a));
        (st.resolve(base).1 / 2.0).max(st.markers.map_or(0.0, |m| mark_reach(st, &m, base))).max(arrow)
    };
    strokes.iter().map(|st| st.offset.abs() + reach(st)).fold(1.0_f32, f32::max)
}

/// A line's stacked `strokes` along a straight line from `x.0` to `x.1` at `y`, bottom first,
/// scaled by `k`: a positive offset shows below it. In `levels`, a stroke shows over the lower
/// levels' (ties keep their stack order), as the map has it.
fn strokes_preview(p: &egui::Painter, (x0, x1): (f32, f32), y: f32, strokes: &[LineStroke], base: &Symbol, levels: bool, k: f32) {
    let mut ordered: Vec<(u8, LineStroke)> =
        strokes.iter().enumerate().map(|(i, st)| (if levels { st.level_at(i) } else { 0 }, *st)).collect();
    ordered.sort_by_key(|(level, _)| *level);
    let cap_pad = |st: &LineStroke, w: f32| if st.cap == LineCap::Butt { 0.0 } else { w / 2.0 };
    for (_, st) in &ordered {
        let (c, w) = st.resolve(base);
        let y = y + st.offset * k;
        if let Some(a) = &st.arrow {
            arrow_preview(p, a, (x0, x1), y, k, c32(c), a.outline.filter(|_| w > 0.0).map(|o| Stroke::new((w * k).max(0.5), c32(o))));
            // Markers too are drawn over it, as on the map.
            if st.markers.is_none() {
                continue;
            }
        }
        if let Some(m) = &st.markers {
            // (Along a line, as on the map, hash marks of no width aren't drawn.)
            if !matches!(m.mark, LineMark::Hash) || w > 0.0 {
                marker_preview(p, m, (x0, x1), y, k, c32(c), w * k);
            }
            continue;
        }
        // A line of no width isn't drawn on the map; one under half a point shows at half.
        if w.is_nan() || w <= 0.0 {
            continue;
        }
        let w = (w * k).max(0.5);
        let pad = cap_pad(st, w);
        // A gradient runs over the whole preview, as it runs over the whole line on the map.
        let fade = st.fade().filter(|g| g.from != g.to);
        let ink = move |x: f32| c32(fade.map_or(c, |g| g.from.lerp(g.to, f64::from((x - x0) / (x1 - x0).max(1.0)))));
        // The dashes along the preview, scaled as the strokes are. Solid when the map draws the
        // pattern solid: under a pixel a round on this screen, at the pattern's own size.
        let steps: Vec<f32> = st.dash.map(|d| d.even_steps().iter().map(|v| v * k).collect()).unwrap_or_default();
        let mut runs = Vec::new();
        if st.dash.is_some_and(|d| d.period() * p.ctx().pixels_per_point() >= 1.0) && steps.iter().sum::<f32>() > 0.0 {
            let (mut x, mut on) = (x0, true);
            for step in steps.iter().cycle().take(4096) {
                if x >= x1 {
                    break;
                }
                let end = (x + step).min(x1);
                if on {
                    runs.push((x, end));
                }
                (x, on) = (end, !on);
            }
        } else {
            runs.push((x0, x1));
        }
        let mut y = y;
        if fade.is_some() {
            // On the pixels egui puts a plain segment on, so a thin line is as sharp.
            Stroke::new(w, c32(c)).round_center_to_pixel(p.ctx().pixels_per_point(), &mut y);
        }
        for (from, to) in runs {
            if st.cap == LineCap::Round {
                p.circle_filled(pos2(from, y), w / 2.0, ink(from));
                p.circle_filled(pos2(to, y), w / 2.0, ink(to));
            }
            let (a, b) = if st.cap == LineCap::Square { (from - pad, to + pad) } else { (from, to) };
            if fade.is_none() {
                p.line_segment([pos2(a, y), pos2(b, y)], Stroke::new(w, c32(c)));
            } else {
                // A point at least every 4 points: between two, egui blends the colours, which
                // isn't the map's blend where their opacities differ.
                let n = ((b - a) / 4.0).ceil().clamp(1.0, 65_536.0) as usize;
                let at = (0..=n).map(|i| pos2(a + (b - a) * i as f32 / n as f32, y)).collect();
                p.add(egui::Shape::line(at, egui::epaint::PathStroke::new_uv(w, move |_, at| ink(at.x))));
            }
        }
    }
}

/// A stroke's arrow along the preview's straight line from `x.0` to `x.1` at `y`, scaled by `k`: its
/// body and head(s) as the map draws a straight arrow: filled a convex part at a time, outlined
/// once round the whole, as the map outlines it.
fn arrow_preview(p: &egui::Painter, a: &LineArrow, (x0, x1): (f32, f32), y: f32, k: f32, fill: egui::Color32, outline: Option<Stroke>) {
    let (sw, w, hl, ht) = (a.start_width * k / 2.0, a.end_width * k / 2.0, (a.head_length * k).min((x1 - x0) / 2.0), a.head_thickness * k);
    // Right of the direction is down on the screen; a half keeps its side and the line.
    let (up, down) = match a.half {
        ArrowHalf::Whole => (1.0, 1.0),
        ArrowHalf::Right => (0.0, 1.0),
        ArrowHalf::Left => (1.0, 0.0),
    };
    let quad = |xa: f32, ha: f32, xb: f32, hb: f32| {
        vec![pos2(xa, y - ha * up), pos2(xb, y - hb * up), pos2(xb, y + hb * down), pos2(xa, y + ha * down)]
    };
    let head = |base: f32, tip: f32| vec![pos2(base, y - ht * up), pos2(tip, y), pos2(base, y + ht * down)];
    let parts = match a.heads {
        ArrowHeads::End => vec![quad(x0, sw, x1 - hl, w), head(x1 - hl, x1)],
        ArrowHeads::Start => vec![head(x0 + hl, x0), quad(x0 + hl, w, x1, sw)],
        ArrowHeads::Both => vec![head(x0 + hl, x0), quad(x0 + hl, w, x1 - hl, w), head(x1 - hl, x1)],
    };
    for pts in parts {
        p.add(egui::Shape::convex_polygon(pts, fill, Stroke::NONE));
    }
    let Some(outline) = outline else { return };
    // Round the whole: the upper side from the tail (or the start's tip) to the end's tip, the
    // lower side back.
    let (top, bottom) = (|h: f32| y - h * up, |h: f32| y + h * down);
    let ring = match a.heads {
        ArrowHeads::End => vec![
            pos2(x0, top(sw)),
            pos2(x1 - hl, top(w)),
            pos2(x1 - hl, top(ht)),
            pos2(x1, y),
            pos2(x1 - hl, bottom(ht)),
            pos2(x1 - hl, bottom(w)),
            pos2(x0, bottom(sw)),
        ],
        ArrowHeads::Start => vec![
            pos2(x0, y),
            pos2(x0 + hl, top(ht)),
            pos2(x0 + hl, top(w)),
            pos2(x1, top(sw)),
            pos2(x1, bottom(sw)),
            pos2(x0 + hl, bottom(w)),
            pos2(x0 + hl, bottom(ht)),
        ],
        ArrowHeads::Both => vec![
            pos2(x0, y),
            pos2(x0 + hl, top(ht)),
            pos2(x0 + hl, top(w)),
            pos2(x1 - hl, top(w)),
            pos2(x1 - hl, top(ht)),
            pos2(x1, y),
            pos2(x1 - hl, bottom(ht)),
            pos2(x1 - hl, bottom(w)),
            pos2(x0 + hl, bottom(w)),
            pos2(x0 + hl, bottom(ht)),
        ],
    };
    p.add(egui::Shape::closed_line(ring, outline));
}

/// The field a point layer's markers turn by (`layer.markerRotation`): none, or one of its number
/// fields, its angles clockwise or counterclockwise.
fn marker_rotation_row(app: &mut RustGisApp, ui: &mut Ui, l: &rustgis_engine::map::Layer) {
    let cur = l.marker_rotation.as_ref();
    ui.horizontal(|ui| {
        let input_label = ui.label(tl!("Rotation"));
        let shown = cur.map_or_else(|| tl!("None").to_string(), |r| r.field.clone());
        egui::ComboBox::from_id_salt(("marker_rotation", l.id))
            .selected_text(shown)
            .show_ui(ui, |ui| {
                if ui.selectable_label(cur.is_none(), tl!("None")).clicked() && cur.is_some() {
                    let _ = app.run("layer.markerRotation", json!({"field": null}));
                }
                for f in l.dataset.fields.iter().filter(|f| f.ty.is_numeric()) {
                    let on = cur.is_some_and(|r| r.field == f.name);
                    if ui.selectable_label(on, &f.name).clicked() && !on {
                        let ccw = cur.is_some_and(|r| r.counterclockwise);
                        let _ = app.run("layer.markerRotation", json!({"field": f.name, "counterclockwise": ccw}));
                    }
                }
            })
            .response
            .on_hover_text(tl!("Turn each point's marker by the angle in a field, in degrees"))
            .labelled_by(input_label.id);
        if let Some(r) = cur {
            let mut ccw = r.counterclockwise;
            if ui
                .checkbox(&mut ccw, tl!("Counterclockwise"))
                .on_hover_text(tl!("The angles run counterclockwise, as in mathematics"))
                .changed()
            {
                let _ = app.run("layer.markerRotation", json!({"field": r.field, "counterclockwise": ccw}));
            }
        }
    });
}

/// A line layer's width rows as its legend has them: drawn as its first class is, with that
/// class's own stroke stack where it has one, without the colour classes (edited above them).
fn width_sample_rows(l: &rustgis_engine::map::Layer) -> Vec<rustgis_engine::map::symbology::LegendEntry> {
    let mut rows = l.with_size_legend(l.renderer.legend());
    rows.retain(|e| e.sized);
    rows
}

/// A line layer's width rows (#3684) under its Width by controls: the legend's smallest, middle
/// and largest value at their widths, as the Layers pane and a layout's legend draw them, so the
/// widths set show where they are set. Nothing while no mapping draws (none set, its field gone,
/// or a Width expression over it).
fn width_samples(ui: &mut Ui, l: &rustgis_engine::map::Layer, t: &Tokens) {
    let rows = width_sample_rows(l);
    if rows.is_empty() {
        return;
    }
    let k = size_rows_scale(l, &rows);
    ui.label(egui::RichText::new(tl!("In the legend")).size(11.0).color(t.text_dim));
    for e in &rows {
        let (r, response) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &e.label));
        let pr = Rect::from_center_size(pos2(r.min.x + 12.0, r.center().y), vec2(18.0, 14.0));
        beneath_patch(ui.painter(), pr, &e.symbol, l, Some(k));
        patch_sized(ui.painter(), pr, &e.symbol, l.geometry_type(), Some(k), Stack::of(l, &e.strokes, &e.fills));
        ui.painter().text(pos2(r.min.x + 28.0, r.center().y), Align2::LEFT_CENTER, &e.label, regular(11.5), t.text);
    }
}

/// Proportional Symbols' values and the marker sizes they stand for (#3387), set by
/// `layer.sizeBy`. A value or size dragged past the other end isn't sent: the row keeps its last.
fn proportional_size_rows(app: &mut RustGisApp, ui: &mut Ui, id: u32, values: [f64; 2], sizes: [f32; 2]) {
    let ([mut lo, mut hi], [mut small, mut large]) = (values, sizes);
    let set = |app: &mut RustGisApp, resp: &egui::Response, ok: bool, p: Value| {
        if ok && crate::widgets::changed(resp) {
            crate::widgets::one_step_per_press(app, resp);
            let mut params = json!({"layer": id});
            if let (Some(params), Some(p)) = (params.as_object_mut(), p.as_object()) {
                params.extend(p.clone());
            }
            let _ = app.run("layer.sizeBy", params);
        }
    };
    // A drag across the pane's width moves a value by about the range.
    let speed = ((hi - lo).abs() / 200.0).max(0.1);
    ui.horizontal(|ui| {
        let input_label = ui.label(tl!("Values"));
        let resp = ui.add(egui::DragValue::new(&mut lo).update_while_editing(false).speed(speed)).labelled_by(input_label.id);
        set(app, &resp, lo < hi, json!({"min": lo}));
        ui.label(tl!("to"));
        let resp = ui.add(egui::DragValue::new(&mut hi).update_while_editing(false).speed(speed)).labelled_by(input_label.id);
        set(app, &resp, lo < hi, json!({"max": hi}));
    })
    .response
    .on_hover_text(tl!("The values drawn smallest and largest: give two maps the same ones to share a scale"));
    ui.horizontal(|ui| {
        let most = rustgis_engine::map::symbol_by::MAX_SIZE;
        let input_label = ui.label(tl!("Sizes"));
        let resp = ui.add(pt_size(&mut small, most)).labelled_by(input_label.id);
        let resp = Unit::SymbolPt.hint(resp);
        set(app, &resp, small < large, json!({"minSize": small}));
        ui.label(tl!("to"));
        let resp = ui.add(pt_size(&mut large, most)).labelled_by(input_label.id);
        let resp = Unit::SymbolPt.hint(resp);
        set(app, &resp, small < large, json!({"maxSize": large}));
    });
}

/// The values a legend of sizes draws (#3388), typed as a list and set by `layer.sizeBy`; blank, the
/// legend draws the smallest, middle and largest. What is typed is kept until it is applied, with
/// the values it started from: it goes stale when those change, and belongs to one field of one
/// layer, in the map and the project it was typed in.
fn legend_values_row(app: &mut RustGisApp, ui: &mut Ui, id: u32, field: &str, values: &[f64], t: &Tokens) {
    let text = values.iter().map(f64::to_string).collect::<Vec<_>>().join(", ");
    let key = ui.scope_id().with(("legend_values", app.session.opened, app.session.project.active_map, id, field));
    let pending = ui.data(|d| d.get_temp::<(String, String, bool)>(key)).filter(|(base, _, _)| *base == text);
    let (mut edit, bad) = pending.map_or((text.clone(), false), |(_, edit, bad)| (edit, bad));
    let r = ui
        .horizontal(|ui| {
            let input_label = ui.label(tl!("Legend values"));
            ui.add(
                egui::TextEdit::singleline(&mut edit)
                    .hint_text(tl!("Smallest, middle, largest"))
                    .desired_width((ui.available_width() - 4.0).max(40.0)),
            )
            .labelled_by(input_label.id)
            .on_hover_text(tl!(
                "The values the legend draws, up to six: round ones are easier to compare. Blank: the smallest, middle and largest."
            ))
        })
        .inner;
    if r.lost_focus() && edit != text {
        let typed = parse_numbers(&edit);
        let ok = typed.is_some_and(|v| app.run("layer.sizeBy", json!({"layer": id, "field": field, "legendValues": v})).is_ok());
        ui.data_mut(|d| {
            if ok {
                d.remove::<(String, String, bool)>(key);
            } else {
                d.insert_temp(key, (text, edit, true));
            }
        });
    } else if r.changed() {
        ui.data_mut(|d| d.insert_temp(key, (text, edit, false)));
    }
    if bad {
        ui.label(egui::RichText::new(tl!("Type up to six numbers, like 1000, 5000, 10000")).size(11.5).color(t.red));
    }
}

/// Numbers typed with a semicolon, or a comma and a space, between them; `None` when one doesn't
/// read. A comma or a space alone may group a number's digits (1,250,500) or be its decimal mark
/// (0,5), so neither parts two numbers.
fn parse_numbers(text: &str) -> Option<Vec<f64>> {
    let number = |p: &str| p.parse().ok().filter(|v: &f64| v.is_finite());
    text.split(';').flat_map(|t| t.trim_end_matches(',').split(", ")).map(str::trim).filter(|p| !p.is_empty()).map(number).collect()
}

/// A marker size in points, from 0 to `most`.
fn pt_size(v: &mut f32, most: f32) -> egui::DragValue<'_> {
    egui::DragValue::new(v).update_while_editing(false).range(0.0..=most).speed(0.5).suffix(Unit::SymbolPt.suffix())
}

/// Draft state for the Size-by / Width-by picker, with an optional cancellable background range
/// scan so the Values fields populate with the chosen field's actual min/max instead of staying
/// at 0-100 (#2643).
#[derive(Clone)]
struct SizeByDraft {
    base: Option<rustgis_engine::map::symbol_by::SizeBy>,
    by: rustgis_engine::map::symbol_by::SizeBy,
    /// Weak allocation key of the layer's features when this draft's scan started, so an edit to
    /// the layer invalidates stale scan results without holding a strong `Arc` copy.
    rows: std::sync::Weak<rustgis_engine::data::Table>,
    /// True once the user has typed or dragged either endpoint manually.
    touched: bool,
    scan: Option<std::sync::Arc<std::sync::Mutex<Option<Option<(f64, f64)>>>>>,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

impl SizeByDraft {
    fn cancel_scan(&mut self) {
        if let Some(flag) = self.cancel.take() {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.scan = None;
    }
}

#[cfg(not(target_arch = "wasm32"))]
const SIZE_BY_PARALLEL_MIN_ROWS: usize = 65_536;

fn scan_numeric_chunk(column: &rustgis_engine::data::ColumnSnapshot, chunk: usize) -> (f64, f64) {
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    column.for_each_in_chunk(chunk, |_, v| {
        if let Some(v) = v.as_f64().filter(|v| v.is_finite()) {
            // Normalize -0.0 to +0.0 so min/max reduction across parallel chunks matches serial
            // output bit for bit regardless of chunk completion order.
            let v = if v == 0.0 { 0.0 } else { v };
            lo = lo.min(v);
            hi = hi.max(v);
        }
        true
    });
    (lo, hi)
}

fn scan_numeric_range_with_threads(
    column: &rustgis_engine::data::ColumnSnapshot,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    threads: usize,
) -> Option<(f64, f64)> {
    use std::sync::atomic::Ordering;
    let chunks = column.chunk_count();
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut cancelled = false;
    #[cfg(not(target_arch = "wasm32"))]
    let worker_count = if column.len() >= SIZE_BY_PARALLEL_MIN_ROWS && chunks > 1 { threads.min(chunks).max(1) } else { 1 };
    #[cfg(target_arch = "wasm32")]
    let worker_count = {
        let _ = threads;
        1usize
    };
    if worker_count <= 1 {
        for chunk in 0..chunks {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                cancelled = true;
                break;
            }
            let (c_lo, c_hi) = scan_numeric_chunk(column, chunk);
            lo = lo.min(c_lo);
            hi = hi.max(c_hi);
        }
    } else {
        #[cfg(not(target_arch = "wasm32"))]
        {
            use std::sync::atomic::{AtomicBool, AtomicUsize};
            let next = AtomicUsize::new(0);
            let stopped = AtomicBool::new(false);
            let run_worker = || -> (f64, f64) {
                let (mut w_lo, mut w_hi) = (f64::INFINITY, f64::NEG_INFINITY);
                loop {
                    if stopped.load(Ordering::Relaxed) || cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                        stopped.store(true, Ordering::Relaxed);
                        break;
                    }
                    let chunk = next.fetch_add(1, Ordering::Relaxed);
                    if chunk >= chunks {
                        break;
                    }
                    let (c_lo, c_hi) = scan_numeric_chunk(column, chunk);
                    w_lo = w_lo.min(c_lo);
                    w_hi = w_hi.max(c_hi);
                }
                (w_lo, w_hi)
            };
            let mut partials = Vec::with_capacity(worker_count);
            std::thread::scope(|scope| {
                let handles: Vec<_> = (1..worker_count)
                    .filter_map(|_| std::thread::Builder::new().name("size-by-chunk".into()).spawn_scoped(scope, run_worker).ok())
                    .collect();
                partials.push(run_worker());
                for h in handles {
                    match h.join() {
                        Ok(part) => partials.push(part),
                        // A panicked worker took its chunks' range with it: end the scan as
                        // incomplete rather than returning a silently too-narrow range.
                        Err(_) => stopped.store(true, Ordering::Relaxed),
                    }
                }
            });
            cancelled = stopped.load(Ordering::Relaxed) || cancel.is_some_and(|c| c.load(Ordering::Relaxed));
            for (c_lo, c_hi) in partials {
                lo = lo.min(c_lo);
                hi = hi.max(c_hi);
            }
        }
    }
    // Reject spans where `hi - lo` overflows to infinity (e.g. -1e308..1e308) so Size-by keeps
    // usable 0..100 defaults rather than populating bounds `layer.sizeBy` rejects on Apply (#5064).
    (!cancelled && lo.is_finite() && hi.is_finite() && hi > lo && (hi - lo).is_finite()).then_some((lo, hi))
}

fn scan_numeric_range(column: &rustgis_engine::data::ColumnSnapshot, cancel: Option<&std::sync::atomic::AtomicBool>) -> Option<(f64, f64)> {
    scan_numeric_range_with_threads(column, cancel, rustgis_engine::data::threads::max())
}

type SizeByScan = (std::sync::Arc<std::sync::Mutex<Option<Option<(f64, f64)>>>>, Option<std::sync::Arc<std::sync::atomic::AtomicBool>>);

fn start_size_by_scan(l: &rustgis_engine::map::Layer, field: &str, ctx: &egui::Context) -> Result<Option<SizeByScan>, String> {
    if l.is_streamed() {
        return Ok(None);
    }
    let Some(fi) = l.dataset.field_index(field) else {
        return Ok(None);
    };
    let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
    // Snapshot only the single scanned column's chunks (no strong Arc<Table>, geometries, or
    // other fields) so concurrent edits do not copy unrelated data (#2643).
    let column = l.dataset.features.column_snapshot(fi);
    #[cfg(not(target_arch = "wasm32"))]
    {
        let out = slot.clone();
        let ctx = ctx.clone();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = cancel.clone();
        std::thread::Builder::new()
            .name("size-by-range".into())
            .spawn(move || {
                let range = scan_numeric_range(&column, Some(&stop));
                if !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    *out.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(range);
                    ctx.request_repaint();
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Some((slot, Some(cancel))))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = ctx;
        if column.len() <= 8_192 {
            *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(scan_numeric_range(&column, None));
            Ok(Some((slot, None)))
        } else {
            Ok(None)
        }
    }
}

/// The field a classified point layer's markers are sized by (`layer.sizeBy`), beside its classes'
/// colours, or a line layer's lines are widened by: none, or one of its number fields, with the
/// values and sizes (widths) at the two ends and how the size grows between them.
fn size_by_rows(app: &mut RustGisApp, ui: &mut Ui, l: &rustgis_engine::map::Layer, t: &Tokens) {
    use rustgis_engine::map::symbol_by::{MAX_SIZE, SizeBy, SizeScaling};
    let lines = SizeBy::sets_widths(l);
    let (most, small, large) = if lines { (MAX_SIZE, 0.5, 6.0) } else { (MAX_SIZE, 4.0, 24.0) };
    let cur = l.size_by.as_ref();
    let pending_id = egui::Id::unique(("size_by_pending", l.instance_id()));
    let mut pending = ui.data_mut(|d| d.get_temp::<SizeByDraft>(pending_id));
    let current_rows = l.dataset.features.allocation_key();
    // A command, undo or a completed worker supersedes a draft based on the old mapping.
    if pending.as_ref().is_some_and(|d| d.base.as_ref() != cur) {
        if let Some(draft) = &mut pending {
            draft.cancel_scan();
        }
        pending = None;
    }
    // Land a finished background range scan unless the layer's features changed or the user
    // already edited the endpoints. If the features changed, drop the stale scan, invalidate
    // automatic bounds, and rescan.
    if let Some(draft) = &mut pending {
        if !draft.rows.ptr_eq(&current_rows) {
            draft.cancel_scan();
            draft.rows = current_rows.clone();
            if !draft.touched {
                draft.by.min = 0.0;
                draft.by.max = 100.0;
                match start_size_by_scan(l, &draft.by.field, ui.ctx()) {
                    Ok(started) => {
                        draft.scan = started.as_ref().map(|(s, _)| s.clone());
                        draft.cancel = started.and_then(|(_, c)| c);
                    }
                    Err(e) => {
                        app.session.notify(crate::i18n::fmt("Couldn't scan the field range: {e}", &[("e", &e)]), true);
                    }
                }
            }
        } else {
            let found = draft.scan.as_ref().and_then(|slot| slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take());
            if let Some(found) = found {
                draft.scan = None;
                draft.cancel = None;
                if !draft.touched
                    && let Some((lo, hi)) = found
                {
                    draft.by.min = lo;
                    draft.by.max = hi;
                }
            }
        }
    }
    ui.horizontal(|ui| {
        let input_label = ui.label(if lines { tl!("Width by") } else { tl!("Size by") });
        let selected = pending.as_ref().map(|d| d.by.clone()).or_else(|| cur.cloned());
        let shown = selected.as_ref().map_or_else(|| tl!("None").to_string(), |s| s.field.clone());
        egui::ComboBox::from_id_salt(("size_by", l.id))
            .selected_text(shown)
            .show_ui(ui, |ui| {
                if ui.selectable_label(selected.is_none(), tl!("None")).clicked() {
                    if let Some(draft) = &mut pending {
                        draft.cancel_scan();
                    }
                    pending = None;
                    if cur.is_some() {
                        let _ = app.run("layer.sizeBy", json!({"layer": l.id, "field": null}));
                    }
                }
                for f in l.dataset.fields.iter().filter(|f| f.ty.is_numeric()) {
                    let on = pending.as_ref().map(|d| &d.by).or(cur).is_some_and(|s| s.field == f.name);
                    if ui.selectable_label(on, &f.name).clicked() && !on {
                        if let Some(draft) = &mut pending {
                            draft.cancel_scan();
                        }
                        pending = if cur.is_some_and(|by| by.field == f.name) {
                            None
                        } else {
                            let started = match start_size_by_scan(l, &f.name, ui.ctx()) {
                                Ok(s) => s,
                                Err(e) => {
                                    app.session.notify(crate::i18n::fmt("Couldn't scan the field range: {e}", &[("e", &e)]), true);
                                    None
                                }
                            };
                            let scan = started.as_ref().map(|(s, _)| s.clone());
                            let cancel = started.and_then(|(_, c)| c);
                            Some(SizeByDraft {
                                base: cur.cloned(),
                                by: SizeBy {
                                    field: f.name.clone(),
                                    min: 0.0,
                                    max: 100.0,
                                    min_size: cur.map_or(small, |by| by.min_size),
                                    max_size: cur.map_or(large, |by| by.max_size),
                                    scaling: cur.map_or(if lines { SizeScaling::Radius } else { SizeScaling::Area }, |by| by.scaling),
                                    legend_values: Vec::new(),
                                },
                                rows: current_rows.clone(),
                                touched: false,
                                scan,
                                cancel,
                            })
                        };
                    }
                }
            })
            .response
            .on_hover_text(if lines {
                tl!("Widen each line by a number field, such as a stream's order, keeping its colours")
            } else {
                tl!("Size each point by a number field, keeping its class's colours")
            })
            .labelled_by(input_label.id);
    });
    let is_pending = pending.is_some();
    let Some(mut by) = pending.as_ref().map(|d| d.by.clone()).or_else(|| cur.cloned()) else {
        ui.data_mut(|d| d.remove::<SizeByDraft>(pending_id));
        return;
    };
    let field = by.field.clone();
    let set = |app: &mut RustGisApp, resp: &egui::Response, p: Value| {
        if !is_pending && crate::widgets::changed(resp) {
            crate::widgets::one_step_per_press(app, resp);
            let mut params = json!({"layer": l.id, "field": field});
            if let (Some(params), Some(p)) = (params.as_object_mut(), p.as_object()) {
                params.extend(p.clone());
            }
            let _ = app.run("layer.sizeBy", params);
        }
    };
    let mut touched = pending.as_ref().is_some_and(|d| d.touched);
    ui.horizontal(|ui| {
        let input_label = ui.label(tl!("Values"));
        let resp = ui.add(egui::DragValue::new(&mut by.min).update_while_editing(false).speed(0.1)).labelled_by(input_label.id);
        if is_pending && resp.changed() {
            touched = true;
        }
        set(app, &resp, json!({"min": by.min}));
        ui.label(tl!("to"));
        let resp = ui.add(egui::DragValue::new(&mut by.max).update_while_editing(false).speed(0.1)).labelled_by(input_label.id);
        if is_pending && resp.changed() {
            touched = true;
        }
        set(app, &resp, json!({"max": by.max}));
    });
    ui.horizontal(|ui| {
        let input_label = ui.label(if lines { tl!("Widths") } else { tl!("Sizes") });
        let resp = ui
            .add(
                egui::DragValue::new(&mut by.min_size)
                    .update_while_editing(false)
                    .range(0.0..=most)
                    .speed(if lines { 0.1 } else { 1.0 })
                    .suffix(Unit::SymbolPt.suffix()),
            )
            .labelled_by(input_label.id);
        let resp = Unit::SymbolPt.hint(resp);
        set(app, &resp, json!({"minSize": by.min_size}));
        ui.label(tl!("to"));
        let resp = ui
            .add(
                egui::DragValue::new(&mut by.max_size)
                    .update_while_editing(false)
                    .range(0.0..=most)
                    .speed(if lines { 0.1 } else { 1.0 })
                    .suffix(Unit::SymbolPt.suffix()),
            )
            .labelled_by(input_label.id);
        let resp = Unit::SymbolPt.hint(resp);
        set(app, &resp, json!({"maxSize": by.max_size}));
    });
    ui.horizontal(|ui| {
        let input_label = ui.label(tl!("Scaling"));
        let name = |k: SizeScaling| match k {
            SizeScaling::Area => tl!("By area"),
            SizeScaling::Radius if lines => tl!("In a straight line"),
            SizeScaling::Radius => tl!("By radius"),
        };
        egui::ComboBox::from_id_salt(("size_by_scaling", l.id))
            .selected_text(name(by.scaling))
            .show_ui(ui, |ui| {
                for k in [SizeScaling::Area, SizeScaling::Radius] {
                    if ui.selectable_label(by.scaling == k, name(k)).clicked() && by.scaling != k {
                        if is_pending {
                            by.scaling = k;
                        } else {
                            let _ = app.run("layer.sizeBy", json!({"layer": l.id, "field": by.field, "scaling": k.code()}));
                        }
                    }
                }
            })
            .response
            .on_hover_text(if lines {
                tl!("In a straight line: the width grows evenly from the smallest value to the largest. By area: the width grows with the square root of the value's place in the range.")
            } else {
                tl!("By area: a value twice another draws a marker of about twice the area. By radius: twice the size.")
            })
            .labelled_by(input_label.id);
    });
    if !is_pending {
        legend_values_row(app, ui, l.id, &by.field, &by.legend_values, t);
    }
    let mut keep_pending = is_pending;
    if is_pending {
        ui.horizontal(|ui| {
            // Once asked, the scan is under way with its own Cancel (the status bar's): the draft
            // closes, so its Cancel can't look like it stops the scan.
            if ui.button(tl!("Use field range")).clicked()
                && app
                    .run(
                        "layer.sizeBy",
                        json!({"layer": l.id, "field": by.field,
                        "minSize": by.min_size, "maxSize": by.max_size, "scaling": by.scaling.code()}),
                    )
                    .is_ok()
            {
                keep_pending = false;
            }
            let scan_pending = !touched && pending.as_ref().is_some_and(|d| d.scan.is_some());
            if ui
                .add_enabled(!scan_pending && by.min.is_finite() && by.max.is_finite() && by.max > by.min, egui::Button::new(tl!("Apply")))
                .clicked()
            {
                let _ = app.run(
                    "layer.sizeBy",
                    json!({"layer": l.id, "field": by.field, "min": by.min, "max": by.max,
                    "minSize": by.min_size, "maxSize": by.max_size, "scaling": by.scaling.code()}),
                );
            }
            if ui.button(tl!("Cancel")).clicked() {
                keep_pending = false;
            }
        });
    }
    ui.data_mut(|d| {
        if keep_pending {
            let (scan, cancel, rows) = match pending {
                Some(p) => (p.scan, p.cancel, p.rows),
                None => (None, None, current_rows),
            };
            d.insert_temp(pending_id, SizeByDraft { base: cur.cloned(), by, rows, touched, scan, cancel });
        } else {
            if let Some(mut p) = pending {
                p.cancel_scan();
            }
            d.remove::<SizeByDraft>(pending_id);
        }
    });
}

/// The By Expression section: the symbol's size, colors, outline width, (on points) angle and (on
/// lines that have a gradient) the colors of its ends per feature, each from an expression (`layer.symbolBy`). An expression applies when its box loses
/// focus; one that doesn't read shows why as it is typed, and stays in its box unapplied until
/// it is fixed or Escape drops it.
fn symbol_by_editor(app: &mut RustGisApp, ui: &mut Ui, l: &rustgis_engine::map::Layer, t: &Tokens) {
    let g = l.geometry_type();
    let by = &l.symbol_by;
    let mut rows: Vec<(&str, &str, &Option<String>)> = Vec::new();
    match g {
        GeometryType::Point => rows.extend([
            ("size", tl!("Size"), &by.size),
            ("fill", tl!("Fill"), &by.fill),
            ("stroke", tl!("Outline"), &by.stroke),
            ("strokeWidth", tl!("Outline width"), &by.stroke_width),
            ("angle", tl!("Angle"), &by.angle),
        ]),
        GeometryType::Polyline => {
            rows.extend([("stroke", tl!("Color"), &by.stroke), ("strokeWidth", tl!("Width"), &by.stroke_width)]);
            // Only a stroke drawn with a gradient takes them (one set and left without a gradient can be
            // removed here).
            if l.draws_stroke_gradients() || by.sets_gradient() {
                rows.extend([
                    ("gradientFrom", tl!("Gradient start"), &by.gradient_from),
                    ("gradientTo", tl!("Gradient end"), &by.gradient_to),
                ]);
            }
        }
        _ => rows.extend([
            ("fill", tl!("Fill"), &by.fill),
            ("stroke", tl!("Outline"), &by.stroke),
            ("strokeWidth", tl!("Outline width"), &by.stroke_width),
        ]),
    }
    // A layer's id is its map's: a draft left on one map's layer isn't another's.
    let scope = crate::labelpane::layer_key(app, l);
    egui::Frame::NONE.fill(t.pane_header).corner_radius(CornerRadius::same(8)).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(egui::RichText::new(tl!("By Expression")).font(semibold(12.5)));
        ui.label(
            egui::RichText::new(tl!(
                "Set per feature from an expression, e.g. \"pop\" / 1e5 or CASE WHEN … END; colors as '#RRGGBB'. Empty: the symbol's own."
            ))
            .small()
            .weak(),
        );
        for (key, label, cur) in rows {
            if let Some(text) = expression_box(ui, egui::Id::unique(("symbol_by", scope, key)), label, cur.as_deref(), &l.dataset, t) {
                let _ = app.run("layer.symbolBy", json!({ key: text }));
            }
        }
    });
}

/// One By Expression box: `label`, then the expression set (`cur`), with the suggestions of
/// [`crate::exprcomplete::expr_edit`] and checked against `ds` as it is typed. Gives the text to
/// apply (blank: none) when the box loses focus with one that reads and differs from `cur`; one
/// that doesn't read shows why, and stays in its box unapplied until it is fixed or Escape drops it.
pub(crate) fn expression_box(
    ui: &mut Ui,
    id: egui::Id,
    label: &str,
    cur: Option<&str>,
    ds: &rustgis_engine::data::Dataset,
    t: &Tokens,
) -> Option<String> {
    let cur = cur.unwrap_or_default().to_string();
    let (typing, failed) = (id.with("typing"), id.with("failed"));
    let focused = ui.memory(|m| m.has_focus(id));
    // Each kept with the expression it was typed over: one set meanwhile (by undo or a
    // command) drops it. Typing left over from a box that stopped being drawn while
    // focused is dropped too.
    let over = |d: &mut egui::util::IdTypeMap, key: egui::Id| {
        let v = d.get_temp::<(String, String)>(key);
        if v.as_ref().is_some_and(|(was, _)| *was != cur) {
            d.remove::<(String, String)>(key);
        }
        v.filter(|(was, _)| *was == cur).map(|(_, text)| text)
    };
    if !focused {
        ui.data_mut(|d| d.remove::<(String, String)>(typing));
    }
    // Text that didn't read, kept until it is changed or dropped.
    let kept = ui.data_mut(|d| over(d, failed));
    let mut buf = match focused {
        true => ui.data_mut(|d| over(d, typing)).or_else(|| kept.clone()).unwrap_or_else(|| cur.clone()),
        false => kept.clone().unwrap_or_else(|| cur.clone()),
    };
    let r = ui
        .horizontal(|ui| {
            let input_label = ui
                .allocate_ui_with_layout(egui::vec2(96.0, 18.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.set_min_width(96.0);
                    ui.label(label)
                })
                .inner;
            // Suggestions as it's typed: the fields, functions, variables and keywords (#1240).
            crate::exprcomplete::expr_edit(ui, id, &mut buf, Some(ds), |e| {
                e.hint_text(tl!("None"))
                    .char_limit(rustgis_engine::data::query::MAX_LEN)
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY)
            })
            .labelled_by(input_label.id)
        })
        .inner;
    // Check syntax and fields while typing; the applying command validates area values once.
    let text = buf.trim();
    let error = (text != cur.trim() && !text.is_empty())
        .then(|| rustgis_engine::data::query::parse_fields_with_diagnostics(text, ds).err())
        .flatten();
    let mut apply = None;
    if r.lost_focus() {
        ui.data_mut(|d| d.remove::<(String, String)>(typing));
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            ui.data_mut(|d| d.remove::<(String, String)>(failed));
        } else if error.is_some() {
            ui.data_mut(|d| d.insert_temp(failed, (cur.clone(), buf.clone())));
        } else {
            ui.data_mut(|d| d.remove::<(String, String)>(failed));
            if text != cur.trim() {
                apply = Some(text.to_string());
            }
        }
    } else if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(typing, (cur.clone(), buf.clone())));
    }
    // Not while a word is still being chosen from the list (`pop_`, with `pop_est` offered).
    let shown = (focused || r.lost_focus() || kept.is_some()) && !crate::exprcomplete::offering(ui, id);
    if let Some(e) = error.filter(|_| shown) {
        ui.push_id(id.with("diagnostic"), |ui| crate::diagnosticlog::invalid_expression(ui, &e, t));
    }
    apply
}

/// The Strokes section of a line layer's symbology: strokes stacked in one symbol, each with
/// its own colour, width, sideways offset, cap and join. Listed top first, as they are seen. A
/// layer with classes can stack strokes for one class of its own, picked at the top. A point
/// layer's are its Marks: markers stacked at the point, each shifted and turned.
fn line_strokes_editor(app: &mut RustGisApp, ui: &mut Ui, l: &rustgis_engine::map::Layer, t: &Tokens) {
    let points = l.geometry_type() == GeometryType::Point;
    let classes = stroke_classes(&l.renderer);
    let picked_id = egui::Id::unique(("stroke_class", l.id));
    // The class being edited, while the renderer still has it; `None` is the layer's own strokes.
    let picked: Option<ClassRef> =
        ui.data(|d| d.get_temp::<Option<ClassRef>>(picked_id)).flatten().filter(|c| classes.iter().any(|(k, ..)| k == c));
    let class = picked.as_ref();
    let base = class.and_then(|c| classes.iter().find(|(k, ..)| k == c)).map_or_else(|| l.renderer.base_symbol(), |(.., s)| *s);
    let own = class.and_then(|c| l.renderer.class_strokes(c).ok()).map(<[LineStroke]>::to_vec);
    // What the class draws: its own strokes, else the layer's.
    let strokes = match &own {
        Some(v) if !v.is_empty() => v.clone(),
        Some(_) | None => l.line_strokes.clone(),
    };
    // A class drawn with the layer's strokes edits them as a copy of its own.
    let borrowed = own.as_ref().is_some_and(Vec::is_empty);
    egui::Frame::NONE.fill(t.pane_header).corner_radius(CornerRadius::same(8)).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(if points { tl!("Marks") } else { tl!("Strokes") }).font(semibold(12.5)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (label, tip) = if points {
                    (tl!("Add Mark"), tl!("Stack another marker on top"))
                } else {
                    (tl!("Add Stroke"), tl!("Stack another stroke on top"))
                };
                let add = ui.add_enabled(strokes.len() < MAX_STROKES, egui::Button::new(label).small());
                if add.on_hover_text(tip).clicked() {
                    let mut next = strokes.clone();
                    // The first stroke stands for the symbol's own; later ones copy the top one. A
                    // point's first mark is its symbol's marker.
                    let first = if points { symbol_mark(&base) } else { LineStroke::default() };
                    next.push(strokes.last().copied().unwrap_or(first));
                    set_strokes(app, class, &next);
                }
            });
        });
        if !classes.is_empty() {
            ui.horizontal(|ui| {
                let input_label =
                    ui.label(egui::RichText::new(if points { tl!("Marks for") } else { tl!("Strokes for") }).size(11.5).color(t.text_dim));
                let name = |c: Option<&ClassRef>| match c.and_then(|c| classes.iter().find(|(k, ..)| k == c)) {
                    Some((_, label, _)) => label.clone(),
                    None => tl!("All classes").to_string(),
                };
                egui::ComboBox::from_id_salt(("stroke_class_pick", l.id))
                    .selected_text(name(class))
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(class.is_none(), tl!("All classes")).on_hover_text(tl!("The layer's strokes")).clicked() {
                            ui.data_mut(|d| d.insert_temp::<Option<ClassRef>>(picked_id, None));
                        }
                        for (k, label, _) in &classes {
                            // A class with strokes of its own is marked.
                            let has_own = l.renderer.class_strokes(k).is_ok_and(|s| !s.is_empty());
                            let text = if has_own { format!("{label} •") } else { label.clone() };
                            if ui.selectable_label(class == Some(k), text).clicked() {
                                ui.data_mut(|d| d.insert_temp(picked_id, Some(k.clone())));
                            }
                        }
                    })
                    .response
                    .labelled_by(input_label.id);
            });
        }
        if l.has_strokes() {
            let mut on = l.stroke_levels;
            let (label, tip) = if points {
                (
                    tl!("Draw marks in levels"),
                    tl!("Draw every point's marks of one level before the next, so one level's marks stay over another's where points overlap"),
                )
            } else {
                (
                    tl!("Draw strokes in levels"),
                    tl!("Draw every feature's strokes of one level before the next, so casings join under the cores where lines meet"),
                )
            };
            if ui.checkbox(&mut on, label).on_hover_text(tip).changed() {
                let _ = app.run("layer.strokeLevels", json!({"on": on}));
            }
        }
        // The composed symbol along a line drawn left to right: a positive offset shows below it.
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
        ui.painter().rect_filled(r, CornerRadius::same(4), t.ribbon);
        if points {
            let marks = if strokes.is_empty() { vec![symbol_mark(&base)] } else { strokes.clone() };
            marks_preview(ui.painter(), r.center(), &marks, &base, (18.0 / marks_reach(&marks, &base)).min(1.0), l.stroke_levels);
        } else {
            let line = if strokes.is_empty() { vec![LineStroke::default()] } else { strokes.clone() };
            let k = (18.0 / strokes_reach(&line, &base)).min(1.0);
            strokes_preview(ui.painter(), (r.min.x + 14.0, r.max.x - 14.0), r.center().y, &line, &base, l.stroke_levels, k);
        }
        // The line's direction.
        let (ay, ax) = (r.max.y - 6.0, r.max.x - 8.0);
        if points {
            // (A point has none.)
        } else {
            ui.painter().line_segment([pos2(ax - 10.0, ay), pos2(ax, ay)], Stroke::new(1.0, t.text_dim));
            ui.painter().line_segment([pos2(ax - 3.0, ay - 3.0), pos2(ax, ay)], Stroke::new(1.0, t.text_dim));
            ui.painter().line_segment([pos2(ax - 3.0, ay + 3.0), pos2(ax, ay)], Stroke::new(1.0, t.text_dim));
        }
        if borrowed {
            ui.label(
                egui::RichText::new(if points {
                    tl!("This class is drawn with the layer's marks. Changing them here gives it its own.")
                } else {
                    tl!("This class is drawn with the layer's strokes. Changing them here gives it its own.")
                })
                .size(11.5)
                .color(t.text_dim),
            );
        }
        if strokes.is_empty() {
            ui.label(
                egui::RichText::new(if points {
                    tl!("One marker, from the symbol. Add marks to stack markers, or to shift or turn them.")
                } else {
                    tl!("One stroke, from the symbol. Add strokes for casings, parallel lines and offsets.")
                })
                .size(11.5)
                .color(t.text_dim),
            );
            return;
        }
        let n = strokes.len();
        for i in (0..n).rev() {
            let Some(st) = strokes.get(i).copied() else { continue };
            ui.add_space(4.0);
            ui.separator();
            ui.horizontal(|ui| {
                let title = crate::i18n::fmt(if points { "Mark {n}" } else { "Stroke {n}" }, &[("n", &(n - i).to_string())]);
                ui.label(egui::RichText::new(title).size(11.5).color(t.text_dim));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if crate::widgets::icon_button(ui, "close", tl!("Remove")).clicked() {
                        let mut next = strokes.clone();
                        next.remove(i);
                        set_strokes(app, class, &next);
                    }
                    if ui.add_enabled(i > 0, egui::Button::new("↓").small()).on_hover_text(tl!("Move down")).clicked() {
                        let mut next = strokes.clone();
                        next.swap(i, i - 1);
                        set_strokes(app, class, &next);
                    }
                    if ui.add_enabled(i + 1 < n, egui::Button::new("↑").small()).on_hover_text(tl!("Move up")).clicked() {
                        let mut next = strokes.clone();
                        next.swap(i, i + 1);
                        set_strokes(app, class, &next);
                    }
                });
            });
            // What the rows sent this frame: each row's change is the fields it changed from the
            // frame's stroke, laid over what rows before it sent, so two rows committed in one
            // frame (a typed width and a click on Curved) both keep theirs.
            let sent = std::cell::Cell::new(st);
            let set = |app: &mut RustGisApp, new: LineStroke| {
                let merged = stroke_changes(sent.get(), st, new);
                sent.set(merged);
                let mut next = strokes.clone();
                if let Some(slot) = next.get_mut(i) {
                    *slot = merged;
                }
                set_strokes(app, class, &next);
            };
            egui::Grid::new(("stroke_grid", i)).num_columns(2).spacing(vec2(10.0, 6.0)).show(ui, |ui| {
                let w = st.resolve(&base).1;
                // A point's marks are markers.
                if !points {
                    let input_label = ui.label(tl!("Draw"));
                    let kind = |st: &LineStroke| match (st.markers.map(|m| m.mark), st.arrow) {
                        (None, Some(_)) => tl!("Arrow"),
                        (None, None) => tl!("Line"),
                        (Some(LineMark::Hash), _) => tl!("Hash marks"),
                        (Some(LineMark::Marker(_)), _) => tl!("Markers"),
                    };
                    egui::ComboBox::from_id_salt(("stroke_draw", i))
                        .selected_text(kind(&st))
                        .show_ui(ui, |ui| {
                            let line = LineStroke { markers: None, arrow: None, ..st };
                            let markers = LineStroke {
                                markers: Some(LineMarkers { mark: LineMark::Marker(Marker::Circle), ..st.markers.unwrap_or_default() }),
                                arrow: None,
                                ..st
                            };
                            let hash = LineStroke {
                                markers: Some(LineMarkers { mark: LineMark::Hash, ..st.markers.unwrap_or_default() }),
                                arrow: None,
                                ..st
                            };
                            let arrow = LineStroke { markers: None, arrow: Some(st.arrow.unwrap_or_default()), ..st };
                            for option in [line, markers, hash, arrow] {
                                if ui.selectable_label(kind(&option) == kind(&st), kind(&option)).clicked() && kind(&option) != kind(&st) {
                                    set(app, option);
                                }
                            }
                        })
                        .response
                        .on_hover_text(tl!("A line, markers or hash marks along it, or an arrow"))
                        .labelled_by(input_label.id);
                    ui.end_row();
                }
                ui.label(tl!("Color"));
                // The stroke's own colour, kept but not drawn while a gradient is.
                let own = LineStroke { gradient: None, ..st }.resolve(&base).0;
                let color_row = ui.add_enabled_ui(st.fade().is_none(), |ui| {
                    ui.horizontal(|ui| {
                        let mut cc = c32(own);
                        let resp = crate::widgets::color_button(ui, &mut cc);
                        if resp.changed() {
                            crate::widgets::one_step_per_press(app, &resp);
                            set(app, LineStroke { color: Some(rgba(cc)), ..st });
                        }
                        let mut from_symbol = st.color.is_none();
                        if ui.checkbox(&mut from_symbol, tl!("From symbol")).on_hover_text(tl!("Use each feature's line color")).changed() {
                            set(app, LineStroke { color: if from_symbol { None } else { Some(own) }, ..st });
                        }
                    });
                });
                color_row.response.on_disabled_hover_text(tl!("The gradient is drawn instead. Turn it off to use this color."));
                ui.end_row();
                // Markers and arrows don't take one.
                if !points && st.markers.is_none() && st.arrow.is_none() {
                    gradient_row(app, ui, st, own, &set);
                }
                ui.label(tl!("Width"));
                ui.horizontal(|ui| {
                    let mut ww = w;
                    let drag = egui::DragValue::new(&mut ww)
                        .update_while_editing(false)
                        .range(0.0..=MAX_STROKE_WIDTH)
                        .speed(0.05)
                        .suffix(Unit::SymbolPt.suffix());
                    let resp = Unit::SymbolPt.hint_with(ui.add_enabled(st.width.is_some(), drag), tl!("Width"));
                    if crate::widgets::changed(&resp) {
                        crate::widgets::one_step_per_press(app, &resp);
                        set(app, LineStroke { width: Some(ww), ..st });
                    }
                    let mut from_symbol = st.width.is_none();
                    if ui.checkbox(&mut from_symbol, tl!("From symbol")).on_hover_text(tl!("Use each feature's line width")).changed() {
                        set(app, LineStroke { width: if from_symbol { None } else { Some(w) }, ..st });
                    }
                });
                ui.end_row();
                ui.label(if points { tl!("Offset down") } else { tl!("Offset") });
                let mut off = st.offset;
                let drag = egui::DragValue::new(&mut off)
                    .update_while_editing(false)
                    .range(-MAX_STROKE_OFFSET..=MAX_STROKE_OFFSET)
                    .speed(0.05)
                    .suffix(Unit::SymbolPt.suffix());
                let tip = if points {
                    tl!("Shifts the mark below the point (above when negative)")
                } else {
                    tl!("Shifts the stroke sideways: positive to the right of the line's direction, negative to the left")
                };
                let resp = Unit::SymbolPt.hint_with(ui.add(drag), tip);
                if crate::widgets::changed(&resp) {
                    crate::widgets::one_step_per_press(app, &resp);
                    set(app, LineStroke { offset: off, ..st });
                }
                ui.end_row();
                if st.markers.is_some() || st.arrow.is_some() {
                    if let Some(m) = st.markers
                        && marker_rows(app, ui, i, st, m, points, &set)
                    {
                        crate::markerpick::pick(app, stroke_image(l.id, class, &strokes, i));
                    }
                    // Beside markers too (a file or a command may give a stroke both).
                    if let Some(a) = st.arrow {
                        arrow_rows(app, ui, i, st, a, &set);
                    }
                } else {
                    let input_label = ui.label(tl!("Cap"));
                    egui::ComboBox::from_id_salt(("stroke_cap", i))
                        .selected_text(tl!(st.cap.label()))
                        .show_ui(ui, |ui| {
                            for c in LineCap::ALL {
                                if ui.selectable_label(c == st.cap, tl!(c.label())).clicked() {
                                    set(app, LineStroke { cap: c, ..st });
                                }
                            }
                        })
                        .response
                        .labelled_by(input_label.id);
                    ui.end_row();
                    let input_label = ui.label(tl!("Join"));
                    egui::ComboBox::from_id_salt(("stroke_join", i))
                        .selected_text(tl!(st.join.label()))
                        .show_ui(ui, |ui| {
                            for j in LineJoin::ALL {
                                if ui.selectable_label(j == st.join, tl!(j.label())).clicked() {
                                    set(app, LineStroke { join: j, ..st });
                                }
                            }
                        })
                        .response
                        .labelled_by(input_label.id);
                    ui.end_row();
                    ui.label(tl!("Dash"));
                    ui.horizontal(|ui| {
                        // The pattern as typed, kept while the box has focus; set when it loses it. The
                        // draft remembers whose stroke it is, so it never shows or lands on another
                        // layer's or class's stroke at the same place.
                        let id = ui.scope_id().with(("stroke_dash", i));
                        let owner = (l.id, class.cloned());
                        let shown = st.dash.map(|d| dash_text(&d)).unwrap_or_default();
                        let draft = draft_for(ui.data_mut(|m| m.get_temp::<DashDraft>(id)), &owner);
                        let typed = draft.is_some();
                        let mut text = draft.unwrap_or(shown);
                        let edit = egui::TextEdit::singleline(&mut text).hint_text(tl!("Solid")).desired_width(84.0);
                        let r = ui
                            .add(edit)
                            .on_hover_text(tl!("Dash and gap lengths in points, in turn, such as 4 2. Empty for a solid line."));
                        if r.changed() {
                            ui.data_mut(|m| m.insert_temp::<DashDraft>(id, (owner.0, owner.1.clone(), text.clone())));
                        }
                        // Text that isn't a pattern is outlined: it won't be kept when the box loses focus.
                        if parse_dash(&text).is_none() {
                            ui.painter().rect_stroke(
                                r.rect,
                                CornerRadius::same(2),
                                egui::Stroke::new(1.5, t.red),
                                egui::StrokeKind::Outside,
                            );
                        }
                        if r.lost_focus() {
                            ui.data_mut(|m| m.remove::<DashDraft>(id));
                            // As the class label box does, Escape drops what was typed.
                            let escaped = ui.input(|i| i.key_pressed(egui::Key::Escape));
                            if let Some(dash) = dash_commit(typed || r.changed(), escaped, &text, st.dash) {
                                set(app, LineStroke { dash, ..st });
                            }
                        }
                        let preset = egui::ComboBox::from_id_salt(("stroke_dash_preset", i)).selected_text("").width(24.0);
                        preset
                            .show_ui(ui, |ui| {
                                for (label, steps) in DASH_PRESETS {
                                    // Scaled by the stroke's width, so a thick line's dashes stay in proportion.
                                    let dash = steps.and_then(|s| Dash::new(&s.iter().map(|v| v * w.max(1.0)).collect::<Vec<_>>()));
                                    if ui.selectable_label(dash == st.dash, tl!(label)).clicked() {
                                        set(app, LineStroke { dash, ..st });
                                    }
                                }
                            })
                            .response
                            .on_hover_text(tl!("Dash"));
                    });
                    ui.end_row();
                }
                if l.stroke_levels {
                    ui.label(tl!("Level"));
                    ui.horizontal(|ui| {
                        let mut lv = st.level_at(i);
                        let resp = ui
                            .add_enabled(
                                st.level.is_some(),
                                egui::DragValue::new(&mut lv).update_while_editing(false).range(0..=255).speed(0.1),
                            )
                            .on_hover_text(tl!("Level"));
                        if crate::widgets::changed(&resp) {
                            crate::widgets::one_step_per_press(app, &resp);
                            set(app, LineStroke { level: Some(lv), ..st });
                        }
                        let mut auto = st.level.is_none();
                        let tip = tl!("Draw at its place in the stack, the bottom stroke first");
                        if ui.checkbox(&mut auto, tl!("Auto")).on_hover_text(tip).changed() {
                            set(app, LineStroke { level: if auto { None } else { Some(lv) }, ..st });
                        }
                    });
                    ui.end_row();
                }
            });
        }
        ui.add_space(4.0);
        if class.is_some() {
            let back = ui.add_enabled(!borrowed, egui::Button::new(tl!("Use the Layer's Strokes")).small());
            if back.on_hover_text(tl!("Remove this class's own strokes and draw it with the layer's")).clicked() {
                set_strokes(app, class, &[]);
            }
        } else if ui
            .small_button(tl!("Use a Single Stroke"))
            .on_hover_text(tl!("Remove the strokes and draw the symbol's line alone"))
            .clicked()
        {
            set_strokes(app, None, &[]);
        }
    });
}

// ---------------------------------------------------------------------------------------------
// History, and what the Source tab shows of a layer

pub(crate) fn history(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    if crate::sessionlog::tabs(app, ui, t) {
        return crate::sessionlog::pane(app, ui, t);
    }
    let hist = app.session.project.gp_history.clone();
    if hist.is_empty() {
        ui.label(egui::RichText::new(tl!("Tools you run appear here.")).color(t.text_dim));
        return;
    }
    for (i, h) in hist.iter().enumerate().rev() {
        egui::Frame::NONE.stroke(Stroke::new(1.0, t.border)).corner_radius(CornerRadius::same(6)).inner_margin(egui::Margin::same(8)).show(
            ui,
            |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 4.5, if h.ok { t.green } else { t.red });
                    // Right-clicking the tool's name, or its ⋯, gives the run as code (#539).
                    let name = ui.add(egui::Label::new(egui::RichText::new(tl!(&h.tool)).font(semibold(12.5))).sense(Sense::click()));
                    name.context_menu(|ui| history_menu(app, ui, i, h));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.menu_button("⋯", |ui| history_menu(app, ui, i, h))
                            .response
                            .on_hover_text(tl!("Copy this run as code, or open it in its tool"));
                        ui.label(egui::RichText::new(format!("{} ms", h.millis)).size(11.0).color(t.text_dim));
                    });
                });
                // When it ran, as ArcGIS Pro's history says (UTC: the app has no time zone).
                if h.at > 0 {
                    let (date, time) = rustgis_engine::map::graphics::civil(h.at);
                    ui.label(egui::RichText::new(format!("{date} {time} UTC")).size(11.0).color(t.text_dim));
                }
                for m in &h.messages {
                    ui.label(egui::RichText::new(m).size(11.0).color(t.text_dim));
                }
            },
        );
        ui.add_space(4.0);
    }
    ui.horizontal_wrapped(|ui| {
        if ui.button(tl!("Save as Python Script…")).on_hover_text(tl!("Every run, in order, as a script that opens the project")).clicked()
        {
            save_history_script(app);
        }
        if ui.button(tl!("Clear History")).clicked() {
            let _ = app.run("gp.clearHistory", Value::Null);
        }
    });
}

/// What can be done with run `i` of the history (`h`): copy it as code, or open it in its tool.
/// A run the history can't tell how to run again has them greyed out, saying why.
fn history_menu(app: &mut RustGisApp, ui: &mut Ui, i: usize, h: &rustgis_engine::GpRecord) {
    let replay = rustgis_engine::cmd::history::replay(h);
    let why = replay.as_ref().err().cloned().unwrap_or_default();
    for (label, kind, hint) in [
        ("Copy as Python", "python", "A call for the rustgis Python package"),
        ("Copy as Command", "command", "A line for the Script pane"),
        // Quoted for a POSIX shell: cmd.exe and PowerShell read quotes otherwise.
        ("Copy as CLI Command", "cli", "A rustgis-cli command, for a POSIX shell (macOS, Linux, WSL, Git Bash)"),
    ] {
        let r = ui.add_enabled(replay.is_ok(), egui::Button::new(tl!(label)));
        if r.on_hover_text(tl!(hint)).on_disabled_hover_text(why.as_str()).clicked() {
            match app.run("gp.historyCode", json!({"run": i, "as": kind})) {
                Ok(v) => ui.ctx().copy_text(v["code"].as_str().unwrap_or("").to_string()),
                Err(e) => app.session.notify(e, true),
            }
            ui.close();
        }
    }
    ui.separator();
    // A tool run with `gp.run` opens in its form, with the values it ran with as they were: the
    // form is the user's own, so nothing is left out (copied code leaves keys out). A point
    // buffered on the map has no layer to give it; a plugin's tool needs its plugin loaded.
    let id = rustgis_engine::cmd::history::tool_of(h);
    let known = id.as_deref().and_then(rustgis_engine::analysis::tool).is_some();
    let why = match &id {
        None => tl!("This run has no tool form to open"),
        Some(_) if !known => tl!("Its tool isn't available now (a plugin's, not loaded, or a suite's, not installed)"),
        Some(_) => "",
    };
    let r = ui.add_enabled(known, egui::Button::new(tl!("Open in Tool")));
    if r.on_disabled_hover_text(why).clicked() {
        let _ = app.run("ui.gp.open", json!({"tool": id, "values": h.params}));
        ui.close();
    }
}

/// Writes the history script to the path picked, and says it opens the saved project.
#[cfg(not(target_arch = "wasm32"))]
fn history_script_saved(app: &mut RustGisApp, picked: Option<String>, bytes: Vec<u8>) -> Result<Value, String> {
    let Some(path) = picked else { return Ok(Value::Null) };
    if let Err(e) = rustgis_engine::data::io::write_atomic(std::path::Path::new(&path), &bytes) {
        app.session.notify(e.to_string(), true);
        return Ok(Value::Null);
    }
    app.session.notify(crate::i18n::fmt("Saved {path}", &[("path", &path)]), false);
    // The script opens the project's saved file, which lacks what changed since.
    if app.session.dirty() || app.session.path.is_none() {
        app.session.notify(tl!("Save the project too: the script opens its saved file, without changes made since."), false);
    }
    Ok(Value::Null)
}

/// Asks where to save the history script on the desktop.
#[cfg(not(target_arch = "wasm32"))]
fn ask_history_script_path(app: &mut RustGisApp, name: &str, bytes: Vec<u8>) -> Result<Value, String> {
    app.ask_save(name, &["py"], tl!("Python script"), move |app, picked| history_script_saved(app, picked, bytes))
}

/// Saves the history as a Python script (#539): downloaded in the browser, else where the user
/// picks.
fn save_history_script(app: &mut RustGisApp) {
    match app.run("gp.historyScript", Value::Null) {
        Ok(v) => {
            let name = v["fileName"].as_str().unwrap_or("history.py").to_string();
            let bytes = v["text"].as_str().unwrap_or("").as_bytes().to_vec();
            if app.services.download.is_some() {
                app.download_bytes(&name, bytes);
                // The script opens the project's saved file, which lacks what changed since.
                if app.session.dirty() || app.session.path.is_none() {
                    app.session.notify(tl!("Save the project too: the script opens its saved file, without changes made since."), false);
                }
            } else {
                #[cfg(not(target_arch = "wasm32"))]
                let _ = ask_history_script_path(app, &name, bytes);
                #[cfg(target_arch = "wasm32")]
                let _ = (name, bytes);
            }
        }
        Err(e) => app.session.notify(e, true),
    }
}

/// What the Layer Properties pane's Source tab (#1803) shows of a layer: its geometry, counts,
/// source, coordinate system, extent and fields, or a raster's own details.
pub(crate) fn source_details(ui: &mut Ui, l: &Layer, t: &Tokens) {
    // A layer held in a projected system shows its extent there, as its coordinates are: no
    // conversion of every place on the interface thread, which this pane is drawn on each frame.
    // One held in a geographic system (NAD83, ETRS89, or one in grads or latitude first) shows
    // its own box converted to longitude/latitude (its edges' places, not every place), in
    // degrees. A streamed layer's is its source's whole extent, in longitude/latitude, read once.
    // A box with no place that converts shows none.
    use rustgis_engine::data::{HowMany, raster::Crs};
    let held = l.dataset.coord_crs();
    let degrees = held.is_geographic() || l.source.is_some();
    let e = if l.source.is_some() || held == Crs::LonLat {
        l.extent()
    } else if degrees {
        l.dataset.lonlat_conversion().map_or(rustgis_engine::geom::Extent::EMPTY, |to| to.extent(&l.dataset.extent()))
    } else {
        l.dataset.extent()
    };
    let extent_in = if degrees { Crs::LonLat } else { held };
    let edge = |v: f64| match (v.is_finite(), degrees) {
        (false, _) => "—".to_string(),
        (true, true) => format!("{v:.4}°"),
        (true, false) => format!("{v:.2}"),
    };
    if let Some(rl) = &l.raster {
        raster_details(ui, rl, t);
        return;
    }
    // Kept with the geometry, so a frame only reads it. The first after a change to the geometry looks
    // at every row on this thread, without Cancel: it reads no coordinates, about 15 ms for a million
    // rows even unoptimised, so a background job would cost the pane more than it saves.
    let zm = l.dataset.features.layer_zm();
    let how_many = |n: HowMany| match (n, l.is_streamed()) {
        // Read in place: only the features loaded now are known.
        (_, true) if l.dataset.features.is_empty() => "?".to_string(),
        (HowMany::None, false) => tl!("None").to_string(),
        (HowMany::Some, false) => tl!("Some features").to_string(),
        (HowMany::All, false) => tl!("All features").to_string(),
        (HowMany::None, true) => tl!("None of those loaded").to_string(),
        (HowMany::Some, true) => tl!("Some of those loaded").to_string(),
        (HowMany::All, true) => tl!("All of those loaded").to_string(),
    };
    egui::Grid::new("details").num_columns(2).striped(true).spacing(vec2(12.0, 4.0)).show(ui, |ui| {
        let rows = [
            ("Geometry", tl!(l.geometry_type().label()).to_string()),
            ("Heights (Z)", how_many(zm.z)),
            ("Measures (M)", how_many(zm.m)),
            // A layer read in place has its source's total, "?" when the source doesn't say.
            ("Features", l.feature_count().map_or_else(|| "?".to_string(), |n| n.to_string())),
            ("Fields", l.dataset.fields.len().to_string()),
            ("Selected", l.selection.len().to_string()),
            ("Symbology", tl!(l.renderer.kind_label()).to_string()),
            // A web or database address without its keys, tokens or password.
            ("Source", l.dataset.source.as_deref().map_or_else(|| tl!("In project").into(), rustgis_engine::sources::redact)),
            ("Source coordinate system", l.dataset.crs.map(|c| c.label()).unwrap_or_else(|| "EPSG:4326".into())),
            ("Held in", held.label()),
            ("Extent in", extent_in.label()),
            (if degrees { "West" } else { "Min X" }, edge(e.min_x)),
            (if degrees { "East" } else { "Max X" }, edge(e.max_x)),
            (if degrees { "South" } else { "Min Y" }, edge(e.min_y)),
            (if degrees { "North" } else { "Max Y" }, edge(e.max_y)),
            ("Definition query", l.definition_query.clone().unwrap_or_else(|| "—".into())),
        ];
        for (k, v) in rows {
            ui.label(egui::RichText::new(tl!(k)).color(t.text_dim));
            ui.label(v);
            ui.end_row();
        }
    });
    ui.add_space(8.0);
    ui.label(egui::RichText::new(tl!("Fields")).font(semibold(12.5)));
    for f in &l.dataset.fields {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(&f.name).monospace().size(11.5));
            ui.label(egui::RichText::new(tl!(f.ty.label())).size(11.0).color(t.text_dim));
        });
    }
}

// ---------------------------------------------------------------------------------------------
// Rasters

/// A band's display name: "Band 3" in the interface language.
pub fn band_name(name: &str) -> String {
    band_number(name).map_or_else(|| name.to_string(), |n| crate::i18n::fmt("Band {n}", &[("n", n)]))
}

/// [`band_name`] in logical order, as typed text is matched.
pub(crate) fn band_name_raw(name: &str) -> String {
    band_number(name).map_or_else(|| name.to_string(), |n| crate::i18n::fmt_raw("Band {n}", &[("n", n)]))
}

/// The number of a band named "Band n", as a band with no name of its own is.
fn band_number(name: &str) -> Option<&str> {
    let n = name.trim_start_matches(|c: char| !c.is_ascii_digit());
    (!n.is_empty() && name == format!("Band {n}")).then_some(n)
}

/// Says that a raster's colours come from its stops (#4002), not from the scheme picked above or
/// the stretch below.
fn stops_note(ui: &mut Ui, stops: Option<&RasterStops>, t: &Tokens) {
    if stops.is_some() {
        let said = tl!("Colors are set at fixed values, whatever the stretch. Another color scheme replaces them.");
        ui.label(egui::RichText::new(said).size(11.5).color(t.text_dim));
    }
}

/// Legend rows for a raster layer, indented by `indent`: at most 40, or all of a layer's `stops`.
fn raster_legend_rows(ui: &mut Ui, entries: &[RasterLegend], stops: Option<&RasterStops>, indent: f32, t: &Tokens) {
    for e in entries.iter().take(stops.map_or(40, |s| s.at().len())) {
        match e {
            RasterLegend::Ramp { ramp, invert, high, low } => {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::hover());
                let bar = Rect::from_min_size(pos2(r.min.x + indent + 3.0, r.min.y + 4.0), vec2(14.0, 44.0));
                let n = 22;
                for i in 0..n {
                    let tt = 1.0 - i as f64 / (n - 1) as f64;
                    let c = ramp.at(if *invert { 1.0 - tt } else { tt });
                    let y0 = bar.min.y + bar.height() * i as f32 / n as f32;
                    let y1 = bar.min.y + bar.height() * (i + 1) as f32 / n as f32 + 0.5;
                    ui.painter().rect_filled(Rect::from_min_max(pos2(bar.min.x, y0), pos2(bar.max.x, y1)), 0.0, c32(c));
                }
                ui.painter().rect_stroke(bar, CornerRadius::same(2), Stroke::new(1.0, t.border_strong), egui::StrokeKind::Outside);
                let shown = |v: &str| match v {
                    "Lit" => tl!("Lit").to_string(),
                    "Shaded" => tl!("Shaded").to_string(),
                    other => other.to_string(),
                };
                ui.painter().text(pos2(bar.max.x + 8.0, bar.min.y + 4.0), Align2::LEFT_CENTER, shown(high), regular(11.5), t.text);
                ui.painter().text(pos2(bar.max.x + 8.0, bar.max.y - 4.0), Align2::LEFT_CENTER, shown(low), regular(11.5), t.text);
            }
            RasterLegend::Class { color, label } | RasterLegend::Channel { color, label } => {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
                let sw = Rect::from_center_size(pos2(r.min.x + indent + 10.0, r.center().y), vec2(16.0, 12.0));
                ui.painter().rect_filled(sw, CornerRadius::same(2), c32(*color));
                ui.painter().rect_stroke(sw, CornerRadius::same(2), Stroke::new(1.0, t.border_strong), egui::StrokeKind::Inside);
                let shown = match e {
                    RasterLegend::Channel { color, label } => {
                        let ch = if color.r() > color.g() && color.r() > color.b() {
                            tl!("Red")
                        } else if color.g() > color.b() {
                            tl!("Green")
                        } else {
                            tl!("Blue")
                        };
                        format!("{ch}: {}", band_name(label))
                    }
                    _ => label.clone(),
                };
                ui.painter().text(pos2(sw.max.x + 8.0, r.center().y), Align2::LEFT_CENTER, shown, regular(11.5), t.text);
            }
        }
    }
}

/// The rows of a box of a GRIB record (#3055): the address it was read from (without its keys),
/// the range and the box, in degrees as the extent rows give them.
fn rows_source(rl: &rustgis_engine::map::RasterLayer) -> Vec<(&'static str, String)> {
    let Some(g) = &rl.rows else { return Vec::new() };
    let range = [("first", g.bytes[0].to_string()), ("last", g.bytes[1].to_string())];
    vec![
        ("Read from", rustgis_engine::sources::redact(&g.url)),
        ("Range", crate::i18n::fmt("octets {first} to {last}", &range.each_ref().map(|(k, v)| (*k, v.as_str())))),
        ("Box (west, south, east, north)", g.bbox.map(|v| format!("{v:.4}°")).join(", ")),
    ]
}

/// What a raster layer whose pixels are on their way ([`RasterLayer::loading`]) shows meanwhile:
/// its overview read in place, or its file read off the window as its project opened.
///
/// [`RasterLayer::loading`]: rustgis_engine::map::RasterLayer::loading
pub(crate) fn raster_reading(rl: &rustgis_engine::map::RasterLayer) -> &'static str {
    if rl.reads_in_place() { tl!("Reading in place…") } else { tl!("Reading the file…") }
}

fn raster_details(ui: &mut Ui, rl: &rustgis_engine::map::RasterLayer, t: &Tokens) {
    let Some(d) = rl.preview_ok("showing raster bands in the pane") else {
        // Its pixels are on their way until they land, or fail (said why).
        match &rl.error {
            None if rl.loading() => {
                ui.label(egui::RichText::new(raster_reading(rl)).color(t.text_dim));
            }
            error => {
                ui.label(egui::RichText::new(tl!("The raster's data couldn't be read.")).color(t.red));
                if let Some(e) = error {
                    crate::diagnosticlog::error_line(ui, e, |text| text.size(11.0));
                }
            }
        }
        if let Some(p) = &rl.path {
            ui.label(egui::RichText::new(p).monospace().size(11.0));
        }
        // Where the rows of a box came from, kept whether or not its cells could be read.
        egui::Grid::new("raster_rows_source").num_columns(2).spacing(vec2(12.0, 4.0)).show(ui, |ui| {
            for (k, v) in rows_source(rl) {
                ui.label(egui::RichText::new(tl!(k)).color(t.text_dim));
                ui.add(egui::Label::new(&v).truncate()).on_hover_text(&v);
                ui.end_row();
            }
        });
        return;
    };
    let e = d.extent();
    let unit = if d.crs.is_geographic() { "°" } else { " m" };
    // Read in place, the map draws the full image: its size and cell size, not the overview's.
    let full = d.overview.filter(|_| rl.reads_in_place());
    let (w, h) = full.unwrap_or((d.width, d.height));
    let (cx, cy) = d.cell_size();
    let (cx, cy) = (cx * f64::from(d.width) / f64::from(w.max(1)), cy * f64::from(d.height) / f64::from(h.max(1)));
    let f = rustgis_engine::map::symbology::fmt_num;
    let mut rows = vec![
        ("Size", format!("{w} × {h}")),
        ("Bands", d.band_count().to_string()),
        ("Pixel type", d.data_type.clone()),
        ("Cell size", format!("{} × {}{unit}", f(cx), f(cy))),
        ("Coordinate system", d.crs.label()),
        ("NoData", d.nodata.map(|v| v.to_string()).unwrap_or_else(|| "—".into())),
        ("Symbology", tl!(rl.style.renderer.label()).to_string()),
        ("Stretch", tl!(rl.style.stretch.label()).to_string()),
        ("Source", rl.path.clone().or(rl.file_name.clone()).unwrap_or_else(|| tl!("In project").into())),
        ("West", format!("{:.4}°", e.min_x)),
        ("East", format!("{:.4}°", e.max_x)),
        ("South", format!("{:.4}°", e.min_y)),
        ("North", format!("{:.4}°", e.max_y)),
    ];
    match d.overview {
        // Read in place: the overview is what the layer holds.
        Some(_) if rl.reads_in_place() => {
            rows.insert(
                1,
                (
                    "Read",
                    crate::i18n::fmt(
                        "In place, holding a {w} × {h} overview",
                        &[("w", &d.width.to_string()), ("h", &d.height.to_string())],
                    ),
                ),
            );
        }
        Some((fw, fh)) => rows.insert(1, ("Full size", format!("{fw} × {fh}"))),
        None if rl.reads_in_place() => rows.insert(1, ("Read", tl!("In place").to_string())),
        None => {}
    }
    rows.extend(rows_source(rl));
    let value_w = (ui.available_width() - 140.0).max(80.0);
    egui::Grid::new("raster_details").num_columns(2).striped(true).max_col_width(value_w).spacing(vec2(12.0, 4.0)).show(ui, |ui| {
        for (k, v) in rows {
            ui.label(egui::RichText::new(tl!(k)).color(t.text_dim));
            // Long paths are cut short instead of widening the pane; hover shows them whole.
            ui.add(egui::Label::new(&v).truncate()).on_hover_text(&v);
            ui.end_row();
        }
    });
    ui.add_space(8.0);
    ui.label(egui::RichText::new(tl!("Statistics")).font(semibold(12.5)));
    let f = rustgis_engine::map::symbology::fmt_num;
    egui::Grid::new("raster_stats").num_columns(5).striped(true).spacing(vec2(10.0, 4.0)).show(ui, |ui| {
        for h in ["Band", "Min", "Max", "Mean", "Std. Dev."] {
            ui.label(egui::RichText::new(tl!(h)).size(11.0).color(t.text_dim));
        }
        ui.end_row();
        for b in d.bands.iter().take(64) {
            ui.label(egui::RichText::new(band_name(&b.name)).size(11.5));
            for v in [b.stats.min, b.stats.max, b.stats.mean, b.stats.std_dev] {
                ui.label(egui::RichText::new(f(v)).size(11.5).monospace());
            }
            ui.end_row();
        }
    });
}

/// A Min and Max for each colour channel of an RGB layer: a stretch to the bands' own minimum and
/// maximum or to bounds of your own, which an edit turns it into. Edits are kept here until every
/// pair is valid, so the layer's values don't snap back.
fn rgb_stretch_bounds(app: &mut RustGisApp, ui: &mut Ui, layer: impl std::hash::Hash + std::fmt::Debug, t: &Tokens, shown: [[f64; 2]; 3]) {
    type Bounds = [[f64; 2]; 3];
    let key = ui.scope_id().with(("custom_stretch_rgb", layer));
    let pending = ui.data(|d| d.get_temp::<(Bounds, Bounds)>(key)).filter(|(base, _)| *base == shown);
    let mut edit = pending.map_or(shown, |(_, e)| e);
    let (mut done, mut changed) = (false, false);
    for (name, pair) in [tl!("Red"), tl!("Green"), tl!("Blue")].into_iter().zip(edit.iter_mut()) {
        let [mut lo, mut hi] = *pair;
        let speed = ((hi - lo).abs() / 200.0).clamp(1e-6, 1e6);
        let typed_from = [lo, hi];
        ui.horizontal(|ui| {
            ui.add_sized([44.0, 18.0], egui::Label::new(name));
            let input_label = ui.label(tl!("Min"));
            let a = ui.add(egui::DragValue::new(&mut lo).update_while_editing(false).speed(speed)).labelled_by(input_label.id);
            let input_label = ui.label(tl!("Max"));
            let b = ui.add(egui::DragValue::new(&mut hi).update_while_editing(false).speed(speed)).labelled_by(input_label.id);
            // Escape drops a number typed (`widgets::escaped`).
            if crate::widgets::escaped(&a) {
                lo = typed_from[0];
            }
            if crate::widgets::escaped(&b) {
                hi = typed_from[1];
            }
            done |= a.drag_stopped()
                || b.drag_stopped()
                || ((crate::widgets::changed(&a) || crate::widgets::changed(&b)) && !a.dragged() && !b.dragged());
            changed |= crate::widgets::changed(&a) || crate::widgets::changed(&b);
        });
        if !(lo.is_finite() && hi.is_finite() && lo < hi) {
            ui.label(egui::RichText::new(tl!("Min must be less than Max")).size(11.5).color(t.red));
        }
        *pair = [lo, hi];
    }
    let valid = edit.iter().all(|[lo, hi]| lo.is_finite() && hi.is_finite() && lo < hi);
    if valid && done && edit != shown {
        ui.data_mut(|d| d.remove::<(Bounds, Bounds)>(key));
        let col = |i: usize| edit.map(|p| p[i]);
        let _ = app.run("raster.stretch", json!({"type": "custom", "min": col(0), "max": col(1)}));
    } else if changed {
        ui.data_mut(|d| d.insert_temp(key, (shown, edit)));
    }
}

/// Which Shaded Relief setting a row of the Symbology pane is (#3999): the key its hover text, slider and
/// command key are told apart by.
mod relief_row {
    pub const AZIMUTH: u8 = 0;
    pub const ALTITUDE: u8 = 1;
    pub const Z_FACTOR: u8 = 2;
    pub const SHADOW: u8 = 3;
    pub const SKY: u8 = 4;
    pub const FILL: u8 = 5;
    pub const AMBIENT: u8 = 6;
    pub const SOFTNESS: u8 = 7;
    pub const AERIAL: u8 = 8;
    pub const TERRAIN: u8 = 9;
    pub const FLATS: u8 = 10;
    pub const FLATS_SIZE: u8 = 11;
    pub const GENERALIZE: u8 = 12;
    pub const TEXTURE: u8 = 13;
    pub const ADAPT: u8 = 14;
}

fn raster_symbology(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, t: &Tokens) {
    ui.label(egui::RichText::new(crate::i18n::shaped(&l.name)).font(semibold(14.0)));
    let Some(rl) = l.raster.clone() else { return };
    let Some(d) = rl.preview_ok("statistics for the pane").cloned() else {
        // Its pixels are on their way until they land, or fail (as Details says).
        if rl.loading() {
            ui.label(egui::RichText::new(raster_reading(&rl)).color(t.text_dim));
        } else {
            ui.label(egui::RichText::new(tl!("The raster's data couldn't be read.")).color(t.red));
        }
        return;
    };
    let style = rl.style.clone();
    ui.add_space(6.0);
    ui.label(egui::RichText::new(tl!("Primary symbology")).size(11.5).color(t.text_dim));
    let has_categories = d.bands.first().is_some_and(|b| b.stats.categories.is_some());
    let palette = matches!(d.color, rustgis_engine::data::raster::ColorHint::Palette(_));
    ui.horizontal_wrapped(|ui| {
        for (code, label) in RasterRenderer::KINDS {
            let ok = match code {
                "rgb" => d.band_count() >= 3,
                "unique" => has_categories,
                "colormap" => palette,
                _ => true,
            };
            let icon = match code {
                "stretch" => "stretch",
                "rgb" => "rgb",
                "classify" => "classify",
                "unique" => "unique",
                "colormap" => "raster_layer",
                _ => "relief",
            };
            let sel = style.renderer.code() == code;
            let (r, resp) = ui.allocate_exact_size(vec2(68.0, 56.0), if ok { Sense::click() } else { Sense::hover() });
            let fill = if sel {
                t.checked
            } else if resp.hovered() && ok {
                t.hover
            } else {
                t.pane
            };
            ui.painter().rect_filled(r, CornerRadius::same(6), fill);
            ui.painter().rect_stroke(
                r,
                CornerRadius::same(6),
                Stroke::new(1.0, if sel { t.accent } else { t.border }),
                egui::StrokeKind::Inside,
            );
            let ink = if ok { t.icon } else { t.text_disabled };
            icons::paint(ui.painter(), Rect::from_center_size(pos2(r.center().x, r.min.y + 19.0), vec2(24.0, 24.0)), icon, ink, t.accent);
            let shown = tl!(label);
            let short = if shown.chars().count() > 10 { shown.split(' ').next().unwrap_or(shown) } else { shown };
            ui.painter().text(
                pos2(r.center().x, r.max.y - 11.0),
                Align2::CENTER_CENTER,
                short,
                regular(11.0),
                if ok { t.text } else { t.text_disabled },
            );
            if resp.on_hover_text(shown).clicked() && ok && !sel {
                let _ = app.run("raster.symbology", json!({"type": code}));
            }
        }
    });
    ui.add_space(8.0);
    let bands: Vec<String> = d.bands.iter().map(|b| b.name.clone()).collect();
    let band_combo = |app: &mut RustGisApp, ui: &mut Ui, label: &str, cur: usize, run: &dyn Fn(usize) -> (String, Value)| {
        ui.horizontal(|ui| {
            let input_label = ui.label(tl!(label));
            egui::ComboBox::from_id_salt(("raster_band", label))
                .selected_text(band_name(bands.get(cur).map(String::as_str).unwrap_or("")))
                .width(170.0)
                .show_ui(ui, |ui| {
                    for (i, b) in bands.iter().enumerate() {
                        if ui.selectable_label(i == cur, band_name(b)).clicked() {
                            let (id, p) = run(i);
                            let _ = app.run(&id, p);
                        }
                    }
                })
                .response
                .labelled_by(input_label.id);
        });
    };
    match &style.renderer {
        RasterRenderer::Stretch { band, ramp, invert, stops } => {
            let code = style.renderer.code();
            band_combo(app, ui, "Band", *band, &|i| ("raster.symbology".into(), json!({"type": code, "band": i + 1})));
            ramp_picker(app, ui, ramp, t);
            stops_note(ui, stops.as_ref(), t);
            let mut inv = *invert;
            if ui.add_enabled(stops.is_none(), egui::Checkbox::new(&mut inv, tl!("Invert color scheme"))).changed() {
                let _ = app.run("raster.symbology", json!({"type": "stretch", "invert": inv, "ramp": ramp.name()}));
            }
        }
        RasterRenderer::Rgb { red, green, blue } => {
            for (label, key, cur) in [("Red", "red", *red), ("Green", "green", *green), ("Blue", "blue", *blue)] {
                band_combo(app, ui, label, cur, &|i| ("raster.bands".into(), json!({ key: i + 1 })));
            }
        }
        RasterRenderer::Classify { band, method, ramp, breaks, classes, .. } => {
            // Older projects kept only the breaks. With none, use one class as a mask change does.
            let k = if *classes > 0 { *classes } else { breaks.len().max(1) };
            let (m, r) = (*method, ramp.name().to_string());
            let manual = m == ClassMethod::Manual;
            // Manual bounds go to another band without the one that closed them at this band's
            // largest value: that band's own closes them again.
            let carried = match breaks.split_last() {
                Some((last, rest)) if !rest.is_empty() && d.bands.get(*band).is_some_and(|b| b.stats.max == *last) => rest,
                _ => breaks.as_slice(),
            };
            band_combo(app, ui, "Band", *band, &|i| {
                let p = if manual {
                    json!({"type": "classify", "band": i + 1, "method": "manual", "breaks": carried})
                } else {
                    json!({"type": "classify", "band": i + 1, "classes": k, "method": format!("{m:?}")})
                };
                ("raster.symbology".into(), p)
            });
            ui.horizontal(|ui| {
                let input_label = ui.label(tl!("Method"));
                egui::ComboBox::from_id_salt("raster_method")
                    .selected_text(tl!(method.label()))
                    .width(180.0)
                    .show_ui(ui, |ui| {
                        for mm in methods_by_name() {
                            if ui.selectable_label(mm == m, tl!(mm.label())).clicked() {
                                // Manual starts from the current breaks, so switching to it changes nothing.
                                let p = if mm == ClassMethod::Manual {
                                    json!({"type": "classify", "method": "manual", "ramp": r})
                                } else {
                                    json!({"type": "classify", "method": format!("{mm:?}"), "classes": k, "ramp": r})
                                };
                                let _ = app.run("raster.symbology", p);
                            }
                        }
                    })
                    .response
                    .labelled_by(input_label.id);
            });
            if manual {
                let lo = d.bands.get(*band).map(|b| b.stats.min).filter(|v| v.is_finite()).unwrap_or(0.0);
                let key = format!("raster band {band}");
                manual_breaks(app, ui, &key, breaks, lo, 32, f64::from(f32::MAX), move |app, b| {
                    app.run("raster.symbology", json!({"type": "classify", "method": "manual", "breaks": b, "ramp": r}))
                });
            } else {
                ui.horizontal(|ui| {
                    let input_label = ui.label(tl!("Classes"));
                    let mut kk = k;
                    // Keep an oversized saved count in range even on focus loss. The command checks edits.
                    let count = egui::DragValue::new(&mut kk).update_while_editing(false).range(1..=32.max(k));
                    let resp = ui.add(count).labelled_by(input_label.id);
                    if crate::widgets::changed(&resp) {
                        crate::widgets::one_step_per_press(app, &resp);
                        let _ =
                            app.run("raster.symbology", json!({"type": "classify", "method": format!("{m:?}"), "classes": kk, "ramp": r}));
                    }
                });
            }
            ramp_picker(app, ui, ramp, t);
        }
        RasterRenderer::UniqueValues { band, ramp, values, .. } => {
            band_combo(app, ui, "Band", *band, &|i| ("raster.symbology".into(), json!({"type": "unique", "band": i + 1})));
            ramp_picker(app, ui, ramp, t);
            ui.label(
                egui::RichText::new(crate::i18n::fmt("{n} classes", &[("n", &values.len().to_string())])).size(11.5).color(t.text_dim),
            );
        }
        RasterRenderer::Colormap { .. } => {
            ui.label(egui::RichText::new(tl!("Colors from the raster's own color table.")).size(11.5).color(t.text_dim));
        }
        RasterRenderer::ShadedRelief {
            band,
            ramp,
            azimuth,
            altitude,
            z_factor,
            shadow,
            sky,
            texture,
            fill,
            rock,
            ambient,
            balanced,
            shadow_softness,
            aerial,
            terrain_type,
            flats,
            generalize,
            sun_color,
            shadow_color,
            adapt,
            z_adjust,
            tones,
            rock_hachures: _,
            stops,
        } => {
            use rustgis_engine::map::shadow::{SOFT_EDGE_MAX, SOFT_EDGE_MIN, soft_edge};
            let (az, alt, zf, sh, sk, fl) = (*azimuth, *altitude, *z_factor, *shadow, *sky, *fill);
            let ss = soft_edge(*shadow_softness);
            let am = relief_ambient(*ambient, *balanced);
            let ae = *aerial;
            let tt = *terrain_type;
            let flats = *flats;
            let rp = ramp.as_ref().map(|r| r.name().to_string());
            let stopped = stops.is_some();
            let relief = move |band: usize, az: f64, alt: f64, zf: f64, sh: f64| {
                let mut p = json!({
                    "type": "shadedRelief", "band": band + 1, "azimuth": az, "altitude": alt, "zFactor": zf, "shadow": sh, "sky": sk, "fill": fl
                });
                match &rp {
                    // A ramp or a grey relief would take over from the stops: left out, they stay.
                    _ if stopped => {}
                    Some(r) => p["ramp"] = json!(r),
                    None => p["grey"] = json!(true),
                }
                p
            };
            relief_presets(app, ui, l.id);
            band_combo(app, ui, "Band", *band, &|i| ("raster.symbology".into(), relief(i, az, alt, zf, sh)));
            egui::Grid::new("relief").num_columns(2).spacing(vec2(10.0, 4.0)).show(ui, |ui| {
                let mut rows = vec![
                    ("Azimuth", az, 0.0..=360.0, 1.0, relief_row::AZIMUTH),
                    ("Altitude", alt, 0.0..=90.0, 0.5, relief_row::ALTITUDE),
                    ("Z factor", zf, 0.001..=1000.0, 0.01, relief_row::Z_FACTOR),
                    ("Cast shadows", sh, 0.0..=1.0, 0.01, relief_row::SHADOW),
                    ("Shadow softness", ss, SOFT_EDGE_MIN..=SOFT_EDGE_MAX, 0.1, relief_row::SOFTNESS),
                    ("Sky visibility", sk, 0.0..=1.0, 0.01, relief_row::SKY),
                    ("Fill light", fl, 0.0..=1.0, 0.01, relief_row::FILL),
                    ("Ambient", am, 0.0..=1.0, 0.01, relief_row::AMBIENT),
                    ("Aerial perspective", ae, 0.0..=1.0, 0.01, relief_row::AERIAL),
                    ("Terrain type", tt, -1.0..=1.0, 0.01, relief_row::TERRAIN),
                    ("Flat-area detail", flats.map_or(0.0, |f| f.amount), 0.0..=1.0, 0.01, relief_row::FLATS),
                ];
                // Its neighbourhood, once it is on, right below it.
                if let Some(f) = flats {
                    rows.push(("Flat-area size", f64::from(f.size), 1.0..=f64::from(Flats::MAX_SIZE), 1.0, relief_row::FLATS_SIZE));
                }
                rows.push(("Generalise", *generalize, 0.0..=GENERALIZE_MAX, 1.0, relief_row::GENERALIZE));
                rows.push(("Texture", *texture, 0.0..=1.0, 0.01, relief_row::TEXTURE));
                rows.push(("Adapt light to landforms", *adapt, 0.0..=rustgis_engine::map::adapt::ADAPT_MAX, 0.5, relief_row::ADAPT));
                for (label, v, range, speed, which) in rows {
                    let input_label = ui.label(tl!(label));
                    // The slider leaves room for its value box in what the label leaves, so the pane isn't
                    // wider than with boxes alone (#3999).
                    const VALUE: f32 = 70.0;
                    ui.spacing_mut().slider_width = (ui.available_width() - VALUE).clamp(40.0, 150.0);
                    let mut x = v;
                    // Kept across a drag until it is let go (#607).
                    let drag = Dragged::lend(ui, egui::Id::unique(("relief_drag", l.id, which)), &mut x);
                    // A saved value past an end of the range is shown as it is: the default clamping would
                    // call it a change and send the end as the pane is opened.
                    let slider = egui::Slider::new(&mut x, range.clone())
                        .update_while_editing(false)
                        .clamping(egui::SliderClamping::Edits)
                        .drag_value_speed(speed)
                        .max_decimals(3);
                    let slider = match which {
                        relief_row::AZIMUTH | relief_row::ALTITUDE | relief_row::SOFTNESS | relief_row::ADAPT => slider.suffix("°"),
                        // Its smallest values need more decimals than the box shows elsewhere: a slider rounds
                        // what is typed or set to them.
                        relief_row::Z_FACTOR => slider.logarithmic(true).max_decimals(6),
                        relief_row::FLATS_SIZE => slider.integer(),
                        relief_row::GENERALIZE => slider.logarithmic(true).smallest_positive(1.0).suffix(" m"),
                        _ => slider,
                    };
                    let r = ui.add(slider).labelled_by(input_label.id);
                    let r = match which {
                        relief_row::SHADOW => r.on_hover_text(tl!("How dark the shadows the terrain casts are, from 0 (none) to 1, for the sun set above")),
                        relief_row::SKY => r.on_hover_text(tl!(
                            "How much the sky each cell sees, over the terrain around it, scales its ambient light, from 0 (not at all) to 1"
                        )),
                        relief_row::FILL => r.on_hover_text(tl!(
                            "A light from the side opposite the sun that lightens the slopes turned toward it, from 0 (none) to 1"
                        )),
                        relief_row::AMBIENT => r.on_hover_text(tl!("The share of the colour a slope turned fully from the sun keeps, from 0 to 1")),
                        relief_row::SOFTNESS => r.on_hover_text(tl!(
                            "How soft the edges of the cast shadows are: half the sun's apparent size, from 0.5° (crisp) to 15°"
                        )),
                        relief_row::AERIAL => r.on_hover_text(tl!(
                            "Low ground, by its height on the stretch, lit with less contrast and hazed, so the high ground stands out, from 0 (none) to 1"
                        )),
                        relief_row::TERRAIN => r.on_hover_text(tl!(
                            "How the sun lights slopes gentler or steeper than 30°: above 0 brings out low hills, below 0 stresses steep ground, from -1 to 1"
                        )),
                        relief_row::FLATS => r.on_hover_text(tl!(
                            "Levees, terraces and shallow channels on ground flatter than 4°, lit by their height above the ground around them, from 0 (none) to 1"
                        )),
                        relief_row::FLATS_SIZE => r.on_hover_text(tl!("How many cells around each cell its height is compared with, from 1 to 32")),
                        relief_row::GENERALIZE => r.on_hover_text(tl!(
                            "Lights the relief from its heights smoothed over this many metres, so gullies fade and valleys and ranges stay; the colours keep each cell's height. 0 (none) to 10 000"
                        )),
                        relief_row::TEXTURE => r.on_hover_text(tl!(
                            "Darkens valleys and keeps ridges in the sun by the terrain's texture (its drainage and ridges, at every scale, with no light direction), from 0 (none) to 1"
                        )),
                        relief_row::ADAPT => r.on_hover_text(tl!(
                            "Turns the light, at most this many degrees, toward the faces of the major landforms, so a ridge along the light is lit across rather than lost; 0 (one light) to 45"
                        )),
                        _ => r,
                    };
                    // A slider let go places its value where the pointer is let go, which may have moved in
                    // the same frame: kept over the value held from the frame before.
                    let released = r.drag_stopped().then_some(x);
                    let settled = drag.settled(ui, &r, &mut x);
                    if let Some(at) = released {
                        x = at;
                    }
                    // egui adds an arrow key's step after it clamps to the range: kept in it here,
                    // so a step past an end sends the end, not a value the command refuses.
                    // Leaving the box commits its text, which it clamps to the range: on a saved value past an end
                    // that lands on the end without an edit, and isn't sent. Whether anything was typed while the
                    // box had focus tells that apart from typing that very end, which is sent.
                    let typed_key = egui::Id::unique(("relief_typed", l.id, which));
                    if r.gained_focus() {
                        ui.data_mut(|d| d.remove::<bool>(typed_key));
                    }
                    if (r.has_focus() || r.lost_focus())
                        && ui.input(|i| {
                            i.events.iter().any(|e| {
                                matches!(
                                    e,
                                    egui::Event::Text(_)
                                        | egui::Event::Paste(_)
                                        | egui::Event::Cut
                                        | egui::Event::Ime(egui::ImeEvent::Commit(_))
                                        | egui::Event::Key {
                                            key: egui::Key::Backspace | egui::Key::Delete | egui::Key::ArrowUp | egui::Key::ArrowDown,
                                            pressed: true,
                                            ..
                                        }
                                )
                            })
                        })
                    {
                        ui.data_mut(|d| d.insert_temp(typed_key, true));
                    }
                    let typed = r.lost_focus() && ui.data_mut(|d| d.remove_temp::<bool>(typed_key)).unwrap_or(false);
                    // Left with nothing typed, the box commits the text it showed: the end of the range for a
                    // value past it, or the value cut to the decimals shown. Neither is an edit.
                    let left_as_it_was = r.lost_focus() && !typed && !r.drag_stopped();
                    let edited = x != v && !left_as_it_was;
                    let x = x.clamp(*range.start(), *range.end());
                    if settled && edited && x != v {
                        relief_edit(app, l.id, |p| match which {
                            relief_row::AZIMUTH => p["azimuth"] = json!(x),
                            relief_row::ALTITUDE => p["altitude"] = json!(x),
                            relief_row::Z_FACTOR => p["zFactor"] = json!(x),
                            relief_row::SHADOW => p["shadow"] = json!(x),
                            relief_row::SKY => p["sky"] = json!(x),
                            relief_row::FILL => p["fill"] = json!(x),
                            relief_row::AMBIENT => p["ambient"] = json!(x),
                            relief_row::SOFTNESS => p["shadowSoftness"] = json!(x),
                            relief_row::AERIAL => p["aerial"] = json!(x),
                            relief_row::TERRAIN => p["terrain"] = json!(x),
                            relief_row::FLATS => p["flats"] = if x > 0.0 { json!({"amount": x}) } else { json!(false) },
                            relief_row::FLATS_SIZE => p["flats"] = json!({"size": x.round()}),
                            relief_row::GENERALIZE => p["generalize"] = json!(x),
                            relief_row::TEXTURE => p["texture"] = json!(x),
                            relief_row::ADAPT => p["adapt"] = json!(x),
                            _ => {}
                        });
                    }
                    ui.end_row();
                }
            });
            let mut on = *balanced;
            if ui
                .checkbox(&mut on, tl!("Balanced light"))
                .on_hover_text(tl!("Flat ground keeps the ramp's colour and slopes facing the sun brighten"))
                .changed()
            {
                relief_edit(app, l.id, |p| p["balanced"] = json!(on));
            }
            let mut scaled = z_adjust.is_some();
            ui.horizontal(|ui| {
                if ui
                    .checkbox(&mut scaled, tl!("Adjust Z factor to the scale"))
                    .on_hover_text(tl!(
                        "The Z factor grows as the map zooms out, so the relief doesn't flatten. Turning it off forgets a power and pixel factor set by a command"
                    ))
                    .changed()
                {
                    relief_edit(app, l.id, |p| p["zScaling"] = json!(if scaled { "adjusted" } else { "none" }));
                }
                let m = app.session.map();
                let (width, height) = app.session.view_size;
                let view = rustgis_engine::render::View { width, height, pixels_per_point: 1.0, camera: m.camera, sky: false };
                if let Some(z) = m.layer(l.id).and_then(|l| rustgis_engine::render::relief_z_factor(m, l, &view)) {
                    let text = crate::i18n::fmt("× {z} at this scale", &[("z", &format!("{z:.2}"))]);
                    ui.label(egui::RichText::new(text).size(11.5).color(t.text_dim));
                }
            });
            rock_on_slopes(app, ui, l.id, *rock);
            coloured_light(app, ui, l.id, (*sun_color, *shadow_color));
            relief_tones_row(app, ui, l.id, *tones);
            let mut tint = ramp.is_some() || stopped;
            if ui.checkbox(&mut tint, tl!("Tint by elevation")).changed() {
                relief_edit(app, l.id, |p| {
                    if tint {
                        p["ramp"] = json!("Terrain");
                        p["grey"] = json!(false);
                        // A ramp colors the relief as tones do: it takes over.
                        p["tones"] = Value::Null;
                    } else {
                        p["grey"] = json!(true);
                    }
                });
            }
            if let Some(r) = ramp {
                ramp_picker(app, ui, r, t);
            }
            stops_note(ui, stops.as_ref(), t);
        }
    }
    if !matches!(style.renderer, RasterRenderer::Colormap { .. } | RasterRenderer::UniqueValues { .. } | RasterRenderer::Classify { .. }) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let input_label = ui.label(tl!("Stretch type"));
            egui::ComboBox::from_id_salt("raster_stretch")
                .selected_text(tl!(style.stretch.label()))
                .width(170.0)
                .show_ui(ui, |ui| {
                    for (code, label) in Stretch::KINDS {
                        if ui.selectable_label(style.stretch.code() == code, tl!(label)).clicked() {
                            let _ = app.run("raster.stretch", json!({"type": code}));
                        }
                    }
                })
                .response
                .labelled_by(input_label.id);
        });
        match style.stretch {
            Stretch::PercentClip { low, high } => {
                ui.horizontal(|ui| {
                    let (mut lo, mut hi) = (low, high);
                    // Each kept across a drag until it is let go (#607); both are sent together.
                    let input_label = ui.label(tl!("Min %"));
                    let drag = Dragged::lend(ui, egui::Id::unique(("percent_clip_drag", l.id, "low")), &mut lo);
                    let a = ui
                        .add(egui::DragValue::new(&mut lo).update_while_editing(false).range(0.0..=49.0).speed(0.1).max_decimals(2))
                        .labelled_by(input_label.id);
                    let low_settled = drag.settled(ui, &a, &mut lo);
                    let input_label = ui.label(tl!("Max %"));
                    let drag = Dragged::lend(ui, egui::Id::unique(("percent_clip_drag", l.id, "high")), &mut hi);
                    let b = ui
                        .add(egui::DragValue::new(&mut hi).update_while_editing(false).range(0.0..=49.0).speed(0.1).max_decimals(2))
                        .labelled_by(input_label.id);
                    let high_settled = drag.settled(ui, &b, &mut hi);
                    if (low_settled || high_settled) && (lo != low || hi != high) {
                        let _ = app.run("raster.stretch", json!({"type": "percentClip", "low": lo, "high": hi}));
                    }
                });
            }
            Stretch::Custom { .. } | Stretch::MinMax if matches!(style.renderer, RasterRenderer::Rgb { .. }) => {
                let masked = rl.masked_stats();
                let shown: [[f64; 2]; 3] = std::array::from_fn(|i| {
                    let band = style.renderer.bands().get(i).copied().unwrap_or(0);
                    let stats = masked.as_ref().and_then(|m| m.get(i)).or_else(|| d.bands.get(band).map(|b| &b.stats));
                    stats.map_or([0.0, 1.0], |st| {
                        let n = Normalizer::for_channel(style.stretch, i, st, &d.data_type);
                        [n.lo, n.hi]
                    })
                });
                rgb_stretch_bounds(app, ui, l.id, t, shown);
            }
            Stretch::Custom { min, max, .. } => {
                // Edits are kept here until both bounds are valid, so the layer's values don't snap back.
                // They remember the layer's bounds they started from, and go stale when those change.
                let key = ui.scope_id().with(("custom_stretch", l.id));
                let pending = ui.data(|d| d.get_temp::<([f64; 2], [f64; 2])>(key)).filter(|(base, _)| *base == [min, max]);
                let [mut lo, mut hi] = pending.map_or([min, max], |(_, edit)| edit);
                let speed = ((max - min).abs() / 200.0).clamp(1e-6, 1e6);
                let typed_from = [lo, hi];
                ui.horizontal(|ui| {
                    let input_label = ui.label(tl!("Min"));
                    let a = ui.add(egui::DragValue::new(&mut lo).update_while_editing(false).speed(speed)).labelled_by(input_label.id);
                    let input_label = ui.label(tl!("Max"));
                    let b = ui.add(egui::DragValue::new(&mut hi).update_while_editing(false).speed(speed)).labelled_by(input_label.id);
                    // Escape drops a number typed (`widgets::escaped`).
                    if crate::widgets::escaped(&a) {
                        lo = typed_from[0];
                    }
                    if crate::widgets::escaped(&b) {
                        hi = typed_from[1];
                    }
                    let done = a.drag_stopped()
                        || b.drag_stopped()
                        || ((crate::widgets::changed(&a) || crate::widgets::changed(&b)) && !a.dragged() && !b.dragged());
                    if lo.is_finite() && hi.is_finite() && lo < hi && done {
                        ui.data_mut(|d| d.remove::<([f64; 2], [f64; 2])>(key));
                        let _ = app.run("raster.stretch", json!({"type": "custom", "min": lo, "max": hi}));
                    } else if crate::widgets::changed(&a) || crate::widgets::changed(&b) {
                        ui.data_mut(|d| d.insert_temp(key, ([min, max], [lo, hi])));
                    }
                });
                if !(lo.is_finite() && hi.is_finite() && lo < hi) {
                    ui.label(egui::RichText::new(tl!("Min must be less than Max")).size(11.5).color(t.red));
                }
            }
            Stretch::StandardDeviation { n } => {
                ui.horizontal(|ui| {
                    let mut nn = n;
                    let input_label = ui.label(tl!("Deviations"));
                    // Kept across a drag until it is let go (#607).
                    let drag = Dragged::lend(ui, egui::Id::unique(("deviations_drag", l.id)), &mut nn);
                    let a = ui
                        .add(egui::DragValue::new(&mut nn).update_while_editing(false).range(0.1..=10.0).speed(0.05).max_decimals(2))
                        .labelled_by(input_label.id);
                    if drag.settled(ui, &a, &mut nn) && nn != n {
                        let _ = app.run("raster.stretch", json!({"type": "standardDeviation", "n": nn}));
                    }
                });
            }
            _ => {}
        }
        let mut dra = style.dra;
        if ui.checkbox(&mut dra, tl!("Dynamic range adjustment (stretch the pixels in view)")).changed() {
            let _ = app.run("raster.dra", json!({"on": dra}));
        }
    }
    ui.horizontal(|ui| {
        let input_label = ui.label(tl!("Resampling"));
        egui::ComboBox::from_id_salt("raster_resampling")
            .selected_text(tl!(style.resampling.label()))
            .width(170.0)
            .show_ui(ui, |ui| {
                for r in Resampling::ALL {
                    if ui.selectable_label(r == style.resampling, tl!(r.label())).clicked() {
                        let _ = app.run("raster.resampling", json!({"type": format!("{r:?}")}));
                    }
                }
            })
            .response
            .labelled_by(input_label.id);
    });
    if matches!(style.renderer, RasterRenderer::Stretch { .. }) {
        raster_default_buttons(app, ui, &style);
    }
    raster_masking(app, ui, l, &d, &style, t);
    raster_curve(app, ui, l, &d, &style, t);
    ui.add_space(6.0);
    if style.renderer.draws_classes() {
        raster_class_list(app, ui, l, &rl, t);
    } else {
        egui::Frame::NONE.stroke(Stroke::new(1.0, t.border)).corner_radius(CornerRadius::same(6)).inner_margin(egui::Margin::same(6)).show(
            ui,
            |ui| {
                ui.set_width(ui.available_width());
                raster_legend_rows(ui, &rl.legend(), style.renderer.stops(), 2.0, t);
            },
        );
    }
    ui.add_space(10.0);
    ui.separator();
    ui.label(egui::RichText::new(tl!("Layer")).size(11.5).color(t.text_dim));
    transparency_row(app, ui, l);
}

/// Editable class rows for a raster's Unique Values, Colormap or Classify renderer (#889): each
/// row carries an RGBA colour picker button (with drag preview and one undo step on release) and
/// an editable legend label field.
fn raster_class_list(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, rl: &rustgis_engine::map::RasterLayer, t: &Tokens) {
    let (rows, unlisted) = rl.class_rows_limited(rustgis_engine::map::raster::MAX_UNIQUE_VALUES);
    if rows.is_empty() && unlisted == 0 {
        return;
    }
    let kind_code = rl.style.renderer.code();
    let class_scope = |class: &ClassRef| -> (usize, Option<(u64, u64)>) {
        match (&rl.style.renderer, class) {
            (RasterRenderer::Classify { band, breaks, .. }, ClassRef::Index(i)) => (*band, classify_class_bounds(rl, *band, breaks, *i)),
            (RasterRenderer::UniqueValues { band, .. }, _) => (*band, None),
            _ => (0, None),
        }
    };
    egui::Frame::NONE.stroke(Stroke::new(1.0, t.border)).corner_radius(CornerRadius::same(6)).inner_margin(egui::Margin::same(6)).show(
        ui,
        |ui| {
            ui.set_width(ui.available_width());
            for row in &rows {
                let class_param = match &row.class {
                    ClassRef::Value(v) => json!({"value": v}),
                    ClassRef::Index(i) => json!({"index": i}),
                    ClassRef::Other => json!({"other": true}),
                };
                let with = |key: &str, v: Value| {
                    let mut p = class_param.clone();
                    if let Some(o) = p.as_object_mut() {
                        o.insert("layer".into(), json!(l.id));
                        o.insert(key.into(), v);
                    }
                    p
                };
                ui.horizontal(|ui| {
                    let (response, picked) = crate::widgets::rgba_button(ui, row.color);
                    response.on_hover_text(tl!("Class color"));
                    if let Some(color) = picked {
                        let params = with("color", json!(color.hex8()));
                        let mut dragging = app.class_color_drag.take();
                        if let Some(other) = dragging.take_if(|d| !d.same_target(app, l.id, &row.class)) {
                            apply_class_color_drag(app, other);
                        }
                        if ui.input(|i| i.pointer.primary_down()) || dragging.is_some() {
                            let before = dragging
                                .map(|d| d.before)
                                .or_else(|| RasterClassColorBefore::capture(rl, &row.class).map(ClassColorBefore::Raster));
                            if let Some(before) = before {
                                if let Some(layer) = app.session.map_mut().layer_mut(l.id)
                                    && let Some(raster) = &mut layer.raster
                                {
                                    let _ = raster.set_class_style(&row.class, Some(color), None);
                                }
                                app.session.revision = app.session.revision.wrapping_add(1);
                                app.class_color_drag = Some(ClassColorDrag {
                                    opened: app.session.opened,
                                    map: app.session.map().instance_id(),
                                    layer: l.id,
                                    class: row.class.clone(),
                                    preview: color,
                                    params,
                                    before,
                                    viewport: ui.ctx().viewport_id(),
                                });
                            } else {
                                run_class_style(app, params);
                            }
                        } else {
                            run_class_style(app, params);
                        }
                    }
                    // Bind label drafts to the band, class bounds and committed baseline label,
                    // and keep a draft only once the user has changed the text. That way an
                    // external edit (or band/break change) invalidates any stale draft instead of
                    // being overwritten when focus leaves the field.
                    type LabelDraft = ((usize, Option<(u64, u64)>), String, String);
                    let scope = class_scope(&row.class);
                    let layer_key = crate::labelpane::layer_key(app, l);
                    let class_key = class_param.to_string();
                    let id = egui::Id::unique(("raster_class_label", layer_key, kind_code, scope, &class_key));
                    let typing = egui::Id::unique(("raster_class_label_typing", layer_key, kind_code, &class_key));
                    let saved_draft = match ui.data(|d| d.get_temp::<LabelDraft>(typing)) {
                        Some((saved_scope, baseline, draft)) if saved_scope == scope && baseline == row.label => Some(draft),
                        Some(_) => {
                            ui.data_mut(|d| d.remove::<LabelDraft>(typing));
                            None
                        }
                        None => None,
                    };
                    let has_draft = saved_draft.is_some();
                    let mut buf = saved_draft.unwrap_or_else(|| row.label.clone());
                    let r = ui
                        .add(egui::TextEdit::singleline(&mut buf).id(id).char_limit(MAX_LABEL).desired_width(ui.available_width()))
                        .on_hover_text(tl!("Legend label. Clear it to show the value again."));
                    if r.lost_focus() {
                        ui.data_mut(|d| d.remove::<LabelDraft>(typing));
                        if (has_draft || r.changed()) && !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                            let text = normalize_label(&buf);
                            let changed = text != normalize_label(&row.label) && (row.custom_label || !text.is_empty());
                            if changed {
                                run_class_style(app, with("label", json!(buf)));
                            }
                        }
                    } else if r.has_focus() {
                        if buf != row.label {
                            ui.data_mut(|d| d.insert_temp(typing, (scope, row.label.clone(), buf)));
                        } else {
                            ui.data_mut(|d| d.remove::<LabelDraft>(typing));
                        }
                    } else {
                        ui.data_mut(|d| d.remove::<LabelDraft>(typing));
                    }
                });
            }
            if unlisted > 0 {
                let note = if unlisted == 1 {
                    tl!("1 more class isn't listed: the list's limit doesn't change how it's drawn").to_string()
                } else {
                    crate::i18n::fmt(
                        "{n} more classes aren't listed: the list's limit doesn't change how they're drawn",
                        &[("n", &unlisted.to_string())],
                    )
                };
                ui.label(egui::RichText::new(note).size(11.5).color(t.text_dim));
            }
        },
    );
}

/// Shaded Relief presets (#3150): apply one, built in or saved, to the layer's light; save its light
/// under a name, kept with the app's preferences; remove one saved.
fn relief_presets(app: &mut RustGisApp, ui: &mut Ui, layer: u32) {
    use rustgis_engine::cmd::relief_presets::BUILT_IN;
    let saved: Vec<String> = app.session.relief_presets.keys().cloned().collect();
    let stopped = app.session.map().layer(layer).and_then(|l| l.raster.as_ref()).is_some_and(|r| r.style.renderer.stops().is_some());
    ui.horizontal_wrapped(|ui| {
        let input_label = ui.label(tl!("Preset"));
        egui::ComboBox::from_id_salt(("relief_preset", layer))
            .selected_text(tl!("Apply…"))
            .width(150.0)
            .show_ui(ui, |ui| {
                for (id, label, _) in BUILT_IN {
                    // The labels as literals the catalogues can find; one added later without an
                    // arm here still shows its label, untranslated.
                    let label = match *id {
                        "classic" => tl!("Classic"),
                        "alpine" => tl!("Alpine"),
                        "plain" => tl!("Plain"),
                        "softPrint" => tl!("Soft for print"),
                        "rollingHills" => tl!("Rolling hills (humid tropics)"),
                        "coastalEscarpment" => tl!("Coastal plain and escarpment"),
                        _ => tl_raw!(*label),
                    };
                    if ui.selectable_label(false, label).clicked()
                        && let Err(e) = app.run("raster.reliefPreset", json!({"layer": layer, "preset": id}))
                    {
                        app.session.notify(e, true);
                    }
                }
                if !saved.is_empty() {
                    ui.separator();
                    for name in &saved {
                        // Refused (a preset this version can't use, say): said, not passed over.
                        if ui.selectable_label(false, name).clicked()
                            && let Err(e) = app.run("raster.reliefPreset", json!({"layer": layer, "preset": name}))
                        {
                            app.session.notify(e, true);
                        }
                    }
                }
            })
            .response
            .labelled_by(input_label.id)
            .on_hover_text(if app.session.relief_presets.values().any(|p| p.get("stops").is_some()) {
                tl!("Lights the relief with a preset's sun, Z factor, shadows, sky and other light settings; its colors stay, unless the preset holds colors at fixed values")
            } else {
                tl!("Lights the relief with a preset's sun, Z factor, shadows, sky and other light settings; its colours stay")
            });
    });
    ui.horizontal_wrapped(|ui| {
        // The name typed is kept here until it is saved.
        // Layer ids repeat from map to map: the draft is the map's own.
        let key = egui::Id::unique(("relief_preset_name", app.session.map().instance_id(), layer));
        let mut name = ui.data(|m| m.get_temp::<String>(key)).unwrap_or_default();
        ui.add(egui::TextEdit::singleline(&mut name).hint_text(tl!("Preset name")).desired_width(120.0));
        let save = ui.add_enabled(!name.trim().is_empty(), egui::Button::new(tl!("Save Preset"))).on_hover_text(if stopped {
            tl!("Saves this relief's light and its colors at fixed values under the name, for any map")
        } else {
            tl!("Saves this relief's light under the name, for any map")
        });
        if save.clicked() {
            // A refusal (a built-in name, one held by a preset this version can't use, the limit)
            // is said, and the name stays in the box to change.
            match app.run("raster.saveReliefPreset", json!({"layer": layer, "save": name.trim()})) {
                Ok(_) => name.clear(),
                Err(e) => app.session.notify(e, true),
            }
        }
        ui.data_mut(|m| m.insert_temp(key, name));
        if !saved.is_empty() {
            crate::widgets::menu_button(ui, tl!("Remove Preset"), egui::PopupCloseBehavior::CloseOnClick, |ui| {
                for gone in &saved {
                    if ui.button(gone).clicked() {
                        if let Err(e) = app.run("raster.saveReliefPreset", json!({"remove": gone})) {
                            app.session.notify(e, true);
                        }
                        ui.close();
                    }
                }
            });
        }
    });
}

/// A Shaded Relief layer's light as `raster.symbology` takes it, read from the layer as it is now,
/// not as the pane read it at the start of the frame: a control that changes one setting then
/// doesn't put back a value another applied earlier in the same frame, such as a typed value
/// committed as the click on a check box takes its field's focus (#3919). The keys are those the
/// command doesn't keep when they are left out (the band, the azimuth and altitude, the Z factor
/// and the ramp), with the shadows, sky and fill light; the sun colours are left out, so they stay. None for a layer that isn't a Shaded Relief now.
fn relief_now(app: &RustGisApp, layer: u32) -> Option<Value> {
    let rl = app.session.map().layer(layer)?.raster.as_ref()?;
    let RasterRenderer::ShadedRelief { band, ramp, azimuth, altitude, z_factor, shadow, sky, fill, stops, .. } = &rl.style.renderer else {
        return None;
    };
    let mut p = json!({
        "type": "shadedRelief", "band": band + 1, "azimuth": azimuth, "altitude": altitude, "zFactor": z_factor, "shadow": shadow, "sky": sky, "fill": fill
    });
    match ramp {
        // Left out, stops and the ramp under them stay (#4002).
        _ if stops.is_some() => {}
        Some(r) => p["ramp"] = json!(r.name()),
        None => p["grey"] = json!(true),
    }
    Some(p)
}

/// Runs `raster.symbology` with the layer's light as it is now ([`relief_now`]), changed by
/// `edit`. Nothing when the layer isn't a Shaded Relief now: another control changed its renderer
/// earlier in the frame, and a relief sent now would put it back (#3919).
fn relief_edit(app: &mut RustGisApp, layer: u32, edit: impl FnOnce(&mut Value)) {
    let Some(mut p) = relief_now(app, layer) else { return };
    edit(&mut p);
    let _ = app.run("raster.symbology", p);
}

/// Shaded Relief's Rock on steep slopes (#1913): a check box and, when it is on, the slopes in
/// degrees the rock colour starts and ends at and the colour, sent with the layer's light as it is
/// when a control changes ([`relief_edit`]).
fn rock_on_slopes(app: &mut RustGisApp, ui: &mut Ui, layer: u32, rock: Option<Rock>) {
    let send = |app: &mut RustGisApp, rock: Value| relief_edit(app, layer, |p| p["rock"] = rock);
    let mut on = rock.is_some();
    if ui
        .checkbox(&mut on, tl!("Rock on steep slopes"))
        .on_hover_text(tl!("Tints steep ground toward a rock colour before the light shades it, by the ground's own slope"))
        .changed()
    {
        send(app, if on { json!({}) } else { json!(false) });
    }
    // Turned off, its controls aren't drawn even in this frame, where the rock read at its start
    // is still on: one of them sending the rock now would turn it on again (#3919).
    if !on {
        return;
    }
    let Some(rock) = rock else { return };
    egui::Grid::new(("relief_rock", layer)).num_columns(2).spacing(vec2(10.0, 4.0)).show(ui, |ui| {
        for (label, v, which) in [("From", rock.from, 0), ("To", rock.to, 1)] {
            let input_label = ui.label(tl!(label));
            let mut x = v;
            // Kept across a drag until it is let go (#607).
            let drag = Dragged::lend(ui, egui::Id::unique(("relief_rock_drag", layer, which)), &mut x);
            let r = ui
                .add(egui::DragValue::new(&mut x).update_while_editing(false).range(0.0..=90.0).speed(0.5).max_decimals(1).suffix("°"))
                .labelled_by(input_label.id);
            if drag.settled(ui, &r, &mut x) && x != v {
                // The other end moves along rather than cross it, from where it is now: the other
                // field may have changed it earlier in the frame. A rock turned off earlier in the
                // frame stays off: nothing is sent.
                let Some(RasterRenderer::ShadedRelief { rock: Some(rock), .. }) =
                    app.session.map().layer(layer).and_then(|l| l.raster.as_ref()).map(|r| r.style.renderer.clone())
                else {
                    ui.end_row();
                    continue;
                };
                let (from, to) =
                    if which == 0 { (x.min(89.0), rock.to.max(x.min(89.0) + 1.0)) } else { (rock.from.min(x.max(1.0) - 1.0), x.max(1.0)) };
                send(app, json!({"from": from, "to": to}));
            }
            ui.end_row();
        }
        let input_label = ui.label(tl!("Color"));
        let mut c = egui::Color32::from_rgb(rock.color.r(), rock.color.g(), rock.color.b());
        let resp = crate::widgets::opaque_color_button(ui, &mut c).labelled_by(input_label.id);
        if resp.changed() {
            crate::widgets::one_step_per_press(app, &resp);
            send(app, json!({"color": rustgis_engine::map::Rgba::rgb(c.r(), c.g(), c.b()).hex()}));
        }
        ui.end_row();
    });
}

/// Shaded Relief's coloured light (#3772): a check box, on with a warm sun and a cool shadow (the
/// tones of a hand-finished relief map), and when on a colour for each. On a grey relief the
/// colours change the light's hue, not its brightness. Sent with the layer's light as it is when
/// a control changes ([`relief_edit`]); a picker sends only its own colour, as the command keeps
/// the other.
fn coloured_light(
    app: &mut RustGisApp,
    ui: &mut Ui,
    layer: u32,
    (sun, shadow): (Option<rustgis_engine::map::Rgba>, Option<rustgis_engine::map::Rgba>),
) {
    let send = |app: &mut RustGisApp, colours: &[(&str, Value)]| {
        relief_edit(app, layer, |p| {
            for (key, colour) in colours {
                p[*key] = colour.clone();
            }
        });
    };
    let mut on = sun.is_some() || shadow.is_some();
    if ui
        .checkbox(&mut on, tl!("Coloured light"))
        .on_hover_text(tl!(
            "A warm sun and a cool light in the shadows, which come from the sky: on a grey relief the hue changes, not the brightness"
        ))
        .changed()
    {
        let (sun, shadow) = if on { (json!("#FFFBF3"), json!("#95A7BB")) } else { (Value::Null, Value::Null) };
        // A light color colors the relief as tones do: turned on, it takes over.
        let tones = Value::Null;
        if on {
            send(app, &[("sunColor", sun), ("shadowColor", shadow), ("tones", tones)]);
        } else {
            send(app, &[("sunColor", sun), ("shadowColor", shadow)]);
        }
    }
    if !on {
        return;
    }
    let white = rustgis_engine::map::Rgba::rgb(255, 255, 255);
    egui::Grid::new(("relief_light_colour", layer)).num_columns(2).spacing(vec2(10.0, 4.0)).show(ui, |ui| {
        for which in [0, 1] {
            // Literals, so the catalogues find them.
            let input_label = ui.label(if which == 0 { tl!("Sun colour") } else { tl!("Shadow colour") });
            let now = if which == 0 { sun } else { shadow }.unwrap_or(white);
            let mut c = egui::Color32::from_rgb(now.r(), now.g(), now.b());
            let resp = crate::widgets::opaque_color_button(ui, &mut c)
                .labelled_by(input_label.id)
                .on_hover_text(tl!("Only the hue counts on a grey relief: its brightness is kept. A grey or black colour is white light."));
            if let Some(picked) = resp.changed().then(|| light_pick(c, now)).flatten() {
                // A pick dragged across the picker is one Undo step.
                crate::widgets::one_step_per_press(app, &resp);
                send(app, &[(if which == 0 { "sunColor" } else { "shadowColor" }, json!(picked.hex()))]);
            }
            ui.end_row();
        }
    });
}

/// A relief's tones (#3997): a check box and, when it is on, a colour for its shadows, its flat
/// ground and its brightest slopes. Turned on it takes the relief's ramp and light colours off
/// (the command refuses tones beside them), and a pick sends all three tones, as a new set of tones
/// replaces the old whole ([`tones_with`]).
fn relief_tones_row(app: &mut RustGisApp, ui: &mut Ui, layer: u32, tones: Option<ReliefTones>) {
    let mut on = tones.is_some();
    if ui
        .checkbox(&mut on, tl!("Tones"))
        .on_hover_text(tl!(
            "Colors the relief from flat ground to its shadows and its brightest slopes with colors of your own, in place of a color ramp or a colored light, which this takes off"
        ))
        .changed()
    {
        relief_edit(app, layer, |p| {
            if on {
                tones_on(p);
            } else {
                p["tones"] = Value::Null;
            }
        });
    }
    // Turned off, its colors aren't drawn even in this frame, where the tones read at its start are
    // still on: one of them sending tones now would turn them on again (#3919).
    if !on {
        return;
    }
    let Some(tones) = tones else { return };
    egui::Grid::new(("relief_tones", layer)).num_columns(2).spacing(vec2(10.0, 4.0)).show(ui, |ui| {
        for key in ["shadow", "flat", "highlight"] {
            // Literals, so the catalogues find them.
            let input_label = ui.label(match key {
                "shadow" => tl!("Shadow tone"),
                "flat" => tl!("Flat ground tone"),
                _ => tl!("Highlight tone"),
            });
            let now = tone_shown(tones, key);
            let mut c = egui::Color32::from_rgb(now.r(), now.g(), now.b());
            let resp = crate::widgets::opaque_color_button(ui, &mut c).labelled_by(input_label.id).on_hover_text(tl!(
                "A tone left at its default is drawn as white, except the shadow, which is the flat ground's color at a quarter of its light"
            ));
            let picked = rustgis_engine::map::Rgba::rgb(c.r(), c.g(), c.b());
            if resp.changed() && picked != now {
                // A pick dragged across the picker is one Undo step.
                crate::widgets::one_step_per_press(app, &resp);
                relief_edit(app, layer, |p| p["tones"] = tones_with(tones, key, picked));
            }
            ui.end_row();
        }
    });
}

/// The colour a tone shows in its picker: its own, else the default it is drawn with (white, or
/// for the shadow the flat ground's colour at a quarter of its light).
fn tone_shown(tones: ReliefTones, key: &str) -> rustgis_engine::map::Rgba {
    let own = match key {
        "shadow" => tones.shadow,
        "flat" => tones.flat,
        _ => tones.highlight,
    };
    own.unwrap_or_else(|| {
        let [r, g, b] = if key == "shadow" { tones.colour(0.0, 1.0, 1.0) } else { [255, 255, 255] };
        rustgis_engine::map::Rgba::rgb(r, g, b)
    })
}

/// The `tones` to send when `key` is picked as `picked`: all three, as the command replaces the
/// whole, with one the relief leaves at its default sent as null so it keeps following it.
fn tones_with(tones: ReliefTones, key: &str, picked: rustgis_engine::map::Rgba) -> Value {
    let one = |own: Option<rustgis_engine::map::Rgba>, k: &str| {
        if key == k { json!(picked.hex()) } else { own.map_or(Value::Null, |c| json!(c.hex())) }
    };
    json!({"shadow": one(tones.shadow, "shadow"), "flat": one(tones.flat, "flat"), "highlight": one(tones.highlight, "highlight")})
}

/// Puts a first set of tones on the relief `p` describes: the command refuses them beside a ramp
/// or a light colour, so those are taken off in the same request.
fn tones_on(p: &mut Value) {
    if let Some(o) = p.as_object_mut() {
        o.remove("ramp");
    }
    p["grey"] = json!(true);
    p["sunColor"] = Value::Null;
    p["shadowColor"] = Value::Null;
    p["tones"] = json!({"shadow": "#3B4A6B", "flat": "#E8E0D0", "highlight": "#FFF6E0"});
}

/// The light colour to send for colour `picked` in a light picker showing `now`, if it is another:
/// only black, which has no hue to scale, is refused, so it is sent as the darkest grey. A change
/// the colour doesn't show (a hue moved on a grey, black picked over that darkest grey) sends
/// nothing, so it leaves no empty Undo step.
fn light_pick(picked: egui::Color32, now: rustgis_engine::map::Rgba) -> Option<rustgis_engine::map::Rgba> {
    let rgb = match (picked.r(), picked.g(), picked.b()) {
        (0, 0, 0) => (1, 1, 1),
        rgb => rgb,
    };
    (rgb != (now.r(), now.g(), now.b())).then(|| rustgis_engine::map::Rgba::rgb(rgb.0, rgb.1, rgb.2))
}

/// A curve point being dragged: the channel, the point, the points as dragged, the points it
/// started from.
type CurveDrag = (usize, usize, Vec<[u8; 2]>, Vec<[u8; 2]>);

/// The Curve section of a raster's symbology (#3148): the layer's tone curve for the channel picked,
/// over the histogram of the tones the layer draws before it. Drag a point to move it (the curve
/// follows in the section; letting go runs `raster.curve` once, one Undo step, and a drag that ends
/// any other way changes nothing), double-click to add one, right-click a point to remove it.
fn raster_curve(
    app: &mut RustGisApp,
    ui: &mut Ui,
    l: &Layer,
    d: &std::sync::Arc<rustgis_engine::data::raster::Raster>,
    style: &RasterStyle,
    t: &Tokens,
) {
    use rustgis_engine::map::curve::{self, Channel, ToneCurve};
    // The channels' names, as literals the catalogues can find.
    let named = |c: Channel| match c {
        Channel::All => tl!("All"),
        Channel::Red => tl!("Red"),
        Channel::Green => tl!("Green"),
        Channel::Blue => tl!("Blue"),
    };
    // Layer ids repeat from map to map: what the section keeps between frames is the map's own.
    let map_id = app.session.map().instance_id();
    let set = !style.curve.is_identity();
    let title = if set { format!("{} ●", tl!("Curve")) } else { tl!("Curve").to_string() };
    egui::CollapsingHeader::new(egui::RichText::new(title).font(semibold(12.5))).id_salt(("raster_curve", l.id)).default_open(set).show(
        ui,
        |ui| {
            let channel_key = egui::Id::unique(("curve_channel", map_id, l.id));
            let mut picked = ui.data(|m| m.get_temp::<usize>(channel_key)).unwrap_or(0);
            ui.horizontal(|ui| {
                let input_label = ui.label(tl!("Channel"));
                egui::ComboBox::from_id_salt(("curve_channel_combo", l.id))
                    .selected_text(named(Channel::ALL.get(picked).copied().unwrap_or(Channel::All)))
                    .width(110.0)
                    .show_ui(ui, |ui| {
                        for (i, c) in Channel::ALL.into_iter().enumerate() {
                            let marked = if style.curve.points(c).is_empty() { named(c).to_string() } else { format!("{} ●", named(c)) };
                            if ui.selectable_label(picked == i, marked).clicked() {
                                picked = i;
                            }
                        }
                    })
                    .response
                    .labelled_by(input_label.id);
            });
            ui.data_mut(|m| m.insert_temp(channel_key, picked));
            let channel = Channel::ALL.get(picked).copied().unwrap_or(Channel::All);
            let ink = match channel {
                Channel::All => t.accent,
                Channel::Red => egui::Color32::from_rgb(214, 48, 49),
                Channel::Green => egui::Color32::from_rgb(39, 160, 72),
                Channel::Blue => egui::Color32::from_rgb(45, 108, 223),
            };
            let side = ui.available_width().clamp(120.0, 260.0);
            let (rect, resp) = ui.allocate_exact_size(vec2(side, side), Sense::click_and_drag());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, tl!("Tone curve")));
            let resp = resp.on_hover_text(tl!("Drag a point to move it, double-click to add one, right-click a point to remove it"));
            let to_screen = |p: [u8; 2]| {
                pos2(rect.left() + f32::from(p[0]) / 255.0 * rect.width(), rect.bottom() - f32::from(p[1]) / 255.0 * rect.height())
            };
            let from_screen = |q: egui::Pos2| -> [u8; 2] {
                let x = ((q.x - rect.left()) / rect.width().max(1.0) * 255.0).round().clamp(0.0, 255.0);
                let y = ((rect.bottom() - q.y) / rect.height().max(1.0) * 255.0).round().clamp(0.0, 255.0);
                [x as u8, y as u8]
            };
            // Points added on the straight line change no tone, so the layer holds none: the section
            // keeps them, until the channel has a curve, for the next drag to move.
            let neutral_key = egui::Id::unique(("curve_neutral", map_id, l.id, picked));
            // Once the channel has a curve, those points are let go, so a later reset (a script,
            // Undo) doesn't bring back points placed before it.
            if !style.curve.points(channel).is_empty() {
                ui.data_mut(|m| m.remove::<Vec<[u8; 2]>>(neutral_key));
            }
            let neutral = ui.data(|m| m.get_temp::<Vec<[u8; 2]>>(neutral_key)).filter(|_| style.curve.points(channel).is_empty());
            let neutral_held = neutral.is_some();
            let shown = neutral.unwrap_or_else(|| style.curve.shown(channel));
            // A point being dragged: its channel, which point, the points as dragged so far, and the
            // points it started from. The layer isn't changed until the drag ends with a release
            // here; one that ends any other way (the section no longer drawn, the pointer let go
            // elsewhere), or whose channel changed meanwhile (a script, Undo), is dropped, so a
            // release never writes stale points over that change.
            let drag_key = egui::Id::unique(("curve_drag", map_id, l.id));
            let mut dragging = ui.data(|m| m.get_temp::<CurveDrag>(drag_key)).filter(|(ch, ..)| *ch == picked);
            if dragging.as_ref().is_some_and(|(.., base)| *base != shown) || (dragging.is_some() && !resp.dragged() && !resp.drag_stopped())
            {
                ui.data_mut(|m| m.remove::<CurveDrag>(drag_key));
                dragging = None;
            }
            let points = dragging.as_ref().map_or_else(|| shown.clone(), |(_, _, p, _)| p.clone());
            let painter = ui.painter_at(rect.expand(1.0));
            painter.rect_filled(rect, CornerRadius::same(2), t.pane);
            // The tones drawn before the curve, as a square root so the few stay visible.
            // Worked out again only when the layer's pixels (the same raster held, not one at the
            // same address), its style but the curve, or the channel change.
            // The raster is held weakly, so the pixels go when the project drops them; compared
            // where the cache is kept, so nothing is cloned a frame unless it changed.
            type Kept = Option<(std::sync::Weak<rustgis_engine::data::raster::Raster>, RasterStyle, usize, [u32; 256])>;
            let hist_key = egui::Id::unique(("curve_histogram", map_id, l.id));
            let kept = ui.data_mut(|m| {
                m.get_temp_mut_or_default::<Kept>(hist_key).as_ref().and_then(|(raster, made_from, ch, hist)| {
                    let same = std::ptr::eq(raster.as_ptr(), std::sync::Arc::as_ptr(d))
                        && *ch == picked
                        // What colours the tones, the curve aside (rotation and resampling don't),
                        // and for the composite the channels' curves before it.
                        && made_from.renderer == style.renderer
                        && made_from.stretch == style.stretch
                        && made_from.dra == style.dra
                        && (made_from.brightness, made_from.contrast, made_from.gamma) == (style.brightness, style.contrast, style.gamma)
                        && made_from.mask == style.mask
                        && (channel != Channel::All
                            || (&made_from.curve.red, &made_from.curve.green, &made_from.curve.blue)
                                == (&style.curve.red, &style.curve.green, &style.curve.blue));
                    same.then_some(*hist)
                })
            });
            let hist = match kept {
                Some(hist) => hist,
                None => {
                    let stats = l.raster.as_ref().and_then(|r| r.masked_stats());
                    let hist = style.tone_histogram(d, stats.as_deref().map(Vec::as_slice), channel);
                    let made: Kept = Some((std::sync::Arc::downgrade(d), style.clone(), picked, hist));
                    ui.data_mut(|m| m.insert_temp(hist_key, made));
                    hist
                }
            };
            let most = hist.iter().copied().max().unwrap_or(0).max(1) as f32;
            let bar = rect.width() / 256.0;
            for (i, n) in hist.iter().enumerate().filter(|(_, n)| **n > 0) {
                let h = (*n as f32 / most).sqrt() * rect.height();
                let x = rect.left() + i as f32 * bar;
                painter.rect_filled(
                    Rect::from_min_max(pos2(x, rect.bottom() - h), pos2(x + bar.max(1.0), rect.bottom())),
                    0.0,
                    t.text_dim.gamma_multiply(0.3),
                );
            }
            for k in 1..4 {
                let f = k as f32 / 4.0;
                let grid = Stroke::new(1.0, t.border.gamma_multiply(0.6));
                painter.line_segment(
                    [pos2(rect.left() + f * rect.width(), rect.top()), pos2(rect.left() + f * rect.width(), rect.bottom())],
                    grid,
                );
                painter.line_segment(
                    [pos2(rect.left(), rect.top() + f * rect.height()), pos2(rect.right(), rect.top() + f * rect.height())],
                    grid,
                );
            }
            painter.line_segment([rect.left_bottom(), rect.right_top()], Stroke::new(1.0, t.border));
            painter.rect_stroke(rect, CornerRadius::same(2), Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
            let lut = curve::lut(&points);
            let line: Vec<egui::Pos2> = lut.iter().enumerate().map(|(i, y)| to_screen([i as u8, *y])).collect();
            painter.add(egui::Shape::line(line, Stroke::new(1.8, ink)));
            for p in &points {
                painter.circle(to_screen(*p), 4.0, t.pane, Stroke::new(1.6, ink));
            }
            let near = |q: egui::Pos2| {
                points
                    .iter()
                    .enumerate()
                    .map(|(i, p)| (i, to_screen(*p).distance(q)))
                    .filter(|(_, dist)| *dist <= 9.0)
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(i, _)| i)
            };
            let ctx = ui.ctx().clone();
            let held = !style.curve.points(channel).is_empty();
            let run = |app: &mut RustGisApp, points: &[[u8; 2]]| {
                let straight = curve::lut(points).iter().enumerate().all(|(i, v)| usize::from(*v) == i);
                if straight {
                    ctx.data_mut(|m| m.insert_temp(neutral_key, points.to_vec()));
                } else {
                    ctx.data_mut(|m| m.remove::<Vec<[u8; 2]>>(neutral_key));
                }
                // A straight line where the layer has none already changes nothing: no Undo step.
                // Refused (the layer gone meanwhile, say): said, not passed over.
                if (!straight || held)
                    && let Err(e) = app.run("raster.curve", json!({"layer": l.id, "channel": channel.code(), "points": points}))
                {
                    app.session.notify(e, true);
                }
            };
            // A point is grabbed where the button went down, not where the drag was first seen (a
            // fast move can be far from it by then).
            if resp.drag_started_by(egui::PointerButton::Primary)
                && dragging.is_none()
                && let Some(i) = ui.input(|input| input.pointer.press_origin()).and_then(near)
            {
                dragging = Some((picked, i, shown.clone(), shown.clone()));
            }
            if let Some((_, i, mut moved, base)) = dragging {
                if let Some(q) = resp.interact_pointer_pos() {
                    let [x, y] = from_screen(q);
                    // Kept between its neighbours' inputs, so no two share one.
                    let lo = i.checked_sub(1).and_then(|j| moved.get(j)).map_or(0, |p| p[0].saturating_add(1));
                    let hi = moved.get(i + 1).map_or(255, |p| p[0].saturating_sub(1));
                    if let Some(p) = moved.get_mut(i) {
                        // No whole tone free between the neighbours: the input stays, the output moves.
                        let kept = if lo <= hi { x.clamp(lo, hi) } else { p[0] };
                        *p = [kept, y];
                    }
                }
                if resp.drag_stopped() {
                    // Let go over the curve, it is set; anywhere else the drag is dropped. The part
                    // a scroll area clips away isn't over the curve, and Escape or another end
                    // without a primary release isn't a release either.
                    ui.data_mut(|m| m.remove::<CurveDrag>(drag_key));
                    let shown_rect = rect.intersect(ui.clip_rect());
                    let inside = resp.interact_pointer_pos().is_some_and(|q| shown_rect.contains(q));
                    if inside && resp.drag_stopped_by(egui::PointerButton::Primary) && moved != shown {
                        run(app, &moved);
                    }
                } else {
                    ui.data_mut(|m| m.insert_temp(drag_key, (picked, i, moved, base)));
                }
            } else if resp.double_clicked()
                && let Some(q) = resp.interact_pointer_pos()
                && near(q).is_none()
                && points.len() < ToneCurve::MAX_POINTS
            {
                let p = from_screen(q);
                if points.iter().all(|o| o[0] != p[0]) {
                    let mut added = points.clone();
                    added.push(p);
                    added.sort_by_key(|o| o[0]);
                    run(app, &added);
                }
            } else if resp.secondary_clicked()
                && points.len() > 2
                && let Some(i) = resp.interact_pointer_pos().and_then(near)
            {
                let mut fewer = points.clone();
                fewer.remove(i);
                run(app, &fewer);
            }
            ui.horizontal_wrapped(|ui| {
                // Points kept on the straight line are dropped too; the command runs only for a curve
                // the layer holds, so a channel without one leaves no Undo step.
                let held = !style.curve.points(channel).is_empty();
                if ui
                    .add_enabled(held || neutral_held, egui::Button::new(tl!("Reset")))
                    .on_hover_text(tl!("This channel back to a straight line"))
                    .clicked()
                {
                    ui.data_mut(|m| m.remove::<Vec<[u8; 2]>>(neutral_key));
                    // Refused (the layer gone meanwhile, say): said, not passed over.
                    if held && let Err(e) = app.run("raster.curve", json!({"layer": l.id, "channel": channel.code(), "reset": true})) {
                        app.session.notify(e, true);
                    }
                }
                let neutral_keys: Vec<egui::Id> =
                    (0..Channel::ALL.len()).map(|i| egui::Id::unique(("curve_neutral", map_id, l.id, i))).collect();
                let any_neutral = neutral_keys.iter().any(|k| ui.data(|m| m.get_temp::<Vec<[u8; 2]>>(*k)).is_some());
                if ui
                    .add_enabled(set || any_neutral, egui::Button::new(tl!("Reset All")))
                    .on_hover_text(tl!("Every channel back to a straight line"))
                    .clicked()
                {
                    ui.data_mut(|m| neutral_keys.iter().for_each(|k| m.remove::<Vec<[u8; 2]>>(*k)));
                    // Refused (the layer gone meanwhile, say): said, not passed over.
                    if set && let Err(e) = app.run("raster.curve", json!({"layer": l.id, "reset": true})) {
                        app.session.notify(e, true);
                    }
                }
                if ui
                    .button(tl!("Open…"))
                    .on_hover_text(tl!("Read a Photoshop curves file (.acv): its curves replace every channel's"))
                    .clicked()
                {
                    let _ = app.run("ui.openItem", json!({"kind": "toneCurve"}));
                }
                if ui.button(tl!("Save…")).on_hover_text(tl!("Save the curves as a Photoshop curves file (.acv)")).clicked() {
                    let _ = app.run("ui.saveItem", json!({"kind": "toneCurve"}));
                }
            });
        },
    );
}

/// The Masking section of a raster's symbology (#348): values drawn as no data, and a range of
/// values shown.
fn raster_masking(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, d: &rustgis_engine::data::raster::Raster, style: &RasterStyle, t: &Tokens) {
    let mask = &style.mask;
    let title = if mask.is_empty() { tl!("Masking").to_string() } else { format!("{} ●", tl!("Masking")) };
    egui::CollapsingHeader::new(egui::RichText::new(title).font(semibold(12.5)))
        .id_salt(("raster_mask", l.id))
        .default_open(!mask.is_empty())
        .show(ui, |ui| {
            // The values typed are kept here until they are applied, remembering the layer's
            // values they started from (they go stale when those change).
            let text: String = mask.values.iter().map(|v| format!("{v}")).collect::<Vec<_>>().join(", ");
            let key = ui.scope_id().with(("mask_values", l.id));
            let pending = ui.data(|d| d.get_temp::<(String, String, bool)>(key)).filter(|(base, _, _)| *base == text);
            let (mut edit, bad) = pending.map_or((text.clone(), false), |(_, e, bad)| (e, bad));
            ui.label(tl!("Hide values (no data)"));
            let r = ui
                .add(egui::TextEdit::singleline(&mut edit).hint_text(tl!("e.g. 0, 255, -9999")).desired_width(ui.available_width() - 4.0));
            if r.lost_focus() && edit != text {
                let ok = app.run("raster.mask", json!({"values": edit})).is_ok();
                ui.data_mut(|d| {
                    if ok {
                        d.remove::<(String, String, bool)>(key);
                    } else {
                        d.insert_temp(key, (text.clone(), edit.clone(), true));
                    }
                });
            } else if r.changed() {
                ui.data_mut(|d| d.insert_temp(key, (text.clone(), edit.clone(), false)));
            }
            if bad {
                ui.label(egui::RichText::new(tl!("Type numbers separated by commas")).size(11.5).color(t.red));
            }
            ui.add_space(4.0);
            let ranged = mask.min.is_some() || mask.max.is_some();
            let modes = [(0, tl!("Show all values")), (1, tl!("Hide values outside a range")), (2, tl!("Hide values inside a range"))];
            let cur = if !ranged {
                0
            } else if mask.inside {
                2
            } else {
                1
            };
            ui.horizontal(|ui| {
                let input_label = ui.label(tl!("Range"));
                let shown = modes.iter().find(|(m, _)| *m == cur).map(|(_, label)| label.to_string()).unwrap_or_default();
                egui::ComboBox::from_id_salt(("raster_mask_range", l.id))
                    .selected_text(shown)
                    .width(190.0)
                    .show_ui(ui, |ui| {
                        for (m, label) in modes {
                            if ui.selectable_label(m == cur, label).clicked() && m != cur {
                                let p = match m {
                                    0 => json!({"min": null, "max": null, "inside": false}),
                                    // Starting from the values of the band drawn.
                                    _ if !ranged => {
                                        let band = style.renderer.bands().first().copied().unwrap_or(0);
                                        let (lo, hi) = d.bands.get(band).map_or((0.0, 1.0), |b| (b.stats.min, b.stats.max));
                                        json!({"min": lo, "max": hi, "inside": m == 2})
                                    }
                                    _ => json!({"inside": m == 2}),
                                };
                                let _ = app.run("raster.mask", p);
                            }
                        }
                    })
                    .response
                    .labelled_by(input_label.id);
            });
            if ranged {
                // As with a custom stretch: kept here until both bounds are valid.
                let (min, max) = (mask.min.unwrap_or(f64::NEG_INFINITY), mask.max.unwrap_or(f64::INFINITY));
                let key = ui.scope_id().with(("mask_range", l.id));
                let pending = ui.data(|d| d.get_temp::<([f64; 2], [f64; 2])>(key)).filter(|(base, _)| *base == [min, max]);
                let [mut lo, mut hi] = pending.map_or([min, max], |(_, edit)| edit);
                let span = if min.is_finite() && max.is_finite() { (max - min).abs() } else { 100.0 };
                let speed = (span / 200.0).clamp(1e-6, 1e6);
                let typed_from = [lo, hi];
                ui.horizontal(|ui| {
                    let input_label = ui.label(tl!("Min"));
                    let a = ui.add(egui::DragValue::new(&mut lo).update_while_editing(false).speed(speed)).labelled_by(input_label.id);
                    let input_label = ui.label(tl!("Max"));
                    let b = ui.add(egui::DragValue::new(&mut hi).update_while_editing(false).speed(speed)).labelled_by(input_label.id);
                    // Escape drops a number typed (`widgets::escaped`).
                    if crate::widgets::escaped(&a) {
                        lo = typed_from[0];
                    }
                    if crate::widgets::escaped(&b) {
                        hi = typed_from[1];
                    }
                    let done = a.drag_stopped()
                        || b.drag_stopped()
                        || ((crate::widgets::changed(&a) || crate::widgets::changed(&b)) && !a.dragged() && !b.dragged());
                    if lo <= hi && done {
                        ui.data_mut(|d| d.remove::<([f64; 2], [f64; 2])>(key));
                        let bound = |v: f64| if v.is_finite() { json!(v) } else { Value::Null };
                        let _ = app.run("raster.mask", json!({"min": bound(lo), "max": bound(hi)}));
                    } else if crate::widgets::changed(&a) || crate::widgets::changed(&b) {
                        ui.data_mut(|d| d.insert_temp(key, ([min, max], [lo, hi])));
                    }
                });
                if lo > hi {
                    ui.label(egui::RichText::new(tl!("Min must not be more than Max")).size(11.5).color(t.red));
                }
            }
            if !mask.is_empty() && ui.button(tl!("Clear mask")).clicked() {
                let _ = app.run("raster.mask", json!({"clear": true}));
            }
        });
}

/// A map's menu, in the Browser, on its view tab and on its entry in the layer list: rename,
/// duplicate, paste layers, coordinate system, move, delete.
pub(crate) fn map_menu(app: &mut RustGisApp, ui: &mut Ui, m: &str) {
    if ui.button(tl!("Rename…")).clicked() {
        let _ = app.run("ui.dialog", json!({"name": "renameMap", "target": m}));
        ui.close();
    }
    // The copy comes into view, out of an open layout like a map tab.
    if ui.button(tl!("Duplicate")).clicked() {
        if app.run("map.duplicate", json!({"map": m})).is_ok() {
            let _ = app.run("layout.close", Value::Null);
            app.map.popup = None;
        }
        ui.close();
    }
    // Copied layers go on top of this map's, whichever map is in view (#491).
    if ui.add_enabled(app.session.layer_clipboard.is_some(), egui::Button::new(paste_label(app))).clicked() {
        let _ = app.run("layer.paste", json!({"map": m}));
        ui.close();
    }
    // The dialog changes the map in view only, so another map's row is off, and says why.
    let crs = ui.add_enabled(app.session.map().name == m, egui::Button::new(tl!("Coordinate System…")));
    if crs.on_disabled_hover_text(tl!("Open this map to change its coordinate system")).clicked() {
        let _ = app.run("ui.dialog", json!({"name": "coordinateSystem"}));
        ui.close();
    }
    let at = app.session.project.maps.iter().position(|x| x.name == m);
    move_buttons(app, ui, "map.move", m, at, app.session.project.maps.len());
    // A project keeps at least one map (`map.remove` refuses the last).
    let delete = ui.add_enabled(app.session.project.maps.len() > 1, egui::Button::new(tl!("Delete")));
    if delete.on_disabled_hover_text(tl!("A project keeps at least one map")).clicked() {
        app.map.deleting = Some(crate::mapview::Deletion::Map(m.to_string()));
        ui.close();
    }
}

/// Move Up and Move Down, between separators, for the map or layout `name` at `at` of `count`:
/// one place in the project's order (`cmd`, `map.move` or `layout.move`), as its tabs and the
/// Browser show it (#2802).
fn move_buttons(app: &mut RustGisApp, ui: &mut Ui, cmd: &str, name: &str, at: Option<usize>, count: usize) {
    let Some(at) = at else { return };
    ui.separator();
    for (label, to, can) in [(tl!("Move Up"), at.saturating_sub(1), at > 0), (tl!("Move Down"), at + 1, at + 1 < count)] {
        if ui.add_enabled(can, egui::Button::new(label)).clicked() {
            let _ = app.run(cmd, json!({"name": name, "to": to}));
            ui.close();
        }
    }
    ui.separator();
}

/// A layout's menu, in the Browser and on its view tab: rename, duplicate, move, delete.
pub(crate) fn layout_menu(app: &mut RustGisApp, ui: &mut Ui, n: &str) {
    if ui.button(tl!("Rename…")).clicked() {
        let _ = app.run("ui.dialog", json!({"name": "renameLayout", "target": n}));
        ui.close();
    }
    // The copy opens, on the Publish tab like a click on a layout.
    if ui.button(tl!("Duplicate")).clicked() {
        if app.run("layout.duplicate", json!({"layout": n})).is_ok() {
            app.ui.tab = "Publish".into();
        }
        ui.close();
    }
    let at = app.session.project.layouts.iter().position(|x| x.name == n);
    move_buttons(app, ui, "layout.move", n, at, app.session.project.layouts.len());
    if ui.button(tl!("Delete")).clicked() {
        app.map.deleting = Some(crate::mapview::Deletion::Layout(n.to_string()));
        ui.close();
    }
}

#[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn lidar_grid_leaves_the_reference_optional_even_with_an_active_raster() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut app = RustGisApp::with_sample();
        let gt = GeoTransform { origin_x: 0., origin_y: 1., pixel_width: 1., pixel_height: -1. };
        let r = Raster::new("dem", 1, 1, vec![vec![1.]], gt, Crs::Epsg(32618), None, ColorHint::Gray, "Float32").unwrap();
        let id = app.session.map_mut().add_raster("dem", rustgis_engine::map::RasterLayer::from_path(r, "dem.tif"));
        app.session.active_layer = Some(id);
        app.run("ui.gp.open", json!({"tool": "lidarGrid"})).unwrap();
        let input = app.session.map().layer_by_name(&app.gp.values["input"]).unwrap();
        assert_eq!(input.geometry_type(), GeometryType::Point);
        assert!(!app.gp.values.contains_key("grid"));
    }

    /// #5529: the grey count on the highlighted row is hard to read on the selection's bar.
    #[test]
    fn a_highlighted_layers_selected_count_is_in_the_normal_colour() {
        for t in [Tokens::light(), Tokens::dark()] {
            let mut app = RustGisApp::with_sample();
            app.ui.layers_view = LayersView::Selection;
            app.run("select.rows", json!({"layer": "Countries", "rows": [0], "mode": "new"})).unwrap();
            app.run("select.rows", json!({"layer": "Cities", "rows": [0, 1], "mode": "add"})).unwrap();
            app.run("layer.select", json!({"layer": "Countries"})).unwrap();
            let mut h = egui_kittest::Harness::builder()
                .with_size(vec2(300.0, 700.0))
                .with_context_setup(|ctx| crate::theme::install_fonts(ctx, &[], None))
                .build_ui_state(move |ui, app: &mut RustGisApp| contents(app, ui, &t), app);
            h.run_steps(3);
            let inks = crate::widgets::text_inks(h.output(), egui::Rect::EVERYTHING);
            let count = |n: &str| inks.iter().filter(|(s, _)| s == n).map(|(_, ink)| *ink).collect::<Vec<_>>();
            assert_eq!(count("2"), [t.text_dim], "not highlighted, dark: {}", t.dark);
            assert_eq!(count("1"), [t.text], "highlighted, dark: {}", t.dark);
        }
    }

    /// Two rows of the stroke editor committed in one frame both keep theirs: each change is the
    /// fields it changed from the frame's stroke, laid over what was sent before it.
    #[test]
    fn a_strokes_rows_committed_in_one_frame_both_keep_theirs() {
        use rustgis_engine::map::{LineGradient, Rgba};
        let gradient = Some(LineGradient { from: Rgba::rgb(255, 0, 0), to: Rgba::new(0, 0, 255, 128) });
        let was = LineStroke { width: Some(1.0), arrow: Some(LineArrow::default()), gradient, ..LineStroke::default() };
        let wider = LineStroke { width: Some(3.0), ..was };
        let sent = stroke_changes(was, was, wider);
        let curved = LineStroke { arrow: Some(LineArrow { curved: !LineArrow::default().curved, ..LineArrow::default() }), ..was };
        let both = stroke_changes(sent, was, curved);
        assert_eq!(both.width, Some(3.0));
        assert_eq!(both.arrow.map(|a| a.curved), Some(!LineArrow::default().curved));
        // A gradient, which no row sets, is sent with every other change.
        assert_eq!(both.gradient, gradient);
        assert_eq!(stroke_json(&both)["gradient"], json!({"from": "#FF0000FF", "to": "#0000FF80"}));
    }

    /// The Symbology pane with Rivers active, drawn as `strokes`.
    fn rivers_strokes_pane(strokes: Value) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut app = RustGisApp::with_sample();
        app.session.active_layer = Some(layer(&app, "Rivers"));
        app.run("layer.lineStrokes", json!({"layer": "Rivers", "strokes": strokes})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(400.0, 1600.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                symbology(app, ui, &Tokens::light());
            },
            app,
        );
        h.run_steps(3);
        h
    }

    /// **Along the line** turns a stroke's gradient on, from a tint of its colour to that colour,
    /// and off again with the colour kept; while it is on, the stroke's own colour can't be picked.
    /// Markers and arrows, which don't take one, have no such row (#2524).
    #[test]
    fn the_gradient_row_turns_a_gradient_on_and_off() {
        use egui_kittest::kittest::{NodeT, Queryable};
        use rustgis_engine::map::Rgba;
        let stroke = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer_by_name("Rivers").unwrap().line_strokes[0];
        let off = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.query_all_by_label("From symbol").filter(|n| n.accesskit_node().is_disabled()).count()
        };
        let tints = [("#0064C8", Rgba::rgb(179, 209, 239)), ("#FFFFFF", Rgba::rgb(77, 77, 77)), ("#90CAF9", Rgba::rgb(43, 61, 75))];
        for (own, tint) in tints {
            let mut h = rivers_strokes_pane(json!([{"width": 3, "color": own}]));
            assert_eq!(off(&h), 0);
            h.get_by_label("Along the line").click();
            h.run_steps(3);
            let own = Rgba::from_hex(own).unwrap();
            assert_eq!(stroke(&h).gradient, Some(LineGradient { from: tint, to: own }));
            assert_eq!((stroke(&h).color, off(&h)), (Some(own), 1));
            h.get_by_label("Along the line").click();
            h.run_steps(3);
            assert_eq!((stroke(&h).gradient, stroke(&h).color, off(&h)), (None, Some(own), 0));
        }
        for drawn in [json!({"markers": {"mark": "circle"}}), json!({"arrow": {}})] {
            let h = rivers_strokes_pane(json!([drawn]));
            assert!(h.query_by_label("Along the line").is_none(), "{drawn}");
        }
    }

    /// By Expression has a box for each end of a line's gradient while a stroke has one, or while an
    /// expression left without a gradient can still be removed (#2524); each sets its own end.
    #[test]
    fn a_gradients_ends_have_expression_boxes() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let boxes = |strokes: serde_json::Value, by: serde_json::Value| {
            let mut app = RustGisApp::with_sample();
            app.run("layer.lineStrokes", json!({"layer": "Rivers", "strokes": strokes})).unwrap();
            app.run("layer.symbolBy", by).unwrap();
            app.session.active_layer = Some(layer(&app, "Rivers"));
            app.ui.open_right(RightPane::Symbology);
            // Tall enough for the whole pane, whose By Expression section is near its end.
            let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 2200.0)).with_max_steps(64).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
            h.run_steps(3);
            h
        };
        let shown = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            ["Gradient start", "Gradient end"].map(|label| h.query_by_role_and_label(Role::TextInput, label).is_some())
        };
        let none = json!({"layer": "Rivers"});
        assert_eq!(shown(&boxes(json!([{"width": 3}]), none.clone())), [false, false]);
        assert_eq!(shown(&boxes(json!([]), json!({"layer": "Rivers", "gradientTo": "'red'"}))), [true, true]);
        let fades = json!([{"gradient": {"from": "#FF0000", "to": "#0000FF"}}]);
        let mut h = boxes(fades, none);
        assert_eq!(shown(&h), [true, true]);
        for (label, text) in [("Gradient start", "'red'"), ("Gradient end", "'blue'")] {
            h.get_by_role_and_label(Role::TextInput, label).focus();
            h.run_steps(2);
            h.event(egui::Event::Text(text.into()));
            h.run_steps(2);
            h.key_press(egui::Key::Tab);
            h.run_steps(3);
        }
        let by = &h.state().session.map().layer_by_name("Rivers").unwrap().symbol_by;
        assert_eq!((by.gradient_from.as_deref(), by.gradient_to.as_deref()), (Some("'red'"), Some("'blue'")));
    }

    /// Each end of a gradient has its own colour button, named for it, and a drag in its picker
    /// changes that end alone, in one Undo step however many colours it passes.
    #[test]
    fn a_gradients_ends_are_picked_apart() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::map::Rgba;
        let was = LineGradient { from: Rgba::rgb(10, 20, 30), to: Rgba::rgb(40, 50, 60) };
        for end in ["The color where the line starts", "The color where the line ends"] {
            let mut app = RustGisApp::with_sample();
            app.run(
                "layer.lineStrokes",
                json!({"layer": "Rivers", "strokes": [{"gradient": {"from": was.from.hex(), "to": was.to.hex()}}]}),
            )
            .unwrap();
            let stroke = |app: &RustGisApp| app.session.map().layer_by_name("Rivers").unwrap().line_strokes[0];
            let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 500.0)).build_ui_state(
                move |ui, app: &mut RustGisApp| {
                    let set = |app: &mut RustGisApp, st: LineStroke| {
                        app.run("layer.lineStrokes", json!({"layer": "Rivers", "strokes": [stroke_json(&st)]})).unwrap();
                    };
                    let st = stroke(app);
                    gradient_row(app, ui, st, Rgba::rgb(0, 0, 0), &set);
                },
                app,
            );
            h.run_steps(3);
            assert_eq!(stroke(h.state()).gradient, Some(was), "showing the row keeps its colours");
            h.get_by_label(end).click();
            h.run_steps(3);
            let before = h.state().session.undo_depth();
            let red = h.query_all_by_role(Role::SpinButton).next().unwrap().rect().center();
            h.hover_at(red);
            h.run_steps(1);
            h.drag_at(red);
            h.run_steps(1);
            let mut passed = Vec::new();
            for step in 1..=4 {
                h.hover_at(red + vec2(20.0 * step as f32, 0.0));
                h.run_steps(1);
                passed.push(stroke(h.state()).gradient.unwrap());
            }
            h.drop_at(red + vec2(80.0, 0.0));
            h.run_steps(2);
            passed.dedup();
            assert!(passed.len() > 1, "a drag passes several colours: {passed:?}");
            let now = stroke(h.state()).gradient.unwrap();
            let (changed, kept) = if end.ends_with("starts") { (now.from, now.to) } else { (now.to, now.from) };
            let (from, other) = if end.ends_with("starts") { (was.from, was.to) } else { (was.to, was.from) };
            assert!(changed.r() > from.r() && (changed.g(), changed.b(), kept) == (from.g(), from.b(), other), "{now:?}");
            assert_eq!(h.state().session.undo_depth(), before + 1);
            h.state_mut().run("edit.undo", Value::Null).unwrap();
            assert_eq!(stroke(h.state()).gradient, Some(was));
        }
    }

    /// A line's patch (the Layers pane's rows, the Symbology pane's class rows) and the Strokes
    /// preview fade as the line does on the map: across the whole patch, dashes and round caps
    /// too, blended as the map blends them where one end is clear, however long the patch. A line of
    /// an odd width is moved onto the pixels, its caps with it.
    #[test]
    fn a_gradient_fades_across_its_patch() {
        use rustgis_engine::map::Rgba;
        let g = LineGradient { from: Rgba::rgb(255, 0, 0), to: Rgba::new(0, 0, 255, 0) };
        for (dash, lines, width, long) in
            [(None, 1, 4.0, 100.0), (Dash::new(&[20.0, 20.0]), 3, 4.0, 100.0), (None, 1, 3.0, 100.0), (None, 1, 4.0, 2000.0)]
        {
            let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(long + 4.0, 14.0));
            let want = |x: f32| c32(g.from.lerp(g.to, f64::from((x - 2.0) / long)));
            let line = LineStroke { width: Some(width), gradient: Some(g), ..LineStroke::default() };
            let y = if width == 3.0 { 7.5 } else { 7.0 };
            for cap in [LineCap::Butt, LineCap::Round, LineCap::Square] {
                let strokes = [LineStroke { dash, cap, ..line }];
                let stack = Stack { strokes: &strokes, ..Stack::default() };
                let base = Symbol::default_for(GeometryType::Polyline, 0);
                let mut out = egui::Context::default()
                    .run_ui(egui::RawInput::default(), |ui| patch_sized(ui.painter(), r, &base, GeometryType::Polyline, None, stack));
                out.textures_delta.clear();
                let (mut fades, mut caps) = (0, 0);
                for c in &out.shapes {
                    match &c.shape {
                        egui::Shape::Path(p) => {
                            let egui::epaint::ColorMode::UV(ink) = &p.stroke.color else { panic!("one colour: {p:?}") };
                            assert!(p.points.windows(2).all(|w| w[1].x - w[0].x <= 4.0 + 1e-3), "{:?}", p.points);
                            assert!(p.points.iter().all(|at| ink(r, *at) == want(at.x) && at.y == y), "{:?}", p.points);
                            fades += 1;
                        }
                        egui::Shape::Circle(c) => {
                            assert_eq!((c.fill, c.center.y), (want(c.center.x), y));
                            caps += 1;
                        }
                        egui::Shape::LineSegment { .. } => panic!("a line in one colour"),
                        _ => {}
                    }
                }
                assert_eq!((fades, caps), (lines, if cap == LineCap::Round { 2 * lines } else { 0 }), "{dash:?} {cap:?}");
            }
        }
    }

    /// Rock is stored as opaque RGB: its real picker must not expose an alpha control whose
    /// premultiplied channels would turn black at zero. RGB edits still use the command/Undo path.
    #[test]
    fn the_rock_colour_picker_is_opaque_and_rgb_edits_are_undoable() {
        use egui::accesskit::{Action, ActionData, ActionRequest, Role};
        use egui_kittest::kittest::{NodeT, Queryable};
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use rustgis_engine::map::Rgba;

        let mut app = RustGisApp::with_sample();
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let r = Raster::new("dem", 2, 2, vec![vec![0.0, 1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let id = app.session.map_mut().add_raster("dem", rustgis_engine::map::RasterLayer::from_path(r, "dem.tif"));
        // The pane's controls send the active layer's light (#3919).
        app.session.active_layer = Some(id);
        let original = Rgba::rgb(120, 130, 140);
        app.run("raster.symbology", json!({"layer": id, "type": "shadedRelief", "rock": {"color": original.hex()}})).unwrap();
        let rock = move |app: &RustGisApp| match app.session.map().layer(id).unwrap().raster.as_ref().unwrap().style.renderer {
            RasterRenderer::ShadedRelief { rock: Some(rock), .. } => rock,
            ref other => panic!("expected rock relief, got {other:?}"),
        };
        let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 500.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                rock_on_slopes(app, ui, id, Some(rock(app)));
            },
            app,
        );
        h.run_steps(3);
        assert_eq!(rock(h.state()).color, original, "showing the control keeps its RGB");
        assert_eq!(h.query_all_by_role(Role::SpinButton).count(), 2, "the two slope fields");
        h.get_by_role(Role::ColorWell).click();
        h.run_steps(3);
        assert_eq!(h.query_all_by_role(Role::SpinButton).count(), 5, "two slopes plus RGB, with no opacity field");
        let before = h.state().session.undo_depth();
        let (node, tree) = h.query_all_by_role(Role::SpinButton).nth(2).unwrap().accesskit_node().locate();
        h.event(egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::SetValue,
            target_tree: tree,
            target_node: node,
            data: Some(ActionData::NumericValue(210.0)),
        }));
        h.run_steps(3);
        let edited = Rgba::rgb(210, 130, 140);
        assert_eq!(rock(h.state()).color, edited);
        assert_eq!(h.state().session.undo_depth(), before + 1);
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        assert_eq!(rock(h.state()).color, original);
        h.state_mut().run("edit.redo", Value::Null).unwrap();
        assert_eq!(rock(h.state()).color, edited);
    }

    /// The tones row (#3997) turns tones on over a ramp and a colored light (taking both off in one
    /// request, which the command would otherwise refuse), a pick sends all three tones as one Undo
    /// step, and unchecking it takes them off.
    #[test]
    fn the_tones_row_turns_tones_on_over_a_ramp_and_light_color_and_edits_them_undoably() {
        use egui::accesskit::{Action, ActionData, ActionRequest, Role};
        use egui_kittest::kittest::{NodeT, Queryable};
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use rustgis_engine::map::Rgba;

        let mut app = RustGisApp::with_sample();
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let r = Raster::new("dem", 2, 2, vec![vec![0.0, 1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let id = app.session.map_mut().add_raster("dem", rustgis_engine::map::RasterLayer::from_path(r, "dem.tif"));
        app.session.active_layer = Some(id);
        app.run("raster.symbology", json!({"layer": id, "type": "shadedRelief", "ramp": "Terrain", "sunColor": "#FFFBF3"})).unwrap();
        let relief = move |app: &RustGisApp| match app.session.map().layer(id).unwrap().raster.as_ref().unwrap().style.renderer {
            RasterRenderer::ShadedRelief { tones, ref ramp, sun_color, .. } => (tones, ramp.is_some(), sun_color),
            ref other => panic!("expected a relief, got {other:?}"),
        };
        assert_eq!(relief(&app), (None, true, Some(Rgba::rgb(255, 251, 243))));
        let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 500.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                relief_tones_row(app, ui, id, relief(app).0);
            },
            app,
        );
        h.run_steps(3);
        let before = h.state().session.undo_depth();
        let notices_before = h.state().session.notices.len();
        h.get_by_role(Role::CheckBox).click();
        h.run_steps(3);
        let (tones, ramped, sun) = relief(h.state());
        assert_eq!(tones.map(|t| t.flat), Some(Some(Rgba::rgb(0xE8, 0xE0, 0xD0))), "tones are on");
        assert!(!ramped && sun.is_none(), "the ramp and the light color were taken off with it");
        assert_eq!(h.state().session.undo_depth(), before + 1);
        let loss_notices: Vec<_> = h.state().session.notices[notices_before..]
            .iter()
            .filter(|n| n.loss() == Some(rustgis_engine::data::loss::LossCode::DroppedReliefColor))
            .collect();
        assert_eq!(loss_notices.len(), 1, "replacing ramp and colored light with tones reports one loss: {loss_notices:?}");

        h.get_all_by_role(Role::ColorWell).next().unwrap().click();
        h.run_steps(3);
        let (node, tree) = h.query_all_by_role(Role::SpinButton).next().unwrap().accesskit_node().locate();
        h.event(egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::SetValue,
            target_tree: tree,
            target_node: node,
            data: Some(ActionData::NumericValue(210.0)),
        }));
        h.run_steps(3);
        let picked = relief(h.state()).0.unwrap();
        assert_eq!(picked.shadow.map(|c| c.r()), Some(210), "the shadow tone took the pick");
        assert_eq!(picked.flat, Some(Rgba::rgb(0xE8, 0xE0, 0xD0)), "the other tones were sent as they were");
        assert_eq!(h.state().session.undo_depth(), before + 2);
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        assert_eq!(relief(h.state()).0.unwrap().shadow, Some(Rgba::rgb(0x3B, 0x4A, 0x6B)));

        h.get_by_role(Role::CheckBox).click();
        h.run_steps(3);
        assert_eq!(relief(h.state()).0, None, "unchecked, the tones are gone");
    }

    /// A tone the relief leaves at its default is sent as null, so it keeps following it.
    #[test]
    fn a_tone_pick_keeps_the_defaults_it_did_not_change() {
        use rustgis_engine::map::Rgba;
        let tones = ReliefTones { shadow: None, flat: Some(Rgba::rgb(10, 20, 30)), highlight: None };
        let sent = tones_with(tones, "highlight", Rgba::rgb(1, 2, 3));
        assert_eq!(sent, json!({"shadow": null, "flat": "#0A141E", "highlight": "#010203"}));
        assert_eq!(tone_shown(tones, "highlight"), Rgba::rgb(255, 255, 255));
        assert_eq!(tone_shown(tones, "flat"), Rgba::rgb(10, 20, 30));
        let shadow = tone_shown(tones, "shadow");
        assert!(shadow.r() < 10 && shadow.b() < 30 && shadow.b() > 0, "the flat ground's color, darker: {shadow:?}");
    }

    /// A light picker sends a colour only when the colour shown changes: a hue moved on a grey (the
    /// RGB unchanged) or black picked over the darkest grey it is sent as sends nothing, so leaves
    /// no empty Undo step; black over another colour is sent as that darkest grey.
    #[test]
    fn a_light_pick_that_changes_nothing_sends_nothing() {
        use rustgis_engine::map::Rgba;
        let grey = Rgba::rgb(128, 128, 128);
        assert_eq!(light_pick(egui::Color32::from_rgb(128, 128, 128), grey), None, "a hue moved on a grey");
        assert_eq!(light_pick(egui::Color32::BLACK, Rgba::rgb(1, 1, 1)), None, "black over the darkest grey");
        assert_eq!(light_pick(egui::Color32::BLACK, grey), Some(Rgba::rgb(1, 1, 1)));
        assert_eq!(light_pick(egui::Color32::from_rgb(149, 167, 187), grey), Some(Rgba::rgb(149, 167, 187)));
    }

    /// A toolbox's parts skip the empty ones and stop at the deepest level drawn, so a hostile
    /// manifest's `toolbox` neither adds blank groups nor nests a thousand deep (#3022).
    #[test]
    fn toolbox_parts_skip_empty_ones_and_stop_at_the_deepest_level() {
        fn parts(t: &str) -> Vec<&str> {
            toolbox_parts(t).collect()
        }
        assert_eq!(parts("Plugins › 1. Grid › Variograms"), ["Plugins", "1. Grid", "Variograms"]);
        assert_eq!(parts("Plugins ›  › Grid ›  › Examples › "), ["Plugins", "Grid", "Examples"]);
        assert_eq!(parts("Plugins › A › B"), parts("Plugins › A  ›  B "), "a part's own spaces are not part of its name");
        assert!(parts("").is_empty() && parts(" ›  › ").is_empty());
        let deep = vec!["a"; 300].join(" › ");
        assert!(deep.len() < 2_000);
        assert_eq!(toolbox_parts(&deep).count(), MAX_TOOLBOX_LEVELS);
    }

    /// A layer linked to its file says so after its name, with the file and what linking means
    /// (#2350); a copy, and the same layer once Load All Features copies it, don't. Another note
    /// (a change on disk) goes with it.
    #[test]
    fn a_layer_linked_to_its_file_says_so() {
        use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
        let dir = tempfile::tempdir().unwrap();
        let mut ds = Dataset::new("points", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), vec![V::Text("a".into())]);
        let path = dir.path().join("points.fgb");
        rustgis_engine::data::io::write_path(&ds, &path).unwrap();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let ctx = egui::Context::default();
        let add = |app: &mut RustGisApp, stream: bool| {
            app.session.run("layer.addData", &serde_json::json!({"path": path, "stream": stream})).unwrap()["layer"].as_u64().unwrap()
                as u32
        };
        let note = |app: &mut RustGisApp, id: u32| {
            let l = app.session.map().layer(id).unwrap().clone();
            layer_note(app, &l, &ctx)
        };
        let linked = add(&mut app, true);
        let (shown, detail, _) = note(&mut app, linked).unwrap();
        assert_eq!(shown, "(linked)");
        assert!(detail.contains(&*path.display().to_string()) && detail.contains("Load All Features"), "{detail}");
        let copied = add(&mut app, false);
        assert_eq!(note(&mut app, copied), None);
        app.session.run("layer.loadAll", &serde_json::json!({"layer": linked})).unwrap();
        assert_eq!(note(&mut app, linked), None, "Load All Features makes it a copy");
        // With another note: one parenthesis, both details.
        let again = add(&mut app, true);
        let l = app.session.map().layer(again).unwrap().clone();
        let other = Some(("(changed on disk)".to_string(), "Changed on disk.".to_string(), Some(false)));
        let (shown, detail, tint) = linked_note(&l, other).unwrap();
        assert_eq!(shown, "(linked, changed on disk)");
        assert!(detail.ends_with("\nChanged on disk."), "{detail}");
        assert_eq!(tint, Some(false));
    }

    /// A layer name is kept in logical order and painted in display form in a right-to-left
    /// interface (#3329).
    #[test]
    fn a_layer_name_is_painted_in_display_form() {
        let fa = crate::i18n::Lang::from_code("fa").unwrap();
        let text = "بافر 500 m";
        let mut app = RustGisApp::with_sample();
        app.run("layer.rename", serde_json::json!({"layer": "Cities", "name": text})).unwrap();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(300.0, 700.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                // No Persian font is needed to read what is painted.
                ui.ctx().set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                crate::i18n::set_current(fa);
                contents(app, ui, &Tokens::light());
                crate::i18n::set_current(crate::i18n::Lang::EN);
            },
            app,
        );
        h.run_steps(3);
        let painted: Vec<&str> = h
            .output()
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect();
        crate::i18n::set_current(fa);
        let shown = crate::i18n::shaped(text);
        crate::i18n::set_current(crate::i18n::Lang::EN);
        assert_ne!(shown, text);
        assert!(painted.contains(&shown.as_str()) && !painted.contains(&text), "{painted:?}");
    }

    /// A right-click on the map's entry at the top of the layer list opens the map's menu, whose
    /// Coordinate System… asks for the Coordinate Systems window (`ui.dialog`, which the window takes
    /// over when it is drawn). The menu of a map not in view greys the row, as the window changes only
    /// the map in view.
    #[test]
    fn right_clicking_the_map_entry_offers_its_coordinate_system() {
        use egui::{Event, Modifiers, PointerButton, Role};
        use egui_kittest::kittest::{NodeT, Queryable};
        let app = RustGisApp::with_sample();
        let name = app.session.map().name.clone();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(300.0, 700.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                contents(app, ui, &Tokens::light());
            },
            app,
        );
        h.run_steps(3);
        let at = h.get_by_role_and_label(Role::Button, &format!("Map: {name}")).rect().center();
        h.event(Event::PointerMoved(at));
        h.step();
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            h.step();
        }
        h.run_steps(2);
        h.get_by_label("Coordinate System…").click();
        h.run_steps(2);
        assert_eq!(h.state().dialogs.open, Some("coordinateSystem"));
        assert!(h.query_by_label("Coordinate System…").is_none(), "choosing the row closes the menu");

        // The new map comes into view, so the first one's menu is another map's.
        h.state_mut().run("map.new", json!({"name": "Second"})).unwrap();
        let app = h.into_state();
        let mut h = egui_kittest::Harness::builder().build_ui_state(move |ui, app: &mut RustGisApp| map_menu(app, ui, &name), app);
        h.run_steps(2);
        assert!(h.get_by_label("Coordinate System…").accesskit_node().is_disabled());
    }

    /// An editor sends back an image that draws as it is, and one refused for itself (not an
    /// image) as the circle it is drawn as, counted. The rule is render's
    /// `picture_marker_kept_refusal`, whose tests cover one refused only until a restart.
    #[test]
    fn an_editor_sends_an_image_that_cant_draw_as_its_circle() {
        let png =
            "iVBORw0KGgoAAAANSUhEUgAAABgAAAAMCAYAAAB4MH11AAAAIElEQVR4nGO4ICPznxQsE3OBJMwwasGoBaMWjFpAGAMALk9r//PjorkAAAAASUVORK5CYII=";
        let fine = Marker::Picture(rustgis_engine::map::Picture::new(png));
        assert_eq!(drawn_marker(fine), (fine, false));
        let broken = Marker::Picture(rustgis_engine::map::Picture::new("bm90IGFuIGltYWdl"));
        assert_eq!(drawn_marker(broken), (Marker::Circle, true));
    }

    /// A layer's drop shadow and outer glow (#3734) paint as soft shapes round its marker under its
    /// Layers patch: the shadow first, moved by its offset held to 3 points, then the glow widened
    /// by its spread, each in its colour at its opacity, cut 3 points round the patch; a size row's
    /// round its marker at the row's scale. Without them, or for a raster, nothing.
    #[test]
    fn a_patch_paints_its_layers_shadow_and_glow_under_it() {
        let mut app = RustGisApp::with_sample();
        let ctx = egui::Context::default();
        // Away from the screen's corner, which the clip is also cut to.
        let r = Rect::from_min_size(pos2(10.0, 10.0), vec2(18.0, 14.0));
        let painted = |app: &RustGisApp, name: &str, k: Option<f32>| {
            let l = app.session.map().layer_by_name(name).unwrap();
            let s = l.renderer.base_symbol();
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| beneath_patch(ui.painter(), r, &s, l, k));
            // (The font atlas's upload isn't handed to a renderer here.)
            out.textures_delta.clear();
            out.shapes
                .into_iter()
                .map(|c| match c.shape {
                    egui::Shape::Rect(rect) => (c.clip_rect, rect),
                    other => panic!("{other:?}"),
                })
                .collect::<Vec<_>>()
        };
        assert!(painted(&app, "Cities", None).is_empty());
        // 10 points across (held to 3), the default 1.5 down, a blur of 2, black at half; a glow of 1
        // point unblurred, white at 90%.
        app.run("layer.shadow", json!({"layer": "Cities", "dx": 10})).unwrap();
        app.run("layer.glow", json!({"layer": "Cities", "spread": 1, "blur": 0})).unwrap();
        let s = app.session.map().layer_by_name("Cities").unwrap().renderer.base_symbol();
        // The sample's city marker, at its own size, which the patch holds.
        assert!((4.0..=14.0).contains(&s.size), "{}", s.size);
        let d = s.size;
        let marker = Rect::from_center_size(r.center(), vec2(d, d));
        let shapes = painted(&app, "Cities", None);
        let [(clip, shadow), (_, glow)] = shapes.as_slice() else { panic!("{shapes:?}") };
        assert_eq!(*clip, r.expand(3.0));
        assert_eq!(
            (shadow.rect, shadow.blur_width, shadow.fill),
            (marker.translate(vec2(3.0, 1.5)), 4.0, egui::Color32::from_black_alpha(128))
        );
        assert_eq!((glow.rect, glow.blur_width, glow.fill), (marker.expand(1.0), 0.0, egui::Color32::from_white_alpha(230)));
        // A size row's marker drawn at a third of its size: the glow is round that.
        let small = Rect::from_center_size(r.center(), vec2(s.size / 3.0, s.size / 3.0));
        let shapes = painted(&app, "Cities", Some(1.0 / 3.0));
        let [_, (_, glow)] = shapes.as_slice() else { panic!("{shapes:?}") };
        assert_eq!(glow.rect, small.expand(1.0));
        // A wholly transparent layer's paint nothing, nor a raster's saved ones, as the map draws none.
        app.session.map_mut().layers.iter_mut().find(|l| l.name == "Cities").unwrap().transparency = 100.0;
        assert!(painted(&app, "Cities", None).is_empty());
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let grid = Raster::new("dem", 2, 2, vec![vec![0.0, 1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let id = app.session.map_mut().add_raster("dem", rustgis_engine::map::RasterLayer::from_path(grid, "dem.tif"));
        let dem = app.session.map_mut().layer_mut(id).unwrap();
        (dem.shadow, dem.glow) = (Some(Default::default()), Some(Default::default()));
        assert!(painted(&app, "dem", None).is_empty());
    }

    /// The marker Size box steps within the 1 to 80 points `layer.marker` takes: egui adds an arrow
    /// key's step after it clamps to the range, so a step up from 80 would ask for 80.1, which the
    /// command sets to 80 with a notice (#4207).
    #[test]
    fn the_marker_size_box_steps_within_the_commands_range() {
        use egui::accesskit::{Action, ActionRequest, Role};
        use egui_kittest::kittest::{NodeT, Queryable};
        use rustgis_engine::map::symbology::{MAX_MARKER_SIZE, MIN_MARKER_SIZE};
        let mut app = RustGisApp::with_sample();
        let id = app.session.map().layer_by_name("Cities").unwrap().id;
        app.session.active_layer = Some(id);
        app.run("layer.symbology", json!({"layer": id, "type": "single"})).unwrap();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 1400.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                symbology(app, ui, &Tokens::light());
            },
            app,
        );
        h.run_steps(3);
        let size = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer(id).unwrap().renderer.base_symbol().size;
        let step = |h: &mut egui_kittest::Harness<'_, RustGisApp>, action: Action| {
            let (node, tree) = h.get_by_role_and_label(Role::SpinButton, "Size").accesskit_node().locate();
            h.event(egui::Event::AccessKitActionRequest(ActionRequest { action, target_tree: tree, target_node: node, data: None }));
            h.run_steps(3);
        };
        // A step one inside each end moves the size, so the steps below reach the box.
        for (from, action) in [(MAX_MARKER_SIZE - 1.0, Action::Increment), (MIN_MARKER_SIZE + 1.0, Action::Decrement)] {
            h.state_mut().run("layer.marker", json!({"layer": id, "size": from})).unwrap();
            h.run_steps(3);
            step(&mut h, action);
            assert_ne!(size(&h), from, "{action:?} from {from}");
        }
        for (from, action) in [(MAX_MARKER_SIZE, Action::Increment), (MIN_MARKER_SIZE, Action::Decrement)] {
            h.state_mut().run("layer.marker", json!({"layer": id, "size": from})).unwrap();
            h.run_steps(3);
            let mark = h.state().session.notice_mark();
            step(&mut h, action);
            assert_eq!(size(&h), from, "{action:?} from {from}");
            let said: Vec<_> = h.state().session.notices_since(mark).iter().filter(|n| n.text.contains("Marker size")).collect();
            assert!(said.is_empty(), "{action:?} from {from}: {said:?}");
        }
    }

    /// A point layer given an image by `layer.marker` shows it in its patch (the Layers row and the
    /// symbol editor's swatch), and a stroke's image marker shows on the stroke editor's line, not
    /// circles (#2266).
    #[test]
    fn a_picture_marker_shows_in_its_patch() {
        let png =
            "iVBORw0KGgoAAAANSUhEUgAAABgAAAAMCAYAAAB4MH11AAAAIElEQVR4nGO4ICPznxQsE3OBJMwwasGoBaMWjFpAGAMALk9r//PjorkAAAAASUVORK5CYII=";
        let mut app = RustGisApp::with_sample();
        app.run("layer.marker", json!({"layer": "Cities", "image": png, "size": 14})).unwrap();
        let l = app.session.map().layer_by_name("Cities").unwrap();
        let (s, g) = (l.renderer.base_symbol(), l.geometry_type());
        let ctx = egui::Context::default();
        let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(18.0, 14.0));
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| patch(ui.painter(), r, &s, g, Stack::default()));
        // The image alone: one mesh on its own texture (not the font atlas's), and no circle.
        let image = |c: &egui::epaint::ClippedShape| matches!(&c.shape, egui::Shape::Mesh(m) if m.texture_id != egui::TextureId::default());
        assert_eq!(out.shapes.len(), 1);
        assert!(out.shapes.iter().all(image));
        // On the stroke editor's line: once at its middle, once more at each end.
        let one = LineMarkers { mark: LineMark::Marker(s.marker), size: 12.0, at: Placements::MIDDLE, ..LineMarkers::default() };
        let ends = LineMarkers { at: Placements::VERTICES, ..one };
        for (m, n) in [(one, 1), (ends, 2)] {
            let line = |ui: &mut Ui| marker_preview(ui.painter(), &m, (0.0, 80.0), 7.0, 1.0, egui::Color32::RED, 1.0);
            let shapes = ctx.run_ui(egui::RawInput::default(), line).shapes;
            assert_eq!((shapes.len(), shapes.iter().all(image)), (n, true), "{:?}", m.at);
        }
        // (Its texture's upload isn't handed to a renderer here.)
        out.textures_delta.clear();
    }

    /// The shapes a patch paints in an 18×14 box for layer `name`'s symbol, with its stack or
    /// without, its point scaled by `k` as a size row's.
    fn patch_shapes(app: &RustGisApp, name: &str, stacked: bool, k: Option<f32>) -> Vec<egui::epaint::ClippedShape> {
        let l = app.session.map().layer_by_name(name).unwrap();
        let stack = if stacked { Stack::of(l, &[], &[]) } else { Stack::default() };
        let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(18.0, 14.0));
        let draw = |ui: &mut Ui| patch_sized(ui.painter(), r, &l.renderer.base_symbol(), l.geometry_type(), k, stack);
        let mut out = egui::Context::default().run_ui(egui::RawInput::default(), draw);
        // (The font atlas's upload isn't handed to a renderer here.)
        out.textures_delta.clear();
        out.shapes
    }

    /// The colours `shapes` paint with, in order: fills, then outlines.
    fn inks(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Color32> {
        use egui::Shape;
        shapes
            .iter()
            .flat_map(|c| match &c.shape {
                Shape::LineSegment { stroke, .. } => vec![stroke.color],
                Shape::Rect(r) => vec![r.fill, r.stroke.color],
                Shape::Circle(c) => vec![c.fill, c.stroke.color],
                Shape::Path(p) => vec![p.fill, solid(&p.stroke)],
                Shape::Mesh(m) => m.vertices.first().map(|v| v.color).into_iter().collect(),
                _ => Vec::new(),
            })
            .filter(|c| c.a() > 0)
            .collect()
    }

    /// A path's stroke colour (none for a gradient's).
    fn solid(s: &egui::epaint::PathStroke) -> egui::Color32 {
        match s.color {
            egui::epaint::ColorMode::Solid(c) if s.width > 0.0 => c,
            _ => egui::Color32::TRANSPARENT,
        }
    }

    /// The shapes `marks` paint in an 18×14 patch of a point layer, cut to its box, and the box.
    fn marks_shapes(marks: &[LineStroke], base: &Symbol) -> (Vec<egui::Shape>, Rect) {
        let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(18.0, 14.0));
        let stack = Stack { strokes: marks, ..Stack::default() };
        let mut out = egui::Context::default()
            .run_ui(egui::RawInput::default(), |ui| patch_sized(ui.painter(), r, base, GeometryType::Point, None, stack));
        out.textures_delta.clear();
        (out.shapes.into_iter().map(|c| c.shape).collect(), r)
    }

    /// The map's outline of `shape` `size` across at `at`, turned `angle` degrees clockwise.
    fn map_outline(shape: Marker, at: egui::Pos2, size: f32, angle: f32) -> Vec<egui::Pos2> {
        let rot = egui::emath::Rot2::from_angle(angle.to_radians());
        rustgis_engine::render::marker_outline(shape, 0.0, 0.0, size / 2.0).into_iter().map(|(x, y)| at + rot * vec2(x, y)).collect()
    }

    /// Whether two outlines are the same, to a thousandth of a point.
    fn same_outline(a: &[egui::Pos2], b: &[egui::Pos2]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(p, q)| p.distance(*q) < 1e-3)
    }

    /// A class's marks show in their own shapes in its patch (the Layers pane's rows, the
    /// Symbology pane's class rows) and the Marks preview, with the map's outline of each, not as
    /// circles: a triangle, a diamond, a star, a turned square, and a diamond under a hash mark.
    #[test]
    fn marks_show_their_own_shapes() {
        let (blue, green, white) =
            (egui::Color32::from_rgb(0x15, 0x65, 0xC0), egui::Color32::from_rgb(0x2E, 0x7D, 0x32), egui::Color32::WHITE);
        let mut app = RustGisApp::with_sample();
        let text = "name,type,lon,lat\nA,triangle,0,0\nB,diamond,1,0\nC,star,2,0\nD,square 30°,3,0\n";
        app.run("layer.addDataText", json!({"fileName": "Points.csv", "text": text})).unwrap();
        app.run("layer.symbology", json!({"layer": "Points", "type": "unique", "field": "type"})).unwrap();
        let classes = [
            ("triangle", json!([{"color": "#1565C0", "width": 0.8, "markers": {"mark": "triangle", "size": 12, "outline": "#FFFFFF"}}])),
            (
                "diamond",
                json!([
                    {"color": "#2E7D32", "markers": {"mark": "diamond", "size": 12}},
                    {"color": "#FFFFFF", "width": 1.5, "markers": {"mark": "hash", "size": 12, "angle": 45, "rotate": false}}
                ]),
            ),
            ("star", json!([{"color": "#1565C0", "width": 0.8, "markers": {"mark": "star", "size": 12, "outline": "#FFFFFF"}}])),
            ("square 30°", json!([{"color": "#1565C0", "markers": {"mark": "square", "size": 10, "angle": 30}}])),
        ];
        for (value, strokes) in classes {
            app.run("layer.lineStrokes", json!({"layer": "Points", "value": value, "strokes": strokes})).unwrap();
        }
        let l = app.session.map().layer_by_name("Points").unwrap();
        let base = l.renderer.base_symbol();
        let marks = |v: &str| l.renderer.class_strokes(&ClassRef::Value(v.into())).unwrap().to_vec();
        let paths = |shapes: &[egui::Shape]| -> Vec<egui::epaint::PathShape> {
            shapes.iter().filter_map(|s| if let egui::Shape::Path(p) = s { Some(p.clone()) } else { None }).collect()
        };
        let circles = |shapes: &[egui::Shape]| shapes.iter().any(|s| matches!(s, egui::Shape::Circle(_)));

        // The triangle, at the map's size (fits the box), filled blue and outlined white.
        let (shapes, r) = marks_shapes(&marks("triangle"), &base);
        let at = r.center();
        let k = (7.0 / mark_reach(&marks("triangle")[0], &marks("triangle")[0].markers.unwrap(), &base)).min(1.0);
        let tri = paths(&shapes);
        assert!(!circles(&shapes), "no circle");
        assert_eq!(tri.len(), 1);
        assert!(same_outline(&tri[0].points, &map_outline(Marker::Triangle, at, 12.0 * k, 0.0)), "the map's triangle: {:?}", tri[0].points);
        assert_eq!((tri[0].fill, solid(&tri[0].stroke)), (blue, white));

        // The diamond, and the white hash mark over it at 45°.
        let (shapes, _) = marks_shapes(&marks("diamond"), &base);
        assert!(!circles(&shapes), "no circle");
        let diamond = paths(&shapes);
        assert_eq!(diamond.len(), 1);
        assert_eq!(diamond[0].points.len(), 4, "a diamond's four corners");
        assert_eq!(diamond[0].fill, green);
        let Some(egui::Shape::LineSegment { points: [a, b], stroke }) = shapes.last() else { panic!("the hash mark last: {shapes:?}") };
        assert_eq!(stroke.color, white, "over the diamond, in its colour");
        let d = *b - *a;
        assert!((d.x - (-d.y)).abs() < 1e-3 && d.x > 0.0, "turned 45° clockwise from upright: {d:?}");

        // The star: a fan of its fill under the map's ten-pointed outline in white.
        let (shapes, r) = marks_shapes(&marks("star"), &base);
        assert!(!circles(&shapes), "no circle");
        assert!(matches!(&shapes[0], egui::Shape::Mesh(m) if m.vertices.len() == 11 && m.vertices.iter().all(|v| v.color == blue)));
        let star = paths(&shapes);
        assert_eq!((star.len(), star[0].points.len(), solid(&star[0].stroke)), (1, 10, white));
        let k = (7.0 / mark_reach(&marks("star")[0], &marks("star")[0].markers.unwrap(), &base)).min(1.0);
        assert!(same_outline(&star[0].points, &map_outline(Marker::Star, r.center(), 12.0 * k, 0.0)));
        // Its points reach past its half size, and stay in the box.
        assert!(star[0].points.iter().all(|p| r.expand(0.01).contains(*p)), "the star's points in the box");

        // A square turned by its angle, as the map turns it.
        let (shapes, r) = marks_shapes(&marks("square 30°"), &base);
        let square = paths(&shapes);
        let k = (7.0 / mark_reach(&marks("square 30°")[0], &marks("square 30°")[0].markers.unwrap(), &base)).min(1.0);
        assert!(same_outline(&square[0].points, &map_outline(Marker::Square, r.center(), 10.0 * k, 30.0)), "{:?}", square[0].points);

        // Every shape but the circle draws without one, in the Marks preview too.
        for shape in Marker::ALL {
            let mark = [LineStroke {
                color: Some(rustgis_engine::map::Rgba::rgb(0, 0, 255)),
                markers: Some(LineMarkers { mark: LineMark::Marker(shape), size: 10.0, ..LineMarkers::default() }),
                ..LineStroke::default()
            }];
            let mut preview = egui::Context::default()
                .run_ui(egui::RawInput::default(), |ui| marks_preview(ui.painter(), pos2(50.0, 20.0), &mark, &base, 1.0, false));
            preview.textures_delta.clear();
            let shapes: Vec<egui::Shape> = preview.shapes.into_iter().map(|c| c.shape).collect();
            assert_eq!(circles(&shapes), shape == Marker::Circle, "{shape:?}");
        }
    }

    /// A point symbol's own marker (no marks) draws the map's outline of its shape too, through the
    /// same painter as the marks, so the two can't differ.
    #[test]
    fn a_symbols_marker_shows_the_maps_shape() {
        for shape in [Marker::Square, Marker::Triangle, Marker::Diamond] {
            let base = Symbol { marker: shape, size: 10.0, ..Symbol::default_for(GeometryType::Point, 0) };
            let (shapes, r) = marks_shapes(&[], &base);
            let drawn: Vec<_> =
                shapes.iter().filter_map(|s| if let egui::Shape::Path(p) = s { Some(p.points.clone()) } else { None }).collect();
            assert_eq!(drawn.len(), 1, "{shape:?}");
            assert!(same_outline(&drawn[0], &map_outline(shape, r.center(), 10.0, 0.0)), "{shape:?}: {:?}", drawn[0]);
        }
    }

    /// A picture or character turned off its axes is given room for its corners, and a plain
    /// symbol's shape at the largest size stays inside its patch, a star's top point too.
    #[test]
    fn turned_and_pointed_marks_fit_their_patches() {
        let base = Symbol::default_for(GeometryType::Point, 0);
        let glyph = rustgis_engine::map::Glyph { ch: 'A', font: Default::default() };
        for marker in [Marker::Picture(rustgis_engine::map::Picture::default()), Marker::Char(glyph)] {
            let reach = |angle: f32| {
                let m = LineMarkers { mark: LineMark::Marker(marker), size: 14.0, angle, ..LineMarkers::default() };
                mark_reach(&LineStroke { markers: Some(m), ..LineStroke::default() }, &m, &base)
            };
            assert!((reach(0.0) - 7.0).abs() < 1e-4 && (reach(90.0) - 7.0).abs() < 1e-4, "{:?}", (reach(0.0), reach(90.0)));
            assert!((reach(45.0) - 7.0 * std::f32::consts::SQRT_2).abs() < 1e-4, "{}", reach(45.0));
        }
        for shape in [Marker::Star, Marker::Diamond, Marker::Triangle, Marker::Square] {
            let base = Symbol { marker: shape, size: 14.0, ..Symbol::default_for(GeometryType::Point, 0) };
            let (shapes, r) = marks_shapes(&[], &base);
            let points: Vec<egui::Pos2> = shapes
                .iter()
                .flat_map(|s| match s {
                    egui::Shape::Path(p) => p.points.clone(),
                    egui::Shape::Mesh(m) => m.vertices.iter().map(|v| v.pos).collect(),
                    _ => Vec::new(),
                })
                .collect();
            assert!(!points.is_empty(), "{shape:?}");
            assert!(points.iter().all(|p| r.expand(1e-3).contains(*p)), "{shape:?}: {points:?} outside {r:?}");
        }
        // With the widest outline, the outline's half width fits too, and its joins are cut to the patch.
        for shape in [Marker::Star, Marker::Diamond, Marker::Triangle, Marker::Square, Marker::Circle] {
            let base = Symbol {
                marker: shape,
                size: 14.0,
                stroke: rustgis_engine::map::Rgba::rgb(0, 0, 0),
                stroke_width: 2.0,
                ..Symbol::default_for(GeometryType::Point, 0)
            };
            let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(18.0, 14.0));
            let mut out = egui::Context::default()
                .run_ui(egui::RawInput::default(), |ui| patch_sized(ui.painter(), r, &base, GeometryType::Point, None, Stack::default()));
            out.textures_delta.clear();
            assert!(!out.shapes.is_empty(), "{shape:?}");
            assert!(out.shapes.iter().all(|c| r.contains_rect(c.clip_rect)), "{shape:?}: cut to the patch");
            let inside = r.shrink(1.0 - 1e-3);
            for c in &out.shapes {
                let fits = match &c.shape {
                    egui::Shape::Path(p) => p.points.iter().all(|q| inside.contains(*q)),
                    egui::Shape::Mesh(m) => m.vertices.iter().all(|v| inside.contains(v.pos)),
                    egui::Shape::Circle(dot) => inside.contains_rect(Rect::from_center_size(dot.center, vec2(2.0, 2.0) * dot.radius)),
                    _ => true,
                };
                assert!(fits, "{shape:?}: {:?} reaches past {inside:?}", c.shape);
            }
        }
    }

    /// A row's patch shows the stack the map draws its features with, cut to its box (#2490): a
    /// line's casing and dashed core, a polygon's fills under its outline, a point's marks (a size
    /// row's at its scale). A layer with none keeps the patch it had.
    #[test]
    fn a_patch_shows_its_layers_stack() {
        let (black, red, green) = (egui::Color32::BLACK, egui::Color32::from_rgb(255, 0, 0), egui::Color32::from_rgb(0, 200, 0));
        let mut app = RustGisApp::with_sample();
        for name in ["Rivers", "Lakes", "Cities"] {
            assert_eq!(patch_shapes(&app, name, true, None), patch_shapes(&app, name, false, None), "{name} has no stack");
        }
        let strokes = json!([{"color": "#000000", "width": 6}, {"color": "#FF0000", "width": 2, "dash": [2, 2], "cap": "flat"}]);
        app.run("layer.lineStrokes", json!({"layer": "Rivers", "strokes": strokes})).unwrap();
        let fills = json!([{"color": "#00C800"}, {"color": "#000000", "pattern": "hatch", "spacing": 3}]);
        app.run("layer.fillLayers", json!({"layer": "Lakes", "fills": fills})).unwrap();
        app.run(
            "layer.lineStrokes",
            json!({"layer": "Cities", "strokes": [{"color": "#FF0000", "markers": {"mark": "circle", "size": 10}}]}),
        )
        .unwrap();
        let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(18.0, 14.0));
        let map = app.session.map();
        let symbol = |name: &str| map.layer_by_name(name).unwrap().renderer.base_symbol();

        let line = patch_shapes(&app, "Rivers", true, None);
        let ink = inks(&line);
        assert_eq!(ink.first(), Some(&black), "the casing first");
        assert!(ink.iter().filter(|c| **c == red).count() > 2, "the core's dashes over it");
        assert!(!ink.contains(&c32(symbol("Rivers").stroke)), "not the symbol's single line");
        assert!(line.iter().all(|c| r.contains_rect(c.clip_rect)), "cut to the box");

        let polygon = inks(&patch_shapes(&app, "Lakes", true, None));
        assert_eq!(polygon.first(), Some(&green), "the fill");
        assert!(polygon.contains(&black), "the hatch over it");
        assert_eq!(polygon.last(), Some(&c32(symbol("Lakes").stroke)), "the outline over both");

        let across = |k| {
            let shapes = patch_shapes(&app, "Cities", true, k);
            assert!(!inks(&shapes).contains(&c32(symbol("Cities").fill)), "the mark, not the symbol's marker");
            shapes.iter().find_map(|c| {
                matches!(&c.shape, egui::Shape::Circle(dot) if dot.fill == red).then(|| c.shape.visual_bounding_rect().width())
            })
        };
        assert_eq!(across(None), Some(10.0), "the mark as large as the map draws it");
        assert_eq!(across(Some(0.5)), Some(5.0), "a size row's at its scale");

        // Size rows share the scale that fits the largest: its symbol, or its marks when larger.
        let cities = map.layer_by_name("Cities").unwrap();
        let row = |size: f32, mark: f32| LegendEntry {
            label: String::new(),
            symbol: Symbol { size, ..symbol("Cities") },
            strokes: vec![LineStroke { markers: Some(LineMarkers { size: mark, ..LineMarkers::default() }), ..LineStroke::default() }],
            fills: Vec::new(),
            fallback: false,
            count: None,
            sized: false,
            numbers_from: None,
        };
        assert_eq!(size_rows_scale(cities, &[row(10.0, 4.0), row(20.0, 7.0)]), 1.0, "marks that fit as drawn");
        assert_eq!(size_rows_scale(cities, &[row(10.0, 14.0), row(20.0, 28.0)]), 0.5, "the largest marks, not the symbol");

        // A plain symbol's outline keeps its width at the rows' scale: the largest circle, ringed
        // 2 points wide, is scaled to leave room for it, and is drawn inside its box.
        let plain = {
            let mut l = cities.clone();
            l.line_strokes.clear();
            l
        };
        let ringed = |size: f32| LegendEntry {
            symbol: Symbol {
                marker: Marker::Circle,
                size,
                stroke: rustgis_engine::map::Rgba::rgb(0, 0, 0),
                stroke_width: 2.0,
                ..symbol("Cities")
            },
            strokes: Vec::new(),
            ..row(size, 0.0)
        };
        let k = size_rows_scale(&plain, &[ringed(14.0), ringed(28.0)]);
        assert!((k - 12.0 / 28.0).abs() < 1e-6, "{k}");
        for odd in [0.0, -28.0, f32::NAN, f32::INFINITY] {
            assert_eq!(size_rows_scale(&plain, &[ringed(odd), ringed(10.0)]), 1.0, "a row {odd} in size sets no scale");
        }
        let mut out = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
            patch_sized(ui.painter(), r, &ringed(28.0).symbol, GeometryType::Point, Some(k), Stack::default())
        });
        out.textures_delta.clear();
        let bounds = out.shapes.iter().map(|c| c.shape.visual_bounding_rect()).fold(Rect::NOTHING, |a, b| a.union(b));
        assert!(r.expand(1e-3).contains_rect(bounds), "{bounds:?} outside {r:?}");

        // As the map: an outline-only mark shows its outline, and a line of no width isn't drawn.
        let blue = egui::Color32::from_rgb(0, 0, 255);
        let hollow = json!([{"color": "#00000000", "width": 2, "markers": {"mark": "square", "size": 10, "outline": "#0000FF"}}]);
        app.run("layer.lineStrokes", json!({"layer": "Cities", "strokes": hollow})).unwrap();
        assert!(inks(&patch_shapes(&app, "Cities", true, None)).contains(&blue), "the hollow square's outline");
        let unseen = json!([{"color": "#000000", "width": 6}, {"color": "#0000FF", "width": 0}]);
        app.run("layer.lineStrokes", json!({"layer": "Rivers", "strokes": unseen})).unwrap();
        assert!(!inks(&patch_shapes(&app, "Rivers", true, None)).contains(&blue), "no line of no width");
        let ticks = json!([{"color": "#0000FF", "width": 0, "markers": {"mark": "hash", "size": 6}}]);
        app.run("layer.lineStrokes", json!({"layer": "Rivers", "strokes": ticks})).unwrap();
        assert!(!inks(&patch_shapes(&app, "Rivers", true, None)).contains(&blue), "no hash marks of no width along a line");
        // A wide outline counts in the fit: the whole mark stays in the box.
        let ringed = json!([{"color": "#FF0000", "width": 8, "markers": {"mark": "circle", "size": 10, "outline": "#0000FF"}}]);
        app.run("layer.lineStrokes", json!({"layer": "Cities", "strokes": ringed})).unwrap();
        let shapes = patch_shapes(&app, "Cities", true, None);
        assert!(inks(&shapes).contains(&blue), "the outline");
        assert!(shapes.iter().all(|c| r.expand(0.01).contains_rect(c.shape.visual_bounding_rect())), "inside the box, outline and all");
    }

    /// The stroke and fill editors send an image back with every change, so it is kept; one that
    /// can't be drawn (a file's, not kept or not an image) becomes the circle it showed as, which
    /// is said, rather than every change being refused (#2266).
    #[test]
    fn the_editors_keep_an_image_and_replace_one_that_cannot_be_drawn() {
        use base64::Engine;
        use rustgis_engine::map::Picture;
        use rustgis_engine::map::fills::{FillLayer, FillPattern};
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(6, 3, image::Rgba([10, 120, 230, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let image = Marker::Picture(Picture::new(&base64::engine::general_purpose::STANDARD.encode(&png)));
        let broken = Marker::Picture(Picture::new("bm90IGFuIGltYWdl"));
        let dropped = Marker::Picture(Picture::read(&"A".repeat(rustgis_engine::map::symbology::MAX_PICTURE_BYTES + 4)));
        assert!(matches!(dropped, Marker::Picture(p) if p.is_dropped()));
        let mut app = RustGisApp::with_sample();
        // The notices of replaced images since `mark`, one per change, with how many and where.
        let said = |app: &RustGisApp, mark| -> Vec<String> {
            app.session
                .notices_since(mark)
                .iter()
                .filter(|n| n.text.contains("replaced by the circles") && !n.error)
                .map(|n| n.text.clone())
                .collect()
        };
        let marks = |shape| LineMarkers { mark: LineMark::Marker(shape), size: 9.0, ..LineMarkers::default() };
        let stroke = |shape| LineStroke { markers: Some(marks(shape)), ..LineStroke::default() };
        for layer in ["Rivers", "Cities"] {
            app.session.active_layer = app.session.map().layer_by_name(layer).map(|l| l.id);
            let strokes = |app: &RustGisApp| app.session.map().layer_by_name(layer).unwrap().line_strokes.clone();
            let mark = app.session.notice_mark();
            set_strokes(&mut app, None, &[stroke(image)]);
            assert_eq!(strokes(&app), [stroke(image)], "{layer}: kept");
            assert!(said(&app, mark).is_empty());
            let mark = app.session.notice_mark();
            set_strokes(&mut app, None, &[stroke(broken), stroke(dropped), stroke(image)]);
            assert_eq!(strokes(&app), [stroke(Marker::Circle), stroke(Marker::Circle), stroke(image)], "{layer}");
            assert_eq!(
                said(&app, mark),
                [format!("Image markers that can't be drawn were replaced by the circles they showed as: 2 on \"{layer}\"")]
            );
        }
        app.session.active_layer = app.session.map().layer_by_name("Countries").map(|l| l.id);
        let dots = |marker| FillLayer {
            level: None,
            color: None,
            pattern: FillPattern::Dots {
                marker,
                size: 5.0,
                outline: None,
                outline_width: 0.0,
                spacing: [9.0, 9.0],
                displacement: [0.0, 0.0],
                offset: [0.0, 0.0],
            },
        };
        let fills = |app: &RustGisApp| app.session.map().layer_by_name("Countries").unwrap().fill_layers.clone();
        crate::fill_editor::set_fills(&mut app, None, &[dots(image)]);
        assert_eq!(fills(&app), [dots(image)]);
        let mark = app.session.notice_mark();
        crate::fill_editor::set_fills(&mut app, None, &[dots(broken), dots(image)]);
        assert_eq!(fills(&app), [dots(Marker::Circle), dots(image)]);
        assert_eq!(said(&app, mark), ["Image markers that can't be drawn were replaced by the circles they showed as: 1 on \"Countries\""]);
    }

    /// Find Tools finds a tool by what it shows in the interface's language as well as by its
    /// English name and id, without minding case or accents (#2224).
    #[test]
    fn find_tools_matches_the_shown_name_without_accents() {
        let dissolve = rustgis_engine::analysis::tool("dissolve").expect("the built-in Dissolve");
        let kernel = rustgis_engine::analysis::tool("kernelDensity").expect("the built-in Kernel Density");
        let fold = rustgis_engine::plugins::TreeNode::fold;
        crate::i18n::set_current(crate::i18n::Lang::from_code("pt").expect("Portuguese"));
        let shown = crate::i18n::t_raw(dissolve.name);
        assert_ne!(shown, dissolve.name, "the test needs Dissolve translated into Portuguese");
        assert!(tool_matches(&fold(shown), dissolve), "{shown}");
        assert!(tool_matches(&fold("DISSOLVE"), dissolve), "the English name still finds it");
        assert!(tool_matches(&fold("dissolve"), dissolve) && tool_matches("", dissolve));
        let shown = crate::i18n::t_raw(kernel.name);
        let plain: String = fold(shown);
        assert!(tool_matches(&plain, kernel), "{shown} without its accents or case");
        assert!(!tool_matches(&fold("curvas de nivel"), dissolve));
        crate::i18n::set_current(crate::i18n::Lang::EN);
        assert!(!tool_matches(
            &fold(crate::i18n::Lang::from_code("pt").map(|pt| crate::i18n::tr_raw(pt, dissolve.name)).unwrap_or("")),
            dissolve
        ));
    }

    #[test]
    fn the_form_keeps_invalid_snap_distances_for_validation() {
        for tool in ["traceNetwork", "serviceArea", "odCostMatrix"] {
            let snap = |v| tool_form_number(tool, "snapDistance", v);
            for text in ["NaN", "inf", "-inf", "1e400", "abc"] {
                assert_eq!(snap(text), json!(text), "{tool}");
            }
            assert_eq!(snap("0"), json!(0.0));
            assert_eq!(snap(" 12.5 "), json!(12.5));
        }
        assert_eq!(tool_form_number("odCostMatrix", "cutoff", "NaN"), Value::Null);
        assert_eq!(tool_form_number("plugin.example", "snapDistance", "inf"), Value::Null);
    }

    #[test]
    fn clip_requires_an_explicit_mask_in_the_tool_form() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};

        let mut app = RustGisApp::with_sample();
        app.run("layer.select", json!({"layer": "Countries"})).unwrap();
        app.run("ui.gp.open", json!({"tool": "clip"})).unwrap();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 550.0)).build_ui_state(
            move |ui, app| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let tokens = Tokens::get(ui.ctx());
                geoprocessing(app, ui, &tokens);
            },
            app,
        );
        h.run();
        assert_eq!(h.state().gp.values.get("input").map(String::as_str), Some("Countries"));
        assert!(h.get_by_role_and_label(Role::Button, "Run").accesskit_node().is_disabled());
        h.get_by_role_and_label(Role::ComboBox, "Clip Features").click();
        h.run();
        h.get_by_label("Lakes").click();
        h.run();
        assert_eq!(h.state().gp.values.get("clip").map(String::as_str), Some("Lakes"));
        assert!(!h.get_by_role_and_label(Role::Button, "Run").accesskit_node().is_disabled());

        h.state_mut().run("ui.gp.open", json!({"tool": "clip", "values": {"clip": "Countries"}})).unwrap();
        h.run();
        assert_eq!(h.state().gp.values.get("clip").map(String::as_str), Some("Countries"));
        assert!(!h.get_by_role_and_label(Role::Button, "Run").accesskit_node().is_disabled());
    }

    #[test]
    fn trace_network_starts_without_barriers() {
        let mut app = RustGisApp::with_sample();
        app.session.active_layer = app.session.map().layer_by_name("Cities").map(|l| l.id);
        app.run("ui.gp.open", json!({"tool":"traceNetwork"})).unwrap();
        assert_eq!(app.gp.values.get("starts").map(String::as_str), Some("Cities"));
        assert!(!app.gp.values.contains_key("barriers"));
        let layer = app.session.map().layer_by_name(&app.gp.values["network"]).unwrap();
        assert_eq!(layer.geometry_type(), GeometryType::Polyline);
    }

    /// An external tool's optional layer inputs stay empty until they're picked, and its required
    /// ones start at the active layer; a built-in tool's optional one still follows it (#1517).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_form_leaves_an_external_tool_s_optional_layers_empty() {
        // Its suite is registered for the whole process: in its own, so that a test counting the
        // tools (`tool_ids_are_offered_for_gp_runs_tool`) doesn't see it come in between reads.
        if crate::isolate_account_test("panes::tests::the_form_leaves_an_external_tool_s_optional_layers_empty") {
            return;
        }
        use rustgis_engine::analysis::{ParamSpec as P, ToolSpec, external_placeholder, register_external};
        const fn layer(name: &'static str, kind: ParamKind, required: bool) -> P {
            P { name, label: name, kind, required, default: "", help: "" }
        }
        const PARAMS: &[P] = &[
            layer("layer", ParamKind::Layer, false),
            layer("needed", ParamKind::Layer, true),
            layer("neededVector", ParamKind::VectorLayer, true),
            layer("raster", ParamKind::RasterLayer, false),
            layer("vector", ParamKind::VectorLayer, false),
            layer("polygon", ParamKind::PolygonLayer, false),
            layer("point", ParamKind::PointLayer, false),
            P { name: "named", label: "named", kind: ParamKind::VectorLayer, required: false, default: "\"Countries\"", help: "" },
            P { name: "text", label: "text", kind: ParamKind::Text, required: false, default: "\"soft\"", help: "" },
        ];
        const RASTER: &[P] = &[layer("mask", ParamKind::VectorLayer, false), layer("dem", ParamKind::RasterLayer, true)];
        register_external(
            "formTest",
            || {
                let tool = |id, params| ToolSpec { id, name: id, toolbox: "Form test", summary: "", params, run: external_placeholder };
                vec![tool("formTest:optional", PARAMS), tool("formTest:raster", RASTER)]
            },
            |_, _, _| Err("not run".into()),
        );
        let mut app = RustGisApp::with_sample();
        app.session.active_layer = app.session.map().layer_by_name("Cities").map(|l| l.id);

        app.run("ui.gp.open", json!({"tool": "formTest:optional"})).unwrap();
        assert_eq!(app.gp.tool, Some("formTest:optional"));
        let filled = |app: &RustGisApp, name: &str| app.gp.values.get(name).cloned();
        assert_eq!(filled(&app, "needed").as_deref(), Some("Cities"));
        assert_eq!(filled(&app, "neededVector").as_deref(), Some("Cities"));
        for name in ["layer", "raster", "vector", "polygon", "point"] {
            assert_eq!(filled(&app, name), None, "{name}");
        }
        assert_eq!(filled(&app, "text").as_deref(), Some("soft"));
        assert_eq!(filled(&app, "named").as_deref(), Some("Countries"), "the default a run would use");
        // Its picker offers no `—`, which would run with that default too; another optional one does.
        let offered: Vec<bool> = ["named", "vector", "raster", "polygon", "point", "layer", "neededVector", "needed"]
            .iter()
            .map(|n| no_layer_offered(PARAMS.iter().find(|p| p.name == *n).unwrap()))
            .collect();
        assert_eq!(offered, [false, true, true, true, true, true, false, false]);
        // Its fields and a new output's name come from the required layer, which is filled, not
        // the optional one before it, which is empty.
        let spec = rustgis_engine::analysis::tool("formTest:optional").unwrap();
        assert_eq!(first_layer(spec).map(|p| p.name), Some("needed"));
        assert_eq!(layer_for_param(spec, "field").map(|p| p.name), Some("needed"));
        assert_eq!(layer_for_param(spec, "layer_field").map(|p| p.name), Some("layer"), "its own prefix still wins");
        assert_eq!(output_layer(spec).map(|p| p.name), Some("needed"));
        // A required raster names the output, over an optional layer before it.
        let raster = rustgis_engine::analysis::tool("formTest:raster").unwrap();
        assert_eq!(output_layer(raster).map(|p| p.name), Some("dem"));
        // A standalone table opened with it goes into the required input, whose fields its
        // field parameters take.
        let table = app.session.project.add_table(rustgis_engine::data::Dataset::new(
            "Addresses",
            rustgis_engine::data::GeometryType::None,
            vec![],
        ));
        app.run("ui.gp.open", json!({"tool": "formTest:optional", "table": table})).unwrap();
        assert_eq!((filled(&app, "needed").as_deref(), app.gp.tables.get("needed")), (Some("Addresses"), Some(&table)));
        assert_eq!(filled(&app, "layer"), None);

        app.run("ui.gp.open", json!({"tool": "a5Grid"})).unwrap();
        assert_eq!(filled(&app, "input").as_deref(), Some("Cities"));
    }

    /// A slot poisoned by a panicking writer that filled it anyway is still read, or the pane
    /// waiting on it would wait forever.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_poisoned_slot_is_still_taken() {
        let slot: crate::Slot<u32> = crate::Slot::default();
        let writer = slot.clone();
        let _ = std::thread::spawn(move || {
            let mut held = writer.lock().unwrap();
            *held = Some(7);
            panic!("the writer fails after filling the slot");
        })
        .join();
        assert!(slot.is_poisoned());
        assert_eq!(take(&slot), Some(7));
        assert_eq!(take(&slot), None, "taken once");
    }

    /// Service Area opens with the active points as its facilities. Transit Access, whose optional
    /// destinations change what it counts, opens without them.
    #[test]
    fn service_area_keeps_its_facilities_filled_in() {
        let mut app = RustGisApp::with_sample();
        app.session.active_layer = app.session.map().layer_by_name("Cities").map(|l| l.id);
        let cities = "Cities".to_string();
        let mut form = GpForm::default();
        form.open(Some("serviceArea"), &app.session);
        assert_eq!(form.values.get("facilities"), Some(&cities));
        form.open(Some("transitAccess"), &app.session);
        assert_eq!((form.values.get("origins"), form.values.get("destinations")), (Some(&cities), None));
    }

    #[test]
    fn transit_picker_captures_the_target_and_filter_together() {
        let mut app = RustGisApp::with_sample();
        for (param, ext) in [("streets", "pbf"), ("timetable", "zip"), ("workplaces", "csv"), ("crosswalk", "csv")] {
            app.services.open_options = Some(Box::new(move |ui| assert_eq!(ui.pending_tool_file, Some(("transitAccess", param)))));
            app.services.open_async = Some(Box::new(move |purpose| assert_eq!(purpose, format!("{}{ext}", crate::TOOL_FILE_PURPOSE))));
            super::browse_file(&mut app, "transitAccess", param, "File");
        }
    }

    /// A process plugin's folder and Save As parameters open their pickers; a `save` default
    /// only names the picker's file, and a cancelled picker changes nothing (#3382).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_plugin_tool_picks_a_folder_and_a_file_to_write() {
        use egui_kittest::kittest::Queryable;
        // The plugin is loaded for the whole process: in its own, so that a test counting the
        // tools doesn't see it come in between reads.
        if crate::isolate_account_test("panes::tests::a_plugin_tool_picks_a_folder_and_a_file_to_write") {
            return;
        }
        use rustgis_engine::plugins;
        let dir = tempfile::tempdir().unwrap();
        let mut m: Value = serde_json::from_str(&plugins::testing::process_manifest("pick-paths", &["files"], &["prog".into()])).unwrap();
        m["tools"] = json!([{"id": "c", "name": "Convert", "params": [
            {"name": "models", "label": "Models", "kind": "folder"},
            {"name": "out", "label": "Out", "kind": "file", "mode": "save", "extensions": ["gpkg"], "default": "result.gpkg"},
        ]}]);
        std::fs::write(dir.path().join("plugin.json"), m.to_string()).unwrap();
        plugins::load(plugins::Package::from_dir(dir.path()).unwrap(), "test").unwrap();
        let mut app = RustGisApp::with_sample();
        app.run("ui.gp.open", json!({"tool": "plugin:pick-paths/c"})).unwrap();
        assert_eq!(app.gp.values.get("out"), None, "a save default is not a value");
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(420.0, 800.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let t = Tokens::get(ui.ctx());
                geoprocessing(app, ui, &t);
            },
            app,
        );
        h.run_steps(3);
        // Cancelled, then answered.
        h.get_by_label("Save As").click();
        h.run_steps(3);
        assert_eq!(h.state().gp.values.get("out"), None);
        for (button, name, path) in [("Browse", "models", "/models"), ("Save As", "out", "/out.gpkg")] {
            crate::dialogs::PICKED.with(|p| *p.borrow_mut() = Some(path.to_string()));
            h.get_by_label(button).click();
            h.run_steps(3);
            assert_eq!(h.state().gp.values.get(name).map(String::as_str), Some(path));
        }
        plugins::unload("pick-paths");
    }

    /// A folder can't come back as a layer. Only XYZ tiles have the single-archive alternative (#6347).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_form_refuses_a_geolibre_output_folder_before_starting_a_job() {
        use rustgis_engine::cmd::gp;
        // The tool list is global. Give this process its own manifests, without installing a runner.
        if crate::isolate_account_test("panes::tests::the_form_refuses_a_geolibre_output_folder_before_starting_a_job") {
            return;
        }
        let mut app = RustGisApp::with_sample();
        if gp::geolibre_status()["supported"] == false {
            return; // The UI crate can also be built without GeoLibre.
        }
        let tools = json!([
            {"id": "raster_to_tiles", "params": [{"name": "output_dir", "io_role": "output", "required": true}]},
            {"id": "lidar_tile", "params": [{"name": "output_directory", "io_role": "output", "required": false}]}
        ]);
        gp::external_load_manifests(&tools.to_string()).unwrap();
        let ctx = egui::Context::default();
        #[cfg(target_os = "linux")]
        crate::i18n::pseudo::set(true);
        for (tool, flag, tiles) in [("raster_to_tiles", "output_dir", true), ("lidar_tile", "output_directory", false)] {
            let spec = rustgis_engine::analysis::tool(&format!("geolibre:{tool}")).unwrap();
            launch_tool_form(&mut app, spec, &ctx);
            assert!(app.gp.tool_run.is_none() && app.gp.web_run.is_none(), "{tool} started a job");
            let (ok, lines) = app.gp.last.take().unwrap();
            assert!(!ok);
            assert_eq!(lines[0], tl!("RustGIS can't keep output folders."));
            assert_eq!(lines.len(), if tiles { 3 } else { 2 });
            if tiles {
                assert!(lines[1].contains(tl_raw!("Raster to PMTiles")), "{lines:?}");
            }
            let hint = lines.last().unwrap();
            assert!(hint.contains(&format!("geolibre {tool}")) && hint.contains(&format!("--{flag}")), "{lines:?}");
        }
    }

    /// Run starts a built-in tool on a thread of its own: the pane shows it running, with Cancel,
    /// and its result lands as gp.run's would, with its layer and history.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_geoprocessing_pane_runs_a_tool_in_the_background() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        let _ = app.run("ui.gp.open", json!({"tool": "buffer"}));
        app.gp.values.insert("input", "Cities".into());
        app.gp.values.insert("distance", "50".into());
        app.ws.recording = Some(Vec::new());
        let layers = app.session.map().layers.len();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(420.0, 1000.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                poll_tool_run(app, ui.ctx());
                geoprocessing(app, ui, &Tokens::light());
            },
            app,
        );
        h.run();
        h.get_by_label("Run").click();
        h.step();
        assert!(h.state().gp.tool_run.is_some(), "it runs in the background");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while h.state().gp.tool_run.is_some() {
            assert!(std::time::Instant::now() < end, "the run never landed");
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: legacy polling for the background tool
            h.step();
        }
        let app = h.state();
        assert_eq!(app.gp.last.as_ref().map(|l| l.0), Some(true), "{:?}", app.gp.last);
        assert_eq!(app.session.map().layers.len(), layers + 1);
        assert_eq!(app.session.project.gp_history.last().map(|r| (r.ok, r.tool.as_str())), Some((true, "Buffer")));
        // Recorded once, as its run.
        let steps = app.ws.recording.as_deref().unwrap_or_default();
        assert_eq!(steps.iter().map(|s| s.command.as_str()).collect::<Vec<_>>(), ["gp.run"]);
        assert_eq!((&steps[0].params["tool"], &steps[0].params["params"]["input"]), (&json!("buffer"), &json!("Cities")));
    }

    /// A tool's coded failure says its cause in plain words in the Failed box, the whole message
    /// under Technical details; an uncoded failure is shown as it is.
    #[test]
    fn a_coded_tool_failure_says_its_cause_without_the_code() {
        use egui_kittest::kittest::Queryable;
        let coded = "[error.memory-budget-exceeded] Trace Network: too many points. Select fewer points";
        for (message, shown, details) in [
            (coded, "Trace Network: too many points. Select fewer points", true),
            ("Buffer: no layer named Rivers", "Buffer: no layer named Rivers", false),
        ] {
            let mut app = RustGisApp::with_sample();
            let _ = app.run("ui.gp.open", json!({"tool": "buffer"}));
            app.gp.last = Some((false, vec![message.to_string()]));
            let mut fonts = false;
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(420.0, 1000.0)).build_ui_state(
                move |ui, app: &mut RustGisApp| {
                    if !fonts {
                        crate::theme::install_fonts(ui.ctx(), &[], None);
                        fonts = true;
                        return;
                    }
                    geoprocessing(app, ui, &Tokens::light());
                },
                app,
            );
            h.run();
            assert!(h.query_by_label(shown).is_some(), "{message}");
            assert!(h.query_by_label_contains("[error.").is_none(), "{message}");
            assert_eq!(h.query_by_label("Technical details").is_some(), details, "{message}");
        }
    }

    /// A layer row's tip says a coded read error by its cause, and an uncoded one as it is.
    #[test]
    fn a_layer_tip_says_a_coded_read_error_by_its_cause() {
        assert_eq!(tip_cause("[error.file-not-found] /data/dem.tif: i/o: No such file"), "Couldn't find dem.tif.");
        let denied = rustgis_engine::data::DataError::from(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Permission denied (os error 13)",
        ))
        .with_context("/data/dem.tif");
        assert_eq!(tip_cause(&denied), "The system refused access to dem.tif.");
        let ambiguous = "[error.file-not-found] /tmp/i: i/o: terrain.tif: i/o: No such file";
        let meaning = rustgis_engine::data::error::ErrorCode::FileNotFound.spec().meaning;
        assert_eq!(tip_cause(ambiguous), format!("/tmp/i: i/o: terrain.tif: {meaning}"));
        assert_eq!(tip_cause("GeoTIFF: format error"), "GeoTIFF: format error");
    }

    /// A background tool that fails once another tool's form is open is said once: `gp.finish`
    /// says it as it lands, with its code, so the pane adds no second notice of the same failure.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_tool_failing_under_another_form_is_said_once() {
        let mut app = RustGisApp::with_sample();
        let _ = app.run("ui.gp.open", json!({"tool": "buffer"}));
        let ctx = egui::Context::default();
        start_tool_run(&mut app, "buffer", &json!({"input": "Cities", "distance": "abc"}), &ctx);
        assert!(app.gp.tool_run.is_some(), "{:?}", app.gp.last);
        let _ = app.run("ui.gp.open", json!({"tool": "clip"}));
        let mark = app.session.notice_mark();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while app.gp.tool_run.is_some() {
            assert!(std::time::Instant::now() < end, "the run never landed");
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: the background tool lands
            poll_tool_run(&mut app, &ctx);
        }
        let errors: Vec<_> = app.session.notices_since(mark).iter().filter(|n| n.error).map(|n| n.text.clone()).collect();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].starts_with("[error.invalid-parameter] "), "{errors:?}");
        assert!(app.gp.last.is_none(), "not under the other tool's form");
    }

    /// A tool started before Record Task leaves no step in the recording it lands in. One started
    /// in it does, and Stop Recording waits for it (#5806).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_background_tool_goes_only_to_the_recording_it_was_started_in() {
        let mut app = RustGisApp::with_sample();
        let ctx = egui::Context::default();
        let land = |app: &mut RustGisApp| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while app.gp.tool_run.is_some() {
                assert!(std::time::Instant::now() < end, "the run never landed");
                std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: the background tool lands
                poll_tool_run(app, &ctx);
            }
            assert!(!matches!(app.gp.last, Some((false, _))), "{:?}", app.gp.last);
        };
        let buffer = |distance: u32| json!({"input": "Cities", "distance": distance});
        start_tool_run(&mut app, "buffer", &buffer(10), &ctx);
        app.run("ui.taskRecord", json!({})).unwrap();
        land(&mut app);
        assert!(app.ws.recording.as_ref().unwrap().is_empty(), "it was started before");

        start_tool_run(&mut app, "buffer", &buffer(20), &ctx);
        let waits = app.run("ui.taskRecord", json!({"name": "Early"})).unwrap_err();
        assert!(waits.starts_with("Buffer is still running"), "{waits}");
        land(&mut app);
        let steps = app.ws.recording.as_ref().unwrap();
        assert_eq!(steps.iter().map(|s| s.params["params"]["distance"].as_u64()).collect::<Vec<_>>(), [Some(20)]);
        // A cancelled one is not waited for.
        start_tool_run(&mut app, "buffer", &buffer(30), &ctx);
        app.gp.tool_run.as_ref().unwrap().control.cancel();
        assert_eq!(app.run("ui.taskRecord", json!({"name": "Buffers"})).unwrap()["recording"], false);
    }

    /// A plugin's tool likewise.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_plugin_tool_goes_only_to_the_recording_it_was_started_in() {
        use rustgis_engine::plugins;
        let _turn = crate::fetching::turn();
        struct Unload(&'static str);
        impl Drop for Unload {
            fn drop(&mut self) {
                plugins::unload(self.0);
            }
        }
        let id = "ui-recorded-tool";
        plugins::load(plugins::Package::from_zip(&plugins::testing::package(id, &[])).unwrap(), "test").unwrap();
        let _unload = Unload(id);
        let mut app = RustGisApp::with_sample();
        let ctx = egui::Context::default();
        let start = |app: &mut RustGisApp| {
            start_plugin_run(app, "plugin:ui-recorded-tool/m", &json!({"input": "Cities"}), &ctx);
            assert!(app.gp.plugin_run.is_some(), "{:?}", app.gp.last);
        };
        let ended = |app: &mut RustGisApp| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while app.gp.plugin_run.is_some() {
                assert!(std::time::Instant::now() < end, "the run never landed");
                std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: the plugin's tool lands
                poll_plugin_run(app, &ctx);
            }
        };
        let land = |app: &mut RustGisApp| {
            ended(app);
            assert!(!matches!(app.gp.last, Some((false, _))), "{:?}", app.gp.last);
        };
        start(&mut app);
        app.run("ui.taskRecord", json!({})).unwrap();
        land(&mut app);
        assert!(app.ws.recording.as_ref().unwrap().is_empty(), "it was started before");

        start(&mut app);
        let waits = app.run("ui.taskRecord", json!({"name": "Early"})).unwrap_err();
        assert!(waits.starts_with("Make Points is still running"), "{waits}");
        land(&mut app);
        assert_eq!(app.ws.recording.as_ref().unwrap().len(), 1);
        // A cancelled one is not waited for.
        start(&mut app);
        app.gp.plugin_run.as_ref().unwrap().control.cancel();
        assert_eq!(app.run("ui.taskRecord", json!({"name": "Points"})).unwrap()["recording"], false);
        // It ends before the plugin is unloaded.
        ended(&mut app);
    }

    /// A GeoLibre run in the browser has no Cancel: Stop Recording doesn't wait for one started in
    /// the recording, and says that its step is left out. One started before has no step to lose.
    #[test]
    fn stop_recording_says_the_browser_run_it_leaves_out() {
        use rustgis_engine::data::loss::LossCode;
        for started_before in [true, false] {
            let mut app = RustGisApp::with_sample();
            app.run("ui.taskRecord", json!({})).unwrap();
            let current = app.current_recording_gen();
            assert!(current.is_some());
            app.gp.web_run = Some((1, "buffer", crate::Slot::default(), current.filter(|_| !started_before)));
            let left_out = |app: &RustGisApp, mark| {
                let notices = app.session.notices_since(mark);
                let mut losses = notices.iter().filter(|n| n.loss() == Some(LossCode::DroppedRecordedStep));
                losses.next().map(|n| n.text.clone())
            };
            // A name the task can't have: the recording goes on, so nothing is left out yet.
            app.ws.recording = Some(vec![serde_json::from_value(json!({"title": "Undo", "command": "edit.undo"})).unwrap()]);
            let mark = app.session.notice_mark();
            app.run("ui.taskRecord", json!({"name": "n".repeat(201)})).unwrap_err();
            assert!(app.ws.recording.is_some());
            assert_eq!(left_out(&app, mark), None);
            let mark = app.session.notice_mark();
            assert_eq!(app.run("ui.taskRecord", json!({"name": "Buffers"})).unwrap()["recording"], false);
            let text = "Buffer is still running, so the recording stopped without its step.";
            assert_eq!(left_out(&app, mark), (!started_before).then(|| text.to_string()));
        }
    }

    /// The tool running stays in view, with its Cancel button, when the pane goes back to the
    /// list of tools.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_tool_running_in_the_background_can_be_cancelled_from_the_tool_list() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        let run = rustgis_engine::cmd::gp::tool_start(&mut app.session, "buffer", &json!({"input": "Cities", "distance": 50})).unwrap();
        let control = rustgis_engine::analysis::control::Control::new();
        app.gp.tool_run =
            Some(ToolJob { id: run.id, tool: run.tool, slot: crate::Slot::default(), control: control.clone(), recording: None });
        app.gp.tool = None;
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(420.0, 1000.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                geoprocessing(app, ui, &Tokens::light());
            },
            app,
        );
        // Its spinner keeps repainting: steps, not run.
        h.run_steps(3);
        h.get_by_label("Cancel").click();
        h.run_steps(2);
        assert!(control.is_cancelled());
    }

    /// A shell without the Tools pane (the phone) shows a running tool's name, progress and
    /// Cancel in its busy strip.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_tool_run_shows_in_the_shell_busy_strip_and_cancels() {
        use egui_kittest::kittest::Queryable;
        fn noop(_: &mut RustGisApp, _: &mut egui::Ui) {}
        let mut app = RustGisApp::with_sample();
        app.chrome = Some(noop);
        let run = rustgis_engine::cmd::gp::tool_start(&mut app.session, "checkGeometry", &json!({"input": "Cities"})).unwrap();
        let control = rustgis_engine::analysis::control::Control::stoppable();
        app.gp.tool_run =
            Some(ToolJob { id: run.id, tool: run.tool, slot: crate::Slot::default(), control: control.clone(), recording: None });
        assert!(app.background_busy());
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(420.0, 120.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                ui.horizontal_centered(|ui| app.background_status(ui));
            },
            app,
        );
        // Its spinner keeps repainting: steps, not run.
        h.run_steps(3);
        assert!(h.query_by_label("Check Geometry").is_some());
        h.get_by_label("Cancel").click();
        h.run_steps(2);
        assert!(control.is_cancelled());
    }

    /// Starting a tool from Needs attention while a plugin tool runs refuses the second run and
    /// notifies in a shell interface.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn check_again_in_a_shell_warns_while_a_plugin_tool_runs() {
        fn noop(_: &mut RustGisApp, _: &mut egui::Ui) {}
        let mut app = RustGisApp::with_sample();
        app.chrome = Some(noop);
        app.gp.plugin_run = Some(PluginJob {
            id: 1,
            tool: "plugin.demo",
            slot: crate::Slot::default(),
            control: std::sync::Arc::new(rustgis_engine::plugins::tools::Control::default()),
            recording: None,
        });
        let mark = app.session.notice_mark();
        let ctx = egui::Context::default();
        run_tool_now(&mut app, "checkGeometry", json!({"input": "Cities"}), &ctx);
        assert!(app.gp.tool_run.is_none());
        let errors: Vec<&str> = app.session.notices_since(mark).iter().filter(|n| n.error).map(|n| n.text.as_str()).collect();
        assert_eq!(errors, ["Another tool is running. Try again when it has finished."]);
    }

    /// A tool finishing while a shell interface hides the desktop Tools pane notifies instead of
    /// writing into a hidden form's result slot.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_tool_finishing_under_a_shell_notifies_even_with_its_desktop_form_open() {
        fn noop(_: &mut RustGisApp, _: &mut egui::Ui) {}
        let mut app = RustGisApp::with_sample();
        app.chrome = Some(noop);
        app.gp.tool = Some("checkGeometry");
        let mark = app.session.notice_mark();
        finished(&mut app, "checkGeometry", Err("layer missing".into()), mark);
        assert!(app.gp.last.is_none());
        let errors: Vec<&str> = app.session.notices_since(mark).iter().filter(|n| n.error).map(|n| n.text.as_str()).collect();
        assert_eq!(errors, ["layer missing"]);
    }

    #[test]
    fn field_source_uses_the_longest_input_prefix() {
        use rustgis_engine::analysis::{ParamSpec, ToolSpec};
        const fn layer(name: &'static str) -> ParamSpec {
            ParamSpec { name, label: name, kind: ParamKind::VectorLayer, required: true, default: "", help: "" }
        }
        const PARAMS: &[ParamSpec] = &[layer("input"), layer("input_points"), layer("denominator")];
        let spec = ToolSpec {
            id: "field_sources",
            name: "",
            toolbox: "",
            summary: "",
            params: PARAMS,
            run: rustgis_engine::analysis::external_placeholder,
        };
        assert_eq!(layer_for_param(&spec, "input_points_weight_field").map(|p| p.name), Some("input_points"));
        assert_eq!(layer_for_param(&spec, "denominator_weight_field").map(|p| p.name), Some("denominator"));
        assert_eq!(layer_for_param(&spec, "denominators_field").map(|p| p.name), Some("input"), "prefix needs an underscore boundary");
        assert_eq!(layer_for_param(&spec, "weight_field").map(|p| p.name), Some("input"));
    }

    /// A `FieldNames` list is split at `,` (and by some runners at `;`), so a name holding either
    /// isn't offered for it; a single field takes any name.
    #[test]
    fn field_name_lists_leave_out_names_holding_a_separator() {
        let opts = rustgis_engine::data::io::CsvOptions { delimiter: Some(b'\t'), ..Default::default() };
        let (d, _) = rustgis_engine::data::io::read_csv_with("last,first\ta;b\tname\nx\ty\tz\n", "t", &opts).unwrap();
        let names = |kind| (0..d.fields.len()).filter(|&i| takes_field(kind, &d, i)).map(|i| d.fields[i].name.as_str()).collect::<Vec<_>>();
        assert_eq!(names(ParamKind::FieldNames), ["name"]);
        assert_eq!(names(ParamKind::Field), ["last,first", "a;b", "name"]);
    }

    #[test]
    fn field_suggestions_append_without_erasing_typed_names() {
        use egui_kittest::kittest::Queryable;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(400.0, 150.0)).build_ui_state(
            |ui, value: &mut String| {
                field_suggestions(ui, egui::Id::unique("fields"), value, "Fields", "", ["name", "population"].into_iter(), true);
            },
            String::from("new_column"),
        );
        h.run_steps(3);
        assert_eq!(h.state(), "new_column", "a name absent from the input is not cleared");
        h.get_by_role(egui::accesskit::Role::ComboBox).click();
        h.run_steps(3);
        h.get_by_label("population").click();
        h.run_steps(3);
        assert_eq!(h.state(), "new_column,population", "append without replacing earlier names");
        h.get_by_role(egui::accesskit::Role::TextInput).focus();
        h.run_steps(2);
        h.key_press(egui::Key::End);
        h.event(egui::Event::Text(",typed_column".into()));
        h.run_steps(3);
        assert_eq!(h.state(), "new_column,population,typed_column");
    }

    /// The Flat-area hovers say "flatter than 4°" and "from 1 to 32" in words, as `tl!` looks
    /// the text up by them: a change to `Flats::SLOPE` or `Flats::MAX_SIZE` changes those two
    /// hover texts and `docs/user-guide/data.md` with it.
    #[test]
    fn the_flat_area_hovers_name_the_flats_constants() {
        assert_eq!(Flats::SLOPE, 4.0);
        assert_eq!(Flats::MAX_SIZE, 32);
    }

    #[test]
    fn a_linked_note_with_no_other_detail_has_no_trailing_line() {
        assert_eq!(join_lines("Linked", ""), "Linked");
        assert_eq!(join_lines("Linked", "Read only"), "Linked\nRead only");
    }

    #[test]
    fn field_suggestions_skip_a_name_already_typed_in_another_case() {
        use egui_kittest::kittest::Queryable;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(400.0, 150.0)).build_ui_state(
            |ui, value: &mut String| {
                field_suggestions(ui, egui::Id::unique("fields"), value, "Fields", "", ["name", "population"].into_iter(), true);
            },
            String::from("Population"),
        );
        h.run_steps(3);
        h.get_by_role(egui::accesskit::Role::ComboBox).click();
        h.run_steps(3);
        h.get_by_label("population").click();
        h.run_steps(3);
        assert_eq!(h.state(), "Population");
    }

    /// A run opened again from the History pane (#539) fills its tool's form as the form would
    /// have it: a standalone table, given by its id, by its name and picked by its id; numbers
    /// and choices as text; what wasn't given left alone.
    #[test]
    fn a_run_fills_its_tool_s_form_as_the_form_takes_it() {
        let mut f = GpForm { tool: Some("buffer"), ..GpForm::default() };
        f.values.insert("output", "kept".into());
        let given = json!({"input": 3, "input_name": "Trips", "distance": 100, "dissolve": "All", "output": null});
        f.fill(given.as_object().unwrap());
        assert_eq!(f.values.get("input").map(String::as_str), Some("Trips"));
        assert_eq!(f.tables.get("input"), Some(&3));
        assert_eq!(
            (f.values.get("distance").map(String::as_str), f.values.get("dissolve").map(String::as_str)),
            (Some("100"), Some("All"))
        );
        assert_eq!(f.values.get("output").map(String::as_str), Some("kept"), "not given");
    }

    /// A dash being typed shows only on the stroke of the layer and class it was typed for.
    #[test]
    fn a_dash_draft_stays_with_its_layer_and_class() {
        let draft = || Some((3, Some(ClassRef::Index(1)), "4 2".to_string()));
        assert_eq!(draft_for(draft(), &(3, Some(ClassRef::Index(1)))).as_deref(), Some("4 2"));
        // Another layer, another class, or the layer's own strokes show their own pattern.
        assert_eq!(draft_for(draft(), &(4, Some(ClassRef::Index(1)))), None);
        assert_eq!(draft_for(draft(), &(3, Some(ClassRef::Index(2)))), None);
        assert_eq!(draft_for(draft(), &(3, None)), None);
        assert_eq!(draft_for(None, &(3, None)), None);
    }

    /// The dash box shows a pattern as kept, and sets one only when it was typed and not escaped:
    /// focusing and leaving it never rounds the stroke's pattern.
    #[test]
    fn the_dash_box_sets_only_a_typed_pattern() {
        let kept = Dash::new(&[5.332, 2.666]);
        let text = dash_text(&kept.unwrap());
        assert_eq!(text, "5.332 2.666");
        assert_eq!(parse_dash(&text), Some(kept), "the shown text reads back as the same pattern");
        assert_eq!(dash_commit(false, false, &text, kept), None, "focused and left");
        assert_eq!(dash_commit(false, false, "4 2", kept), None, "not typed");
        assert_eq!(dash_commit(true, true, "4 2", kept), None, "Escape drops it");
        assert_eq!(dash_commit(true, false, "4 2", kept), Some(Dash::new(&[4.0, 2.0])));
        assert_eq!(dash_commit(true, false, "", kept), Some(None), "emptied: solid");
        assert_eq!(dash_commit(true, false, "4 x", kept), None, "not a pattern");
        assert_eq!(dash_commit(true, false, "5.332 2.666", kept), None, "typed back as it was");
    }

    /// The Strokes for picker lists a value listed twice once, for its first class (the one its
    /// features draw with), then `<all other values>`.
    #[test]
    fn stroke_classes_list_a_repeated_value_once() {
        let (a, b) = (
            Symbol { stroke_width: 1.0, ..Symbol::default_for(GeometryType::Polyline, 0) },
            Symbol { stroke_width: 2.0, ..Symbol::default_for(GeometryType::Polyline, 0) },
        );
        let r = Renderer::Unique {
            field: "kind".into(),
            classes: vec![("road".into(), a), ("rail".into(), b), ("road".into(), b)],
            other: b,
            ramp: Ramp::default(),
            class_labels: Default::default(),
            other_label: None,
            class_strokes: Default::default(),
            other_strokes: Vec::new(),
            class_fills: Default::default(),
            other_fills: Vec::new(),
            expression: None,
            keep_order: false,
            off: Default::default(),
            other_off: false,
            heading: None,
        };
        let listed = stroke_classes(&r);
        let refs: Vec<&ClassRef> = listed.iter().map(|(c, ..)| c).collect();
        assert_eq!(refs, [&ClassRef::Value("road".into()), &ClassRef::Value("rail".into()), &ClassRef::Other]);
        assert_eq!(listed.first().map(|(.., s)| s.stroke_width), Some(1.0));
    }

    /// A heading set by hand (#2549) stands over the classes in the Layers pane, in place of the
    /// expression, cut short, or of the field's name; null brings them back. A long one is cut at the
    /// pane's edge.
    #[test]
    fn the_layers_pane_shows_the_heading_over_the_classes() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        let by = "CASE WHEN pop_max >= 10000000 THEN 'mega' WHEN pop_max >= 5000000 THEN 'large' ELSE 'city' END";
        app.run("layer.symbology", json!({"layer": "Cities", "type": "unique", "expression": by})).unwrap();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(300.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                contents(app, ui, &Tokens::light());
            },
            app,
        );
        let set = |h: &mut egui_kittest::Harness<'static, RustGisApp>, params: Value| {
            let mut p = json!({"layer": "Cities", "type": "unique"});
            p.as_object_mut().unwrap().extend(params.as_object().unwrap().clone());
            h.state_mut().run("layer.symbology", p).unwrap();
            h.run_steps(3);
        };
        h.run_steps(3);
        let cut = format!("{}…", by.chars().take(60).collect::<String>());
        assert!(h.query_by_label(&cut).is_some());
        set(&mut h, json!({"heading": "Cities by size"}));
        assert!(h.query_by_label("Cities by size").is_some() && h.query_by_label(&cut).is_none());
        assert!(h.query_by_label("mega").is_some(), "over the same classes");
        set(&mut h, json!({"heading": null}));
        assert!(h.query_by_label("Cities by size").is_none() && h.query_by_label(&cut).is_some());
        set(&mut h, json!({"field": "name", "heading": "Places"}));
        assert!(h.query_by_label("Places").is_some() && h.query_by_label("name").is_none());
        set(&mut h, json!({"heading": ""}));
        assert!(h.query_by_label("Places").is_none() && h.query_by_label("name").is_some());
        let long = "wide ".repeat(40);
        set(&mut h, json!({"heading": long}));
        let shown = h.get_by_label(long.trim()).rect();
        assert!(shown.max.x <= 300.0 && shown.height() < 20.0, "{shown:?}");
    }

    /// A heat-mapped layer's row lists its ramp's colour bar, not its symbol (#5082): High and Low,
    /// or the fixed maximum and 0.
    #[test]
    fn a_heat_mapped_layers_row_shows_its_colour_bar() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("layer.aggregation", json!({"layer": "Cities", "shape": "heatmap"})).unwrap();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(300.0, 700.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                contents(app, ui, &Tokens::light());
            },
            app,
        );
        h.run_steps(3);
        assert!(h.query_by_label("High").is_some() && h.query_by_label("Low").is_some(), "the bar's ends");
        let high = h.get_by_label("High").rect().center().y;
        assert!(high < h.get_by_label("Low").rect().center().y, "high at the top");
        h.state_mut().run("layer.aggregation", json!({"layer": "Cities", "shape": "heatmap", "max": 10})).unwrap();
        h.run_steps(3);
        assert!(h.query_by_label("10").is_some() && h.query_by_label("0").is_some(), "the maximum and 0");
        assert!(h.query_by_label("High").is_none() && h.query_by_label("Low").is_none());
        h.state_mut().run("layer.aggregation", json!({"layer": "Cities", "shape": "none"})).unwrap();
        h.run_steps(3);
        assert!(h.query_by_label("10").is_none(), "the symbol again");
    }

    fn aggregation_bins_show_colour_bar(shape: &str, hexagons: bool) {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("layer.aggregation", json!({"layer": "Cities", "shape": shape})).unwrap();
        let aggregation = app.session.map().layer_by_name("Cities").and_then(|l| l.aggregation.as_ref()).unwrap();
        assert_eq!(aggregation.hexagons, hexagons, "the requested bin shape");
        assert!(aggregation.heat.is_none() && aggregation.cluster.is_none() && aggregation.displacement.is_none());

        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(300.0, 700.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                contents(app, ui, &Tokens::light());
            },
            app,
        );
        h.run_steps(3);
        let high = h.get_by_label("High").rect().center().y;
        let low = h.get_by_label("Low").rect().center().y;
        assert!(high < low, "the bins' colour bar runs from high at the top to low at the bottom");
        assert!(h.query_by_label("pop_max").is_none(), "the proportional point-symbol legend is replaced");
    }

    /// Hexagon aggregation replaces the point symbols in the Layers pane with the bins' colour
    /// bar.
    #[test]
    fn hexagon_bins_show_their_colour_bar_in_the_layers_pane() {
        aggregation_bins_show_colour_bar("hexagon", true);
    }

    /// Square aggregation uses the same counted-bin colour bar in the Layers pane.
    #[test]
    fn square_bins_show_their_colour_bar_in_the_layers_pane() {
        aggregation_bins_show_colour_bar("square", false);
    }

    /// Proportional Symbols' rows in the Layers pane are drawn at one scale, so their circles
    /// compare as the map's do (#5381), not each held to 14 points.
    #[test]
    fn proportional_symbols_rows_compare_in_the_layers_pane() {
        use egui_kittest::kittest::Queryable;
        let app = RustGisApp::with_sample();
        let l = app.session.map().layer_by_name("Cities").unwrap();
        assert!(matches!(l.renderer, Renderer::Proportional { .. }));
        let rows: Vec<(String, f32)> = l.renderer.legend().into_iter().map(|e| (e.label, e.symbol.size)).collect();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(300.0, 700.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                contents(app, ui, &Tokens::light());
            },
            app,
        );
        h.run_steps(3);
        let across = |label: &str| {
            let row = h.get_by_label(label).rect();
            let circle = h.output().shapes.iter().find_map(|c| match &c.shape {
                egui::Shape::Circle(dot) if row.contains(dot.center) => Some(2.0 * dot.radius),
                _ => None,
            });
            circle.unwrap_or_else(|| panic!("no circle in the row {label}"))
        };
        let drawn: Vec<f32> = rows.iter().map(|(label, _)| across(label)).collect();
        assert_eq!(drawn.len(), 3, "the smallest, middle and largest value");
        assert!(drawn[2] <= 14.0, "the largest fits its patch: {drawn:?}");
        for ((_, size), across) in rows.iter().zip(&drawn) {
            assert!((across / drawn[2] - size / rows[2].1).abs() < 1e-3, "{drawn:?} for sizes {rows:?}");
        }
    }

    /// The Symbology pane's list draws them at one scale too (#5808), also with stacked marks.
    #[test]
    fn proportional_symbols_rows_compare_in_the_symbology_pane() {
        use rustgis_engine::map::{LineMark, LineMarkers, LineStroke};
        let mark = LineMarkers { mark: LineMark::Marker(Marker::Circle), size: 10.0, ..LineMarkers::default() };
        for marks in [Vec::new(), vec![LineStroke { markers: Some(mark), ..LineStroke::default() }]] {
            let app = RustGisApp::with_sample();
            let mut l = app.session.map().layer_by_name("Cities").unwrap().clone();
            l.line_strokes = marks;
            let sizes: Vec<f32> = l.renderer.legend().iter().map(|e| e.symbol.size).collect();
            assert_eq!(sizes.len(), 3, "the smallest, middle and largest value");
            let mut fonts = false;
            let mut h = egui_kittest::Harness::builder().with_size(vec2(300.0, 200.0)).build_ui_state(
                move |ui, app: &mut RustGisApp| {
                    if !fonts {
                        crate::theme::install_fonts(ui.ctx(), &[], None);
                        fonts = true;
                        return;
                    }
                    legend_list(app, ui, &l, &Tokens::light());
                },
                app,
            );
            h.run_steps(3);
            // The rows are painted, with no widget to ask for: each is known by its height in the
            // list, which a circle's fill and its outline share.
            let mut circles: Vec<(f32, f32)> = (h.output().shapes.iter())
                .filter_map(|c| match &c.shape {
                    egui::Shape::Circle(dot) => Some((dot.center.y, 2.0 * dot.radius)),
                    _ => None,
                })
                .collect();
            circles.sort_by(|a, b| a.0.total_cmp(&b.0));
            circles.dedup_by_key(|c| c.0);
            assert_eq!(circles.len(), 3, "a circle a row: {circles:?}");
            let largest = circles[2].1;
            assert!(largest <= 14.0, "the largest fits its patch: {circles:?}");
            for (size, (_, across)) in sizes.iter().zip(&circles) {
                assert!((across / largest - size / sizes[2]).abs() < 1e-3, "{circles:?} for sizes {sizes:?}");
            }
        }
    }

    /// **Legend values** sets the values a legend of sizes draws (#3388), one undo step; text that
    /// isn't up to six numbers is kept, said and changes nothing, and blank goes back to the three.
    #[test]
    fn legend_values_are_typed_in_the_symbology_pane() {
        use egui::{Key, Modifiers, accesskit::Role};
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("layer.symbology", json!({"layer": "Cities", "type": "proportional", "field": "pop_max"})).unwrap();
        app.run("layer.select", json!({"layer": "Cities"})).unwrap();
        app.run("ui.pane.symbology", json!({})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 2000.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        type Harness = egui_kittest::Harness<'static, RustGisApp>;
        let values = |h: &Harness| h.state().session.map().layer_by_name("Cities").unwrap().legend_values().to_vec();
        let write = |h: &mut Harness, text: &str| {
            h.get_by_role_and_label(Role::TextInput, "Legend values").focus();
            h.run_steps(2);
            h.key_press_modifiers(Modifiers::COMMAND, Key::A);
            h.key_press(Key::Delete);
            h.run_steps(1);
            if !text.is_empty() {
                h.get_by_role_and_label(Role::TextInput, "Legend values").type_text(text);
            }
            h.run_steps(1);
            h.key_press(Key::Enter);
            h.run_steps(3);
        };
        let wrong = "Type up to six numbers, like 1000, 5000, 10000";
        let steps = h.state().session.undo_depth();
        write(&mut h, "5000000; 1000000, 10000000");
        assert_eq!((values(&h), h.state().session.undo_depth()), (vec![1e6, 5e6, 1e7], steps + 1));
        assert!(h.query_by_label(wrong).is_none());
        for bad in ["1, many", "1, 2, 3, 4, 5, 6, 7", "1,000,000", "1,250,500", "1 250 500", "0,5"] {
            write(&mut h, bad);
            assert_eq!((values(&h), h.state().session.undo_depth()), (vec![1e6, 5e6, 1e7], steps + 1), "{bad}");
            h.get_by_label(wrong);
        }
        write(&mut h, "");
        assert_eq!((values(&h), h.state().session.undo_depth()), (Vec::new(), steps + 2));
        assert!(h.query_by_label(wrong).is_none());
        // What was typed for one field isn't shown for another, whose values are blank too.
        write(&mut h, "1, many");
        h.get_by_label(wrong);
        h.state_mut().run("layer.symbology", json!({"layer": "Cities", "type": "proportional", "field": "worldcity"})).unwrap();
        h.run_steps(3);
        assert!(h.query_by_label(wrong).is_none());
        assert_eq!(h.get_by_role_and_label(Role::TextInput, "Legend values").value().as_deref().unwrap_or_default(), "");
    }

    fn layer(app: &RustGisApp, name: &str) -> u32 {
        app.session.map().layer_by_name(name).map(|l| l.id).unwrap_or_default()
    }

    pub(crate) fn drag_layer(h: &mut egui_kittest::Harness<'_, RustGisApp>, from: egui::Pos2, to: egui::Pos2) {
        use egui::{Event, Modifiers, PointerButton};
        let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        h.event(Event::PointerMoved(from));
        h.step();
        h.event(button(from, true));
        h.step();
        h.event(Event::PointerMoved(from + vec2(10.0, 0.0)));
        h.step();
        h.event(Event::PointerMoved(to));
        h.step();
        h.event(button(to, false));
        h.step();
    }

    /// A finger on `from` that moves through `to` in steps, as winit reports a touch (touch event
    /// and pointer events together), `held` frames before it starts moving and let go at the end.
    pub(crate) fn touch_drag(h: &mut egui_kittest::Harness<'_, RustGisApp>, from: egui::Pos2, to: egui::Pos2, held: usize) {
        use egui::{Event, Modifiers, PointerButton, TouchDeviceId, TouchId, TouchPhase};
        let touch = |phase, pos| Event::Touch { device_id: TouchDeviceId(1), id: TouchId(1), phase, pos, force: None };
        let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        h.event(Event::PointerMoved(from));
        h.step();
        // As winit sends a first contact: the touch and its press in one frame.
        h.input_mut().events.extend([touch(TouchPhase::Start, from), button(from, true)]);
        h.step();
        for _ in 0..held {
            h.step();
        }
        for step in 1..=8 {
            let pos = from + (to - from) * (step as f32 / 8.0);
            h.event(touch(TouchPhase::Move, pos));
            h.event(Event::PointerMoved(pos));
            h.step();
        }
        h.event(touch(TouchPhase::End, to));
        h.event(button(to, false));
        h.event(Event::PointerGone);
        h.step();
    }

    /// #2958: a swipe of a finger over the web tile rows scrolls the list; it does not take the row
    /// under the finger to another place, as the mouse does.
    #[test]
    fn a_swipe_over_the_tile_rows_scrolls_and_does_not_reorder_them() {
        use egui_kittest::kittest::Queryable;
        let _turn = crate::fetching::turn();
        let mut app = RustGisApp::with_sample();
        for i in 0..30 {
            app.run("map.addTiles", json!({"url": format!("https://wms.example.org/{i}/{{z}}/{{x}}/{{y}}.png"), "name": format!("Depths {i}"), "overlay": true}))
                .unwrap();
        }
        let original: Vec<_> = app.session.map().layers.iter().map(|l| l.id).collect();
        let tiles: Vec<_> = app.session.map().tiles.iter().map(|t| t.name.clone()).collect();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 700.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        let row = h.get_by_label("Depths 29").rect();
        assert!(row.max.y < 650.0, "the row is on screen: {row:?}");
        let from = row.center();
        touch_drag(&mut h, from, from - vec2(0.0, 3.0 * row.height()), 0);
        h.run_steps(3);
        let state = h.state().session.map();
        assert_eq!(state.layers.iter().map(|l| l.id).collect::<Vec<_>>(), original);
        assert_eq!(state.tiles.iter().map(|t| t.name.clone()).collect::<Vec<_>>(), tiles);
        assert_eq!(h.state().session.undo_depth(), 30);
        assert!(h.get_by_label("Depths 29").rect().center().y < from.y - 1.0, "the swipe did not scroll the list");
    }

    /// #2958: a finger held on a layer row and then moved takes the row to another place, as the
    /// mouse does at once, and the menu the long press opened is gone.
    #[test]
    fn a_long_press_then_a_move_reorders_a_layer() {
        use egui_kittest::kittest::Queryable;
        let app = RustGisApp::with_sample();
        let original: Vec<_> = app.session.map().layers.iter().map(|l| l.id).collect();
        let moved = layer(&app, "Countries");
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        let from = h.get_by_label("Countries").rect().center();
        let first = h.get_by_label("Cities").rect();
        touch_drag(&mut h, from, pos2(first.center().x, first.min.y + first.height() * 0.125), 6);
        h.run_steps(3);
        let order: Vec<_> = h.state().session.map().layers.iter().map(|l| l.id).collect();
        assert_eq!(order.first(), Some(&moved), "{order:?} from {original:?}");
        assert_eq!(h.state().session.undo_depth(), 1);
        assert!(h.query_by_label("Labeling Properties…").is_none(), "the menu of the long press is still open");
    }

    /// #2958: a tap of a finger on a layer row still picks the layer.
    #[test]
    fn a_tap_on_a_layer_still_picks_it() {
        use egui_kittest::kittest::Queryable;
        let app = RustGisApp::with_sample();
        let picked = layer(&app, "Rivers");
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        assert_ne!(h.state().session.active_layer, Some(picked));
        let at = h.get_by_label("Rivers").rect().center();
        // Down and up at once: no long press, whose menu would pick the row itself.
        use egui::{Event, Modifiers, PointerButton, TouchDeviceId, TouchId, TouchPhase};
        let touch = |phase| Event::Touch { device_id: TouchDeviceId(1), id: TouchId(1), phase, pos: at, force: None };
        let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        h.input_mut().events.extend([Event::PointerMoved(at), touch(TouchPhase::Start), button(true)]);
        h.step();
        h.input_mut().events.extend([touch(TouchPhase::End), button(false), Event::PointerGone]);
        h.step();
        h.run_steps(3);
        assert!(h.query_by_label("Labeling Properties…").is_none(), "a tap opened the menu");
        assert_eq!(h.state().session.active_layer, Some(picked));
    }

    /// #2958: a finger held on a row of a long list and then moved drags the row; the list under
    /// it stays where it was.
    #[test]
    fn a_long_press_then_a_move_does_not_scroll_the_list() {
        use egui_kittest::kittest::Queryable;
        let _turn = crate::fetching::turn();
        let mut app = RustGisApp::with_sample();
        for i in 0..30 {
            app.run("map.addTiles", json!({"url": format!("https://wms.example.org/{i}/{{z}}/{{x}}/{{y}}.png"), "name": format!("Depths {i}"), "overlay": true}))
                .unwrap();
        }
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 700.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        let from = h.get_by_label("Depths 25").rect().center();
        // A row the drag does not pass, so only a scroll would move it.
        let still = h.get_by_label("Depths 15").rect().center();
        touch_drag(&mut h, from, from - vec2(0.0, 80.0), 6);
        h.run_steps(10);
        let now = h.get_by_label("Depths 15").rect().center();
        assert!((now.y - still.y).abs() < 0.5, "the list scrolled: {still:?} to {now:?}");
    }

    /// #2958: a swipe over the view tabs scrolls the strip and leaves the maps in their order.
    #[test]
    fn a_swipe_over_the_view_tabs_scrolls_and_does_not_reorder_them() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        for i in 0..20 {
            app.run("map.new", json!({"name": format!("Sheet {i}")})).unwrap();
        }
        app.run("map.activate", json!({"name": "Sheet 0"})).unwrap();
        let names = |app: &RustGisApp| app.session.project.maps.iter().map(|m| m.name.clone()).collect::<Vec<_>>();
        let original = names(&app);
        // The Browser, which lists the maps by the same names, closed.
        app.ui.left = None;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(900.0, 700.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(8);
        let from = h.get_by_label("Sheet 1").rect().center();
        touch_drag(&mut h, from, from - vec2(120.0, 0.0), 0);
        h.run_steps(3);
        assert_eq!(names(h.state()), original);
        assert!(h.get_by_label("Sheet 1").rect().center().x < from.x - 1.0, "the swipe did not scroll the tabs");
    }

    /// #2958: a finger held on a layer row without moving opens the row's menu, as today.
    #[test]
    fn a_long_press_on_a_layer_still_opens_its_menu() {
        use egui_kittest::kittest::Queryable;
        let app = RustGisApp::with_sample();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        let from = h.get_by_label("Countries").rect().center();
        touch_drag(&mut h, from, from, 6);
        h.run_steps(2);
        assert!(h.query_by_label("Labeling Properties…").is_some(), "no menu after the long press");
    }

    /// #1321: double-clicking a layer opens its Symbology pane even at 4 frames a second (CPU
    /// rendering of a large map), where egui's default 0.3 s missed the second click.
    #[test]
    fn double_clicking_a_layer_opens_symbology_at_a_slow_frame_rate() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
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
        h.get_by_label("Rivers").click();
        h.step();
        h.get_by_label("Rivers").click();
        h.run_steps(3);
        assert_eq!(h.state().session.active_layer, h.state().session.map().layer_by_name("Rivers").map(|l| l.id));
        assert_eq!(h.state().ui.right, Some(RightPane::Symbology));
        // The delay follows the frames: the Windows default when they are fast, up to 1.2 s.
        assert_eq!(crate::double_click_delay(1.0 / 60.0), 0.5);
        assert!((crate::double_click_delay(0.33) - 0.96).abs() < 1e-6);
        assert_eq!(crate::double_click_delay(2.0), 1.2);
    }

    /// #1321: the frame that takes the first click can be the first slow one. egui reads the delay
    /// when the next frame begins, so the delay has to follow the frame that just ended: 0.3 s of
    /// work gives at least 0.9 s, where the fast frames before it gave 0.5 s.
    #[test]
    fn a_double_click_counts_across_the_first_slow_frame() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.ui.right_open.clear();
        app.ui.right = None;
        let slow = std::rc::Rc::new(std::cell::Cell::new(false));
        let frame = slow.clone();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                if frame.get() {
                    std::thread::sleep(std::time::Duration::from_millis(300)); // test-wait: simulate a slow frame between double-clicks
                }
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        let at = h.get_by_label("Rivers").rect().center();
        slow.set(true);
        crate::click_in_one_frame(&mut h, at, 1.0 / 60.0);
        slow.set(false);
        crate::click_in_one_frame(&mut h, at, 0.7);
        h.run_steps(3);
        assert_eq!(h.state().ui.right, Some(RightPane::Symbology));
    }

    /// A standalone table's menu opens Export Table on it, which offers the formats that hold a
    /// table without geometry and writes the one picked on the export thread.
    #[test]
    fn a_standalone_tables_menu_exports_it() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::{Dataset, Field, FieldType, GeometryType, Value as Cell};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("totals.csv");
        let mut app = RustGisApp::with_sample();
        let mut ds = Dataset::new("zone_totals", GeometryType::None, vec![Field::new("total", FieldType::Integer)]);
        ds.push(None, vec![Cell::Int(42)]);
        let table = app.session.project.add_table(ds);
        // Added later: the menu's table is the one written, not the last.
        app.session.project.add_table(Dataset::new("other", GeometryType::None, vec![]));
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        h.get_by_label("zone_totals").click_secondary();
        h.run_steps(2);
        h.get_by_label("Export Table…").click();
        h.run_steps(4);
        assert_eq!(h.state().dialogs.open, Some("exportTable"));
        assert_eq!(h.state().dialogs.export_table.map(|(id, _)| id), Some(table));
        h.get_by_label("Format").click();
        h.run_steps(4);
        for (label, offered) in [
            ("GeoJSON", true),
            ("GeoPackage", true),
            ("GeoParquet", true),
            ("Shapefile", false),
            ("FlatGeobuf", false),
            ("KML", false),
            ("KMZ", false),
            ("GPX", false),
        ] {
            assert_eq!(h.query_all_by_label(label).count() > 0, offered, "{label}");
        }
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        crate::dialogs::PICKED.with(|p| *p.borrow_mut() = Some(path.display().to_string()));
        h.get_by_label("Export…").click();
        h.run_steps(2);
        assert_eq!(h.state().dialogs.open, None);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while crate::exportjob::land(h.state_mut()) {
            assert!(std::time::Instant::now() < end, "the export never landed");
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: polls for the export thread's file
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "total\n42\n");
    }

    fn menu_controls_harness(app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(1000.0, 700.0))
            .with_context_setup(|ctx| crate::theme::install_fonts(ctx, &[], None))
            .build_ui_state(|ui, app| contents(app, ui, &Tokens::light()), app);
        h.run_steps(3);
        h
    }

    fn menu_controls_click(h: &mut egui_kittest::Harness<'_, RustGisApp>, at: egui::Pos2) {
        h.event(egui::Event::PointerMoved(at));
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            h.run();
        }
    }

    /// The group menu stays open on the transparency track and number, but a command closes it (#5260).
    #[test]
    fn group_menu_controls_stay_open() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("group.add", json!({"name": "Water", "layers": ["Rivers"]})).unwrap();
        let group = app.session.map().groups.iter().find(|g| g.name == "Water").unwrap().id;
        let mut h = menu_controls_harness(app);
        h.get_by_label("Water").click_secondary();
        h.run_steps(3);
        let track = h.get_by_role(Role::Slider).rect().center();
        menu_controls_click(&mut h, track);
        h.run_steps(2);
        assert!(h.query_by_label("Hide Group").is_some(), "clicking the transparency track keeps the group menu open");
        let transparency = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().group(group).unwrap().transparency;
        let before = transparency(&h);
        assert!(before > 0.0 && before < 100.0, "the track click changes transparency");
        let number = h.get_by_role(Role::SpinButton).rect().center();
        menu_controls_click(&mut h, number);
        h.run_steps(2);
        assert!(h.query_by_label("Hide Group").is_some(), "clicking the transparency number keeps the group menu open");
        h.event(egui::Event::Text("25".into()));
        h.run();
        assert_eq!(transparency(&h), before);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(transparency(&h), 25.0);
        assert!(h.query_by_label("Hide Group").is_some(), "Enter commits without closing the group menu");
        menu_controls_click(&mut h, pos2(20.0, 680.0));
        assert!(h.query_by_role(Role::Slider).is_none(), "clicking outside closes the group menu");
        h.get_by_label("Water").click_secondary();
        h.run_steps(3);
        h.get_by_label("Hide Group").click();
        h.run_steps(2);
        assert!(!h.state().session.map().group(group).unwrap().visible);
        assert!(h.query_by_role(Role::Slider).is_none(), "a group command closes its menu");
    }

    /// A layer's menu has a Transparency slider that, like a group's, keeps the menu open on the track and the number, and one
    /// change is one Undo step (#6097).
    #[test]
    fn layer_menu_transparency_stays_open_and_is_one_undo_step() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let app = RustGisApp::with_sample();
        let layer = app.session.map().layers.iter().find(|l| l.name == "Rivers").unwrap().id;
        let mut h = menu_controls_harness(app);
        h.get_by_label("Rivers").click_secondary();
        h.run_steps(3);
        let transparency = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer(layer).unwrap().transparency;
        assert_eq!(transparency(&h), 0.0);
        let depth = h.state().session.undo_depth();
        let track = h.get_by_role(Role::Slider).rect().center();
        menu_controls_click(&mut h, track);
        h.run_steps(2);
        assert!(h.query_by_label("Zoom To Layer").is_some(), "clicking the transparency track keeps the layer menu open");
        let before = transparency(&h);
        assert!(before > 0.0 && before < 100.0, "the track click changes transparency: {before}");
        assert_eq!(h.state().session.undo_depth(), depth + 1, "one change, one Undo step");
        // Letting go where it already was changes nothing, so it is no Undo step.
        menu_controls_click(&mut h, track);
        h.run_steps(2);
        assert_eq!(transparency(&h), before);
        assert_eq!(h.state().session.undo_depth(), depth + 1, "letting go where it already was adds no Undo step");
        let number = h.get_by_role(Role::SpinButton).rect().center();
        menu_controls_click(&mut h, number);
        h.run_steps(2);
        assert!(h.query_by_label("Zoom To Layer").is_some(), "clicking the transparency number keeps the layer menu open");
        h.event(egui::Event::Text("25".into()));
        h.run();
        assert_eq!(transparency(&h), before, "typing alone changes nothing");
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(transparency(&h), 25.0);
        assert!(h.query_by_label("Zoom To Layer").is_some(), "Enter commits without closing the layer menu");
        assert_eq!(h.state().session.undo_depth(), depth + 2);
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        assert_eq!(transparency(&h), before, "Undo takes the typed value back");
    }

    /// Dragging the Transparency number box in a layer's menu keeps the dragged value on release and commits one Undo step (#6097).
    #[test]
    fn layer_menu_transparency_number_box_drag_commits_once() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let app = RustGisApp::with_sample();
        let layer = app.session.map().layers.iter().find(|l| l.name == "Rivers").unwrap().id;
        let mut h = menu_controls_harness(app);
        h.get_by_label("Rivers").click_secondary();
        h.run_steps(3);
        let transparency = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer(layer).unwrap().transparency;
        let depth = h.state().session.undo_depth();
        let start = h.get_by_role(Role::SpinButton).rect().center();
        let mid = pos2(start.x + 25.0, start.y);
        let end = pos2(start.x + 50.0, start.y);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        h.event(egui::Event::PointerMoved(start));
        h.run();
        h.event(button(start, true));
        h.run();
        h.event(egui::Event::PointerMoved(mid));
        h.run();
        h.event(egui::Event::PointerMoved(end));
        h.run();
        assert_eq!(transparency(&h), 0.0, "nothing commits while dragging the number box");
        h.event(button(end, false));
        h.run_steps(2);
        assert!(h.query_by_label("Zoom To Layer").is_some(), "dragging the number box keeps the layer menu open");
        assert!(transparency(&h) > 0.0, "releasing the number box drag commits the dragged value: {}", transparency(&h));
        assert_eq!(h.state().session.undo_depth(), depth + 1, "one drag, one Undo step");
    }

    /// A fractional stored transparency is preserved when opening the menu and when focusing and leaving the number box untyped (#6097).
    #[test]
    fn layer_menu_transparency_fractional_preserved_on_open_and_untyped_blur() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        let layer = app.session.map().layers.iter().find(|l| l.name == "Rivers").unwrap().id;
        app.run("layer.transparency", json!({"layer": layer, "value": 25.5})).unwrap();
        let mut h = menu_controls_harness(app);
        let transparency = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer(layer).unwrap().transparency;
        let depth = h.state().session.undo_depth();
        h.get_by_label("Rivers").click_secondary();
        h.run_steps(3);
        assert!(h.query_by_label("Zoom To Layer").is_some(), "layer menu is open");
        assert_eq!(transparency(&h), 25.5, "opening the menu preserves fractional transparency");
        assert_eq!(h.state().session.undo_depth(), depth, "opening the menu adds no Undo step");
        // Click into the number box and leave it with Enter without typing anything.
        let number = h.get_by_role(Role::SpinButton).rect().center();
        menu_controls_click(&mut h, number);
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(transparency(&h), 25.5, "leaving the box untyped preserves fractional transparency");
        assert_eq!(h.state().session.undo_depth(), depth, "leaving the box untyped adds no Undo step");
        // Explicitly typing the rounded value does commit it.
        menu_controls_click(&mut h, number);
        h.run_steps(2);
        h.event(egui::Event::Text("26".into()));
        h.run();
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(transparency(&h), 26.0, "explicitly typing commits the value");
        assert_eq!(h.state().session.undo_depth(), depth + 1, "explicit edit adds one Undo step");
    }

    /// Tile opacity and both zoom-range numbers can be edited without dismissing the menu (#5260).
    #[test]
    fn tile_menu_controls_stay_open() {
        let _turn = crate::fetching::turn();
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("map.addTiles", json!({"url": "https://example.org/{z}/{x}/{y}.png", "name": "Depths", "overlay": true})).unwrap();
        let tile = app.session.map().tiles.iter().position(|t| t.name == "Depths").unwrap();
        let mut h = menu_controls_harness(app);
        h.get_by_label("Depths").click_secondary();
        h.run_steps(3);
        let track = h.get_by_role(Role::Slider).rect().center();
        menu_controls_click(&mut h, track);
        h.run_steps(2);
        assert!(h.query_by_role(Role::Slider).is_some(), "clicking the opacity track keeps the tile menu open");
        let before = h.state().session.map().tiles[tile].opacity;
        assert!(before > 0.0 && before < 1.0, "the track click changes opacity");
        for (number, text) in [(0, "65"), (1, "3"), (2, "12")] {
            let at = h.query_all_by_role(Role::SpinButton).nth(number).unwrap().rect().center();
            menu_controls_click(&mut h, at);
            h.run_steps(2);
            assert!(h.query_by_role(Role::Slider).is_some(), "clicking a tile number keeps the menu open");
            h.event(egui::Event::Text(text.into()));
            h.run();
            h.key_press(egui::Key::Enter);
            h.run_steps(2);
            assert!(h.query_by_role(Role::Slider).is_some(), "committing a tile number keeps the menu open");
        }
        let layer = &h.state().session.map().tiles[tile];
        assert!((layer.opacity - 0.65).abs() < 1e-6);
        assert_eq!((layer.min_zoom, layer.max_zoom), (3, 12));
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert!(h.query_by_role(Role::Slider).is_none(), "Escape closes the tile menu");
        h.get_by_label("Depths").click_secondary();
        h.run_steps(3);
        h.get_by_label("Remove").click();
        h.run_steps(2);
        assert!(h.state().session.map().tiles.iter().all(|t| t.name != "Depths"));
        assert!(h.query_by_role(Role::Slider).is_none(), "a tile command closes its menu");
    }

    /// Tone in a tile layer's menu (#5200) greys that layer, one step a change, and takes it off.
    #[test]
    fn a_tile_layers_menu_sets_its_tone() {
        let _turn = crate::fetching::turn();
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        for name in ["Depths", "Roads"] {
            app.run(
                "map.addTiles",
                json!({"url": format!("https://example.org/{name}/{{z}}/{{x}}/{{y}}.png"), "name": name, "overlay": true}),
            )
            .unwrap();
        }
        let tone = |h: &egui_kittest::Harness<'_, RustGisApp>, name: &str| {
            h.state().session.map().tiles.iter().find(|t| t.name == name).unwrap().tone.clone()
        };
        let mut h = menu_controls_harness(app);
        h.get_by_label("Depths").click_secondary();
        h.run_steps(3);
        h.get_by_label("Tone").click();
        h.run_steps(3);
        let track = h.get_by_role_and_label(Role::Slider, "Saturation").rect();
        menu_controls_click(&mut h, track.left_center() + vec2(1.0, 0.0));
        h.run_steps(2);
        let set = tone(&h, "Depths").expect("the track click sets a tone");
        assert!(set.saturation < -80.0 && set.brightness == 0.0 && set.contrast == 0.0, "{set:?}");
        assert_eq!(tone(&h, "Roads"), None, "the other tile layer is as it was");
        assert!(h.query_by_role_and_label(Role::Slider, "Saturation").is_some(), "the menu stays open");
        h.state_mut().session.run("layer.tone", &json!({"layer": "Depths", "mask": {"layer": "Countries"}})).unwrap();
        let track = h.get_by_role_and_label(Role::Slider, "Contrast").rect();
        menu_controls_click(&mut h, track.right_center() - vec2(1.0, 0.0));
        h.run_steps(2);
        assert!(tone(&h, "Depths").is_some_and(|t| t.contrast > 80.0 && t.mask.is_some()), "a slider keeps the mask");
        h.get_by_label("Reset").click();
        h.run_steps(2);
        assert_eq!(tone(&h, "Depths"), None);
    }

    /// #808: a web tile layer is listed at its place among the map's layers, moves past them
    /// from its menu, and is dragged to another place.
    #[test]
    fn a_tile_layer_is_listed_and_moved_among_the_layers() {
        let _turn = crate::fetching::turn();
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_four_layer_sample();
        for c in ["Cities", "Countries"] {
            app.run("layer.expand", json!({"layer": c, "on": false})).unwrap();
        }
        app.run("map.addTiles", json!({"url": "https://wms.example.org/{z}/{x}/{y}.png", "name": "Depths", "overlay": true})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        let y = |h: &egui_kittest::Harness<'_, RustGisApp>, name: &str| h.get_by_label(name).rect().center().y;
        let names = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            let m = h.state().session.map();
            m.stack()
                .into_iter()
                .map(|d| match d {
                    Drawn::Layer(i) => m.layers[i].name.clone(),
                    Drawn::Tile(i) => m.tiles[i].name.clone(),
                })
                .collect::<Vec<_>>()
        };
        // Added on top: listed above Cities.
        assert!(y(&h, "Depths") < y(&h, "Cities"));
        // Its menu moves it down, past Cities.
        h.get_by_label("Depths").click_secondary();
        h.run_steps(2);
        h.get_by_label("Move down").click();
        h.run_steps(4);
        assert_eq!(names(&h), ["Cities", "Depths", "Rivers", "Lakes", "Countries"]);
        assert!(y(&h, "Cities") < y(&h, "Depths") && y(&h, "Depths") < y(&h, "Rivers"));
        // Dragged below Lakes.
        let (from, lakes) = (h.get_by_label("Depths").rect().center(), h.get_by_label("Lakes").rect());
        drag_layer(&mut h, from, pos2(lakes.center().x, lakes.max.y - 2.0));
        h.run_steps(2);
        assert_eq!(names(&h), ["Cities", "Rivers", "Lakes", "Depths", "Countries"]);
        assert!(y(&h, "Lakes") < y(&h, "Depths") && y(&h, "Depths") < y(&h, "Countries"));
    }

    /// A vector archive's source layers open under its row, each with a checkbox that switches
    /// it off and on again (`map.setTiles` with `hiddenLayers`, an edit to undo).
    #[test]
    fn a_vector_archives_source_layers_open_under_it() {
        use egui_kittest::kittest::{NodeT, Queryable};
        use rustgis_engine::render::rustgis_tiles::{mvt, pmtiles};
        let _turn = crate::fetching::turn();
        let new = pmtiles::NewArchive {
            tile_type: pmtiles::TileType::Mvt,
            gzipped_tiles: false,
            bounds: [-180.0, -85.0, 180.0, 85.0],
            // `water` twice: listed once.
            metadata: json!({"vector_layers": [{"id": "water"}, {"id": "roads"}, {"id": "water"}]}),
        };
        let dir = std::env::temp_dir().join(format!("rustgis-ui-source-layers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("town.pmtiles");
        std::fs::write(&path, pmtiles::write(vec![(0, 0, 0, mvt::encode(&mvt::Tile::default()))], &new).unwrap()).unwrap();
        let mut app = RustGisApp::with_sample();
        for c in ["Cities", "Countries"] {
            app.run("layer.expand", json!({"layer": c, "on": false})).unwrap();
        }
        app.run("layer.addData", json!({"path": path.display().to_string()})).unwrap();
        // The archive's header arrives in the background.
        for _ in 0..500 {
            if rustgis_engine::render::tile_source_layers(&app.session.map().tiles[0]).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: legacy polling for archive source layers
        }
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        assert!(h.query_by_role_and_label(egui::Role::CheckBox, "roads").is_none(), "closed at first");
        h.get_by_label("Show source layers").click();
        h.run_steps(4);
        assert!(h.state().session.map().tiles[0].expanded);
        let ticked = |h: &egui_kittest::Harness<'_, RustGisApp>, name: &str| {
            h.get_by_role_and_label(egui::Role::CheckBox, name).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
        };
        assert!(ticked(&h, "water") && ticked(&h, "roads"));
        assert_eq!(h.query_all_by_role_and_label(egui::Role::CheckBox, "water").count(), 1);
        // Listed under the archive's row, in the archive's order.
        let (row, water, roads) = (
            h.get_by_label("town").rect(),
            h.get_by_role_and_label(egui::Role::CheckBox, "water").rect(),
            h.get_by_role_and_label(egui::Role::CheckBox, "roads").rect(),
        );
        assert!(row.max.y <= water.min.y && water.max.y <= roads.min.y, "{row:?} {water:?} {roads:?}");
        h.get_by_role_and_label(egui::Role::CheckBox, "roads").click();
        h.run_steps(4);
        assert_eq!(h.state().session.map().tiles[0].hidden_layers, ["roads"]);
        assert!(ticked(&h, "water") && !ticked(&h, "roads"));
        assert_eq!(h.state().session.undo_label(), Some("Tile Layer Properties"));
        h.get_by_role_and_label(egui::Role::CheckBox, "roads").click();
        h.run_steps(4);
        assert!(h.state().session.map().tiles[0].hidden_layers.is_empty());
        h.get_by_label("Hide source layers").click();
        h.run_steps(4);
        assert!(h.query_by_role_and_label(egui::Role::CheckBox, "roads").is_none());
        // With a legend too, the arrow says it opens both (a local-network legend isn't fetched).
        h.state_mut().session.run("map.setTiles", &json!({"index": 0, "legend": "http://127.0.0.1/legend.png"})).unwrap();
        h.run_steps(4);
        assert!(h.query_by_label("Show legend").is_none() && h.query_by_label("Show source layers").is_none());
        h.get_by_label("Show legend and source layers").click();
        h.run_steps(4);
        assert!(h.query_by_label("Hide legend and source layers").is_some());
        assert!(h.query_by_role_and_label(egui::Role::CheckBox, "roads").is_some());

        // The archive menu opens Format. Point size is a diameter; the style saves
        // radius. Neither the road rules nor the archive's visibility are lost.
        use egui::accesskit::{Action, ActionData, ActionRequest, Role};
        h.get_by_label("town").click_secondary();
        h.run_steps(3);
        h.get_by_label("Format source layers…").click();
        h.run_steps(4);
        let (node, tree) = h.get_by_role_and_label(Role::SpinButton, "Point size").accesskit_node().locate();
        h.event(egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::SetValue,
            target_tree: tree,
            target_node: node,
            data: Some(ActionData::NumericValue(18.0)),
        }));
        h.run_steps(3);
        let tile = &h.state().session.map().tiles[0];
        let rules: Vec<Value> = serde_json::from_str(&tile.style_layers).unwrap();
        let radius = |id: &str| rules.iter().find(|r| r["id"] == id).unwrap()["paint"]["circle-radius"].as_f64().unwrap();
        assert_eq!((radius("water-point"), radius("roads-point")), (9.0, 3.0));
        assert!(tile.hidden_layers.is_empty());
        h.get_by_role_and_label(Role::Image, "Legend: water");
        h.get_by_label("Attribute filter").click();
        h.run_steps(5);
        for (label, text) in [("Attribute name", "class"), ("Compare with", "lake")] {
            h.get_by_role_and_label(Role::TextInput, label).focus();
            h.run_steps(2);
            h.get_by_role_and_label(Role::TextInput, label).type_text(text);
            h.run_steps(2);
        }
        h.get_by_label("Apply filter").click();
        h.run_steps(4);
        let applied: Vec<Value> = serde_json::from_str(&h.state().session.map().tiles[0].style_layers).unwrap();
        for (rule, original) in applied.iter().zip(&rules) {
            if original["source-layer"] == "water" {
                assert_eq!(rule["filter"], json!(["all", ["has", "class"], ["==", "class", "lake"], original["filter"]]));
            } else {
                assert_eq!(rule, original);
            }
        }
        h.get_by_role_and_label(Role::Image, "Legend: water\nAttribute filter applied");
        h.get_by_label("Clear filter").click();
        h.run_steps(4);
        assert_eq!(serde_json::from_str::<Vec<Value>>(&h.state().session.map().tiles[0].style_layers).unwrap(), rules);
        h.get_by_label("Attribute filter").click();
        h.run_steps(5);
        h.get_by_label("Reset archive style").click();
        h.run_steps(3);
        assert!(h.state().session.map().tiles[0].style_layers.is_empty());

        // Drawing the pane must not clamp a wide stroke, replace expressions,
        // or put another edit on top of the command (including after Undo).
        let initial = json!([{"id":"shore","type":"line","source-layer":"water","paint":{
            "line-width":600,"line-opacity":["get","visibility"],"line-color":["get","colour"]
        }}]);
        h.state_mut().run("map.setTiles", json!({"index":0,"styleLayers":initial})).unwrap();
        h.run_steps(4);
        let style = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            serde_json::from_str::<Value>(&h.state().session.map().tiles[0].style_layers).unwrap()
        };
        h.get_by_role_and_label(Role::SpinButton, "Width").click();
        h.run_steps(3);
        h.get_by_label("Lines and outlines").click();
        h.run_steps(3);
        assert_eq!(style(&h), initial);
        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.run_steps(3);
        assert!(h.state().session.map().tiles[0].style_layers.is_empty());
        h.state_mut().run("edit.redo", json!({})).unwrap();
        h.run_steps(3);
        assert_eq!(style(&h), initial);
        for _ in 0..2 {
            h.query_all_by_label("Use value").next().unwrap().click();
            h.run_steps(3);
        }
        let fixed = style(&h);
        assert_eq!(fixed[0]["paint"]["line-opacity"], 1.0);
        assert_eq!(fixed[0]["paint"]["line-color"], "#000000");
        assert_eq!(fixed[0]["paint"]["line-width"], 600);

        // A click can commit a typed width in the very frame the button acts.
        // Changes combine in one edit, except Reset which discards the whole style.
        let varying = json!([{"type":"line","source-layer":"water","paint":{"line-width":1,"line-opacity":["get","visibility"]}}]);
        h.state_mut().run("map.setTiles", json!({"index":0,"styleLayers":varying})).unwrap();
        h.run_steps(4);
        for button in ["Use value", "Add points", "Reset archive style"] {
            h.get_by_role_and_label(Role::SpinButton, "Width").click();
            h.run_steps(2);
            let all = egui::Modifiers { command: true, ctrl: true, ..egui::Modifiers::NONE };
            h.event(egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: all });
            h.event(egui::Event::Text("7".into()));
            h.run_steps(2);
            assert_eq!(style(&h), varying);
            let pos = h.get_by_label(button).rect().center();
            // Raw input, since Harness::event runs a separate frame per event.
            let click = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            h.input_mut().events.extend([egui::Event::PointerMoved(pos), click(true), click(false)]);
            h.run_steps(3);
            match button {
                "Use value" => assert_eq!(style(&h)[0]["paint"], json!({"line-width":7.0,"line-opacity":1.0})),
                "Add points" => {
                    let both = style(&h);
                    assert_eq!(both[0]["paint"]["line-width"], 7.0);
                    assert_eq!(both[1]["type"], "circle");
                }
                _ => assert!(h.state().session.map().tiles[0].style_layers.is_empty()),
            }
            h.state_mut().run("edit.undo", json!({})).unwrap();
            h.run_steps(3);
            assert_eq!(style(&h), varying);
        }

        // A text row and a tile layer can both stay selected. The last choice
        // wins, including Edit Text on a row that was already selected.
        let added = h.state_mut().run("graphics.add", json!({"shape":"text","points":[[10,50]],"text":"Harbour"})).unwrap();
        let (layer, row) = (added["layer"].as_u64().unwrap() as u32, added["row"].as_u64().unwrap() as usize);
        h.state_mut().run("map.selectTiles", json!({"index":0})).unwrap();
        h.state_mut().run("select.rows", json!({"layer":layer,"rows":[row]})).unwrap();
        h.run_steps(4);
        assert!(h.query_by_role_and_label(Role::CheckBox, "Bold").is_some());
        h.get_by_label("town").click();
        h.run_steps(4);
        assert!(h.query_by_label("Reset archive style").is_some());
        crate::graphicformat::edit(h.state_mut(), layer, row).unwrap();
        h.run_steps(4);
        assert!(h.query_by_role_and_label(Role::CheckBox, "Bold").is_some());
        // Picked by a script's step instead of the active layer, the archive is shown too.
        h.state_mut().run("layer.select", json!({"layer":"Cities"})).unwrap();
        h.run_steps(4);
        assert!(h.query_by_role_and_label(Role::CheckBox, "Bold").is_some());
        h.state_mut().run("script.run", json!({"script":"map.selectTiles {\"index\":0}"})).unwrap();
        h.run_steps(4);
        assert!(h.query_by_label("Reset archive style").is_some());

        // Focusing and leaving a field without typing isn't a style edit, even
        // when the displayed percentage has fewer decimals than the stored value.
        let precise = json!([{"type":"circle","source-layer":"water","paint":{"circle-radius":9.061728,"circle-opacity":0.29123456789}}]);
        h.state_mut().run("map.setTiles", json!({"index":0,"styleLayers":precise})).unwrap();
        h.run_steps(4);
        for field in ["Point size", "Opacity"] {
            h.get_by_role_and_label(Role::SpinButton, field).click();
            h.run_steps(3);
            h.get_by_label("Points").click();
            h.run_steps(3);
            assert_eq!(style(&h), precise);
        }

        // Points added have no stroke colour: said, and the one shown can be set.
        let points = json!([{"id":"shape-0","type":"circle","source-layer":"water"}]);
        h.state_mut().run("map.setTiles", json!({"index":0,"styleLayers":points})).unwrap();
        h.run_steps(4);
        assert!(h.query_by_label("None").is_some());
        h.get_by_label("Use value").click();
        h.run_steps(3);
        assert_eq!(style(&h)[0]["paint"], json!({"circle-stroke-color":"#000000"}));

        // The pane's own edit keeps the box it was made in; a drag held as another style comes
        // in isn't saved in that style.
        let boxed = |h: &egui_kittest::Harness<'_, RustGisApp>, name: &str| {
            h.get_by_role_and_label(Role::SpinButton, name).accesskit_node().locate()
        };
        let line = |id: &str| json!([{"id":id,"type":"line","source-layer":"water","paint":{"line-width":1}}]);
        h.state_mut().run("map.setTiles", json!({"index":0,"styleLayers":line("a")})).unwrap();
        h.run_steps(4);
        let before = boxed(&h, "Width");
        let drag = |h: &mut egui_kittest::Harness<'_, RustGisApp>, pressed: bool, at: egui::Pos2| {
            h.event(egui::Event::PointerMoved(at));
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
            h.run_steps(2);
        };
        let at = h.get_by_role_and_label(Role::SpinButton, "Width").rect().center();
        drag(&mut h, true, at);
        h.event(egui::Event::PointerMoved(at + vec2(40.0, 0.0)));
        h.run_steps(2);
        drag(&mut h, false, at + vec2(40.0, 0.0));
        assert!(style(&h)[0]["paint"]["line-width"].as_f64().unwrap() > 1.0, "{}", style(&h));
        assert_eq!(boxed(&h, "Width"), before);
        h.state_mut().run("map.setTiles", json!({"index":0,"styleLayers":line("a")})).unwrap();
        h.run_steps(4);
        drag(&mut h, true, at);
        h.event(egui::Event::PointerMoved(at + vec2(40.0, 0.0)));
        h.run_steps(2);
        h.state_mut().run("map.setTiles", json!({"index":0,"styleLayers":line("b")})).unwrap();
        h.run_steps(2);
        h.event(egui::Event::PointerMoved(at + vec2(44.0, 0.0)));
        h.run_steps(2);
        drag(&mut h, false, at + vec2(44.0, 0.0));
        assert_eq!(style(&h), line("b"));

        // An edit past the size a project keeps is refused, and said.
        let big = json!([line("a")[0], {"id":"x".repeat(65_430),"type":"symbol"}]);
        h.state_mut().run("map.setTiles", json!({"index":0,"styleLayers":big})).unwrap();
        h.run_steps(4);
        let mark = h.state().session.notice_mark();
        h.get_by_label("Add fill").click();
        h.run_steps(3);
        assert_eq!(style(&h), big);
        assert!(h.state().session.notices_since(mark).iter().any(|n| n.error && n.text.contains("64 KB")));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A tile layer's row is picked with a click, as a layer's is (the Selected in Layers pop-up
    /// mode identifies it), and clicking a layer's row picks that instead.
    #[test]
    fn a_tile_layers_row_is_picked_with_a_click() {
        let _turn = crate::fetching::turn();
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("map.addTiles", json!({"url": "https://wms.example.org/{z}/{x}/{y}.png", "name": "Depths", "overlay": true})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        h.get_by_label("Depths").click();
        h.run_steps(2);
        let depths = h.state().session.map().tiles.iter().position(|t| t.name == "Depths");
        assert_eq!((h.state().session.active_layer, h.state().session.selected_tile()), (None, depths));
        // Hidden by the filter, it isn't picked any more, as an active layer isn't.
        h.state_mut().ui.layer_filter = "Cit".into();
        h.run_steps(2);
        assert_eq!(h.state().session.selected_tile(), None);
        h.state_mut().ui.layer_filter.clear();
        h.run_steps(2);
        assert_eq!(h.state().session.selected_tile(), None, "not picked again");
        h.get_by_label("Depths").click();
        h.run_steps(2);
        assert_eq!(h.state().session.selected_tile(), depths);
        // An active layer the filter hides isn't made active again when a tile layer was picked
        // meanwhile by a command, as by a click.
        h.state_mut().run("layer.select", json!({"layer": "Cities"})).unwrap();
        h.state_mut().ui.layer_filter = "Dep".into();
        h.run_steps(2);
        assert_eq!(h.state().session.active_layer, None, "hidden");
        h.state_mut().run("map.selectTiles", json!({"name": "Depths"})).unwrap();
        h.state_mut().ui.layer_filter.clear();
        h.run_steps(2);
        assert_eq!((h.state().session.active_layer, h.state().session.selected_tile()), (None, depths));
        h.get_by_label("Cities").click();
        h.run_steps(2);
        let cities = h.state().session.map().layer_by_name("Cities").map(|l| l.id);
        assert_eq!((h.state().session.active_layer, h.state().session.selected_tile()), (cities, None));
    }

    /// #836: both halves of the whole visible block accept drops, including multi-class
    /// legends and the first/last layers. Group membership and one-step undo follow the drop.
    #[test]
    fn layer_drop_uses_whole_block_halves() {
        use egui_kittest::kittest::Queryable;
        for position in [0, 2, 3] {
            for grouped in [false, true] {
                for (expanded, fraction) in [(false, 0.25), (false, 0.75), (true, 0.25), (true, 0.49), (true, 0.51), (true, 0.75)] {
                    let mut app = RustGisApp::with_sample();
                    let source = if position == 0 { "Lakes" } else { "Cities" };
                    let (moved, countries) = (layer(&app, source), layer(&app, "Countries"));
                    if position != 3 {
                        app.run("layer.move", json!({"layer": countries, "to": position})).unwrap();
                    }
                    app.run("layer.symbology", json!({"layer": countries, "type": "unique", "field": "income_grp"})).unwrap();
                    app.session.map_mut().layer_mut(countries).unwrap().expanded = expanded;
                    if grouped {
                        app.run("group.add", json!({"layers": [countries], "name": "Base"})).unwrap();
                    }
                    let original: Vec<_> = app.session.map().layers.iter().map(|l| l.id).collect();
                    let undo = app.session.undo_depth();
                    // Close over open ocean, the map draws next to nothing: drawing the world was most
                    // of the time. The Layers pane is the same.
                    use rustgis_engine::geom::{Coord, lonlat_to_merc};
                    app.session.map_mut().camera = rustgis_engine::map::Camera::new(lonlat_to_merc(Coord::new(-150.0, 0.0)), 10.0);
                    let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).with_max_steps(64).build_ui_state(
                        |ui, app: &mut RustGisApp| {
                            let ctx = ui.ctx().clone();
                            app.logic(&ctx);
                            app.ui(ui);
                        },
                        app,
                    );
                    h.run_steps(6);
                    let from = h.get_by_label(source).rect().center();
                    let mut block = h.get_by_label("Countries").rect();
                    if expanded {
                        let legend = h.state().session.map().layer(countries).unwrap().shown_legend(h.state().session.scale()).unwrap();
                        for entry in legend {
                            block.max.y = block.max.y.max(h.get_by_label(&entry.label).rect().max.y);
                        }
                    }
                    let to = pos2(block.center().x, block.min.y + block.height() * fraction);
                    drag_layer(&mut h, from, to);
                    let mut expected: Vec<_> = original.iter().copied().filter(|id| *id != moved).collect();
                    let target = expected.iter().position(|id| *id == countries).unwrap() + usize::from(fraction >= 0.5);
                    expected.insert(target, moved);
                    let map = h.state().session.map();
                    assert_eq!(
                        map.layers.iter().map(|l| l.id).collect::<Vec<_>>(),
                        expected,
                        "position={position}, grouped={grouped}, expanded={expanded}, fraction={fraction}"
                    );
                    assert_eq!(map.group_of(moved).is_some(), grouped && fraction < 0.5);
                    assert_eq!(h.state().session.undo_depth(), undo + 1);
                    h.state_mut().run("edit.undo", Value::Null).unwrap();
                    assert_eq!(h.state().session.map().layers.iter().map(|l| l.id).collect::<Vec<_>>(), original);
                    assert!(h.state().session.map().group_of(moved).is_none());
                }
            }
        }
    }

    /// The first visible row's upper half moves layers out of groups and moves groups whole.
    #[test]
    fn layers_and_groups_drop_above_the_first_row() {
        use egui_kittest::kittest::Queryable;
        for case in 0..4 {
            let mut app = RustGisApp::with_sample();
            if case != 0 {
                let members = if case == 2 { ["Lakes", "Countries"] } else { ["Cities", "Rivers"] };
                app.run("group.add", json!({"name": "Base", "layers": members})).unwrap();
            }
            let source = if case == 2 {
                "Base"
            } else if case == 3 {
                "Cities"
            } else {
                "Countries"
            };
            let original: Vec<_> = app.session.map().layers.iter().map(|l| l.id).collect();
            let members: Vec<_> = app.session.map().groups.iter().map(|g| g.children.clone()).collect();
            let moved: Vec<_> = if case == 2 { members.concat() } else { vec![layer(&app, source)] };
            let undo = app.session.undo_depth();
            let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).with_max_steps(64).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
            h.run_steps(6);
            let from = h.get_by_label(source).rect().center();
            let first = h.get_by_label(if case == 1 || case == 3 { "Base" } else { "Cities" }).rect();
            let to = pos2(first.center().x, first.min.y + first.height() * 0.125);
            drag_layer(&mut h, from, to);
            let expected: Vec<_> = original
                .iter()
                .copied()
                .filter(|id| moved.contains(id))
                .chain(original.iter().copied().filter(|id| !moved.contains(id)))
                .collect();
            assert_eq!(h.state().session.map().layers.iter().map(|l| l.id).collect::<Vec<_>>(), expected, "case={case}");
            if case != 2 {
                assert!(h.state().session.map().group_of(moved[0]).is_none());
            }
            assert_eq!(h.state().session.undo_depth(), undo + 1);
            h.state_mut().run("edit.undo", Value::Null).unwrap();
            assert_eq!(h.state().session.map().layers.iter().map(|l| l.id).collect::<Vec<_>>(), original);
            assert_eq!(h.state().session.map().groups.iter().map(|g| g.children.clone()).collect::<Vec<_>>(), members);
        }
    }

    /// #836: a group in another lists inside it, a level further in; dropped above a subgroup's
    /// row, a layer goes in the group holding it; onto a subgroup's row, into the subgroup; and
    /// Alt+Shift+arrows move the active layer in the outline.
    #[test]
    fn nested_groups_list_indented_and_take_drops_and_outline_keys() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_four_layer_sample();
        app.run("group.add", json!({"name": "Base", "layers": ["Rivers", "Lakes", "Countries"]})).unwrap();
        app.run("group.add", json!({"name": "Water", "parent": "Base", "layers": ["Rivers", "Lakes"]})).unwrap();
        let (base, water) = {
            let g = |n: &str| app.session.map().groups.iter().find(|g| g.name == n).unwrap().id;
            (g("Base"), g("Water"))
        };
        let (cities, rivers, countries) = (layer(&app, "Cities"), layer(&app, "Rivers"), layer(&app, "Countries"));
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        let x = |h: &egui_kittest::Harness<'_, RustGisApp>, n: &str| h.get_by_label(n).rect().min.x;
        assert!(x(&h, "Base") < x(&h, "Water") && x(&h, "Water") < x(&h, "Rivers"));
        // Above the subgroup's row: in Base, just above Water.
        let from = h.get_by_label("Countries").rect().center();
        let row = h.get_by_label("Water").rect();
        drag_layer(&mut h, from, pos2(row.center().x, row.min.y + row.height() * 0.125));
        let ids = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layers.iter().map(|l| l.id).collect::<Vec<_>>();
        let order = ids(&h);
        assert_eq!(order.iter().position(|id| *id == countries), Some(1), "{order:?}");
        assert_eq!(h.state().session.map().group_of(countries).map(|g| g.id), Some(base));
        // Onto the subgroup's row: into it.
        h.run_steps(2);
        let from = h.get_by_label("Cities").rect().center();
        let row = h.get_by_label("Water").rect();
        drag_layer(&mut h, from, row.center());
        assert_eq!(h.state().session.map().group_of(cities).map(|g| g.id), Some(water));
        // Alt+Shift+Left takes the active layer out one level, into Base below Water.
        h.state_mut().session.active_layer = Some(rivers);
        h.run_steps(2);
        h.key_press_modifiers(egui::Modifiers::ALT | egui::Modifiers::SHIFT, egui::Key::ArrowLeft);
        h.run_steps(2);
        let m = h.state().session.map();
        assert_eq!(m.group_of(rivers).map(|g| g.id), Some(base));
        assert_eq!(m.layers.last().map(|l| l.id), Some(rivers));
        // A subgroup's row dragged above its group's: out to the top level, with its layers;
        // undone, back inside.
        let members = m.group_layers(water);
        let undo = h.state().session.undo_depth();
        h.run_steps(2);
        let from = h.get_by_label("Water").rect().center();
        let row = h.get_by_label("Base").rect();
        drag_layer(&mut h, from, pos2(row.center().x, row.min.y + row.height() * 0.125));
        let m = h.state().session.map();
        assert_eq!(m.group(water).and_then(|g| g.parent), None);
        assert_eq!(m.layers.iter().take(members.len()).map(|l| l.id).collect::<Vec<_>>(), members);
        assert_eq!(h.state().session.undo_depth(), undo + 1);
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        assert_eq!(h.state().session.map().group(water).and_then(|g| g.parent), Some(base));
    }

    /// The Data Source view (#301) names a group by a file's name (its path on hover) or a web
    /// address's host, never the address's credentials or path.
    #[test]
    fn sources_are_named_by_file_or_host() {
        let f = source_name("/data/world/countries.gpkg");
        assert_eq!((f.label.as_str(), f.hover.as_str()), ("countries.gpkg", "/data/world/countries.gpkg"));
        assert_eq!(source_name(r"C:\GIS\rivers.shp").label, "rivers.shp");
        let w = source_name("https://user:secret@tiles.example.com/{z}/{x}/{y}.png?key=abc");
        assert_eq!((w.label.as_str(), w.hover.as_str()), ("tiles.example.com", "tiles.example.com"));
        assert!(!w.key.contains("secret") && !w.hover.contains("secret") && !w.label.contains("key="));
        // Two addresses on one host share a group; two files with one name in other folders don't.
        assert_eq!(source_name("https://Tiles.Example.com/a").key, source_name("https://tiles.example.com/b").key);
        assert_ne!(source_name("/a/x.gpkg").key, source_name("/b/x.gpkg").key);
        assert_eq!(source_name("osm").label, "osm", "a database name");
        // A file:// address is a path, in the same group as the plain path.
        let u = source_name("file:///data/world/countries.gpkg");
        assert_eq!((u.label.as_str(), u.hover.as_str()), ("countries.gpkg", "/data/world/countries.gpkg"));
        assert_eq!(u.key, f.key);
        assert_eq!(source_name("file://C:/GIS/rivers.shp").label, "rivers.shp");
        // A database address: by server and database, never its credentials or options.
        let db1 = source_name("postgresql://user:secret@db.example.com:5432/gis?sslmode=require");
        assert_eq!(db1.label, "db.example.com:5432/gis");
        assert!(!db1.label.contains("secret") && !db1.key.contains("secret") && !db1.label.contains("sslmode"));
        assert_ne!(db1.key, source_name("postgresql://user@db.example.com:5432/other").key, "two databases, two groups");
        // The host ignores case, the database doesn't.
        assert_eq!(db1.key, source_name("postgresql://DB.Example.com:5432/gis").key);
        assert_ne!(db1.key, source_name("postgresql://db.example.com:5432/GIS").key);
        // file://localhost is no host; %-escapes are decoded, a stray % stays.
        assert_eq!(source_name("file://localhost/data/world/countries.gpkg").key, f.key);
        assert_eq!(source_name("file:///data/My%20Data.gpkg").label, "My Data.gpkg");
        assert_eq!(source_name("file:///data/100%+x%2.gpkg").label, "100%+x%2.gpkg");
        assert_eq!(source_name("file://user@localhost/x.gpkg").label, "x.gpkg");
    }

    /// A service's downloaded raster groups under the address it came from, not the file name its
    /// download was read under; a local raster still groups by its file.
    #[test]
    fn a_service_rasters_source_is_its_address() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let raster = || {
            let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
            Raster::new("soil", 1, 1, vec![vec![1.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap()
        };
        let mut ds = rustgis_engine::data::Dataset::new("Soil carbon", rustgis_engine::data::GeometryType::None, Vec::new());
        ds.source = Some("https://user:secret@h/wcs?SERVICE=WCS&COVERAGEID=soc&token=K".into());
        let mut l = Layer::new(7, ds);
        l.raster = Some(rustgis_engine::map::RasterLayer::from_bytes(raster(), "coverage.tif", Vec::new()));
        let src = layer_source(&l).unwrap();
        assert_eq!(src.label, "h");
        assert!(!src.key.contains("secret") && !src.hover.contains("secret"));
        // A local file is grouped by its path, as before.
        let mut local = Layer::new(8, rustgis_engine::data::Dataset::new("Local", rustgis_engine::data::GeometryType::None, Vec::new()));
        local.raster = Some(rustgis_engine::map::RasterLayer::from_path(raster(), r"C:\GIS\soil.tif"));
        assert_eq!(layer_source(&local).unwrap().label, "soil.tif");
        // A raster read from an address is grouped by that address, not by another address its
        // dataset names.
        let mut remote = Layer::new(10, rustgis_engine::data::Dataset::new("Hill", rustgis_engine::data::GeometryType::None, Vec::new()));
        remote.dataset.source = Some("https://catalog.example/items?f=json".into());
        remote.raster = Some(rustgis_engine::map::RasterLayer::from_path(raster(), "https://files.example/hill.tif"));
        assert_eq!(layer_source(&remote).unwrap().label, "files.example");
        // A layer with no raster keeps its dataset source, even one that names no address scheme
        // (a database connection kept by name).
        let mut db = rustgis_engine::data::Dataset::new("Roads", rustgis_engine::data::GeometryType::Polyline, Vec::new());
        db.source = Some("osm".into());
        assert_eq!(layer_source(&Layer::new(9, db)).unwrap().label, "osm");
    }

    /// #353: a row wider than the left pane (a long folder path in the Browser, a long favourite in
    /// Data Sources) widened the pane to its 480 px cap, and it stayed that wide on every pane.
    /// The pane keeps the width it was given; the row is cut off at its edge.
    #[test]
    fn wide_rows_never_widen_the_left_pane() {
        let long = format!("/{}", ["a_deeply_nested_folder_with_a_long_name"; 12].join("/"));
        let mut app = RustGisApp::with_sample();
        app.session.project.folders.push(long.clone());
        let fav = rustgis_engine::sources::Source { kind: "file".into(), name: long.clone(), address: long, ..Default::default() };
        app.session.sources.favourites.push(fav);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        let width = |h: &mut egui_kittest::Harness<'_, RustGisApp>, pane: LeftPane| {
            h.state_mut().ui.left = Some(pane);
            for _ in 0..6 {
                h.step();
            }
            h.state().ui.pane_rects[0].map(|r| r.width())
        };
        let start = width(&mut h, LeftPane::Contents);
        assert!(start.is_some_and(|w| w < 300.0), "the Layers pane starts at its default width: {start:?}");
        for pane in [LeftPane::Catalog, LeftPane::Sources, LeftPane::Contents] {
            let w = width(&mut h, pane);
            assert_eq!(w, start, "{pane:?} changed the pane's width");
        }
    }

    #[test]
    fn the_filter_matches_names_ignoring_case_and_spaces() {
        let q = filter_query("  CI ");
        assert_eq!(q, "ci");
        assert!(filter_shows(&q, "Cities") && !filter_shows(&q, "Countries"));
        assert!(filter_shows(&filter_query("   "), "Anything"), "an empty filter shows everything");
        // Accents, composed or typed apart, don't matter either way round.
        for typed in ["arbol", "Árbol", "A\u{301}rbol"] {
            assert!(filter_shows(&filter_query(typed), "\u{c1}rboles") && filter_shows(&filter_query(typed), "A\u{301}rboles"), "{typed}");
        }
        let accent = filter_query("\u{301}");
        assert!(filter_shows(&accent, "A\u{301}rboles") && !filter_shows(&accent, "Arboles"), "an accent alone matches as typed");
        assert!(!filter_shows(&accent, "Cities"), "an accent alone isn't an empty filter");
        // A voiced kana stays itself, typed apart too, as in the table's filter.
        assert!(!filter_shows(&filter_query("\u{304b}"), "\u{304b}\u{3099}"), "a voiced kana isn't the plain one");
    }

    /// The active layer follows the Layers filter (#300): a layer it hides stops being active and
    /// comes back once the filter shows it, unless another layer was picked meanwhile.
    #[test]
    fn the_active_layer_follows_the_layer_filter() {
        let mut app = RustGisApp::with_sample();
        let (countries, cities) = (layer(&app, "Countries"), layer(&app, "Cities"));
        app.session.active_layer = Some(countries);
        follow_layer_filter(&mut app);
        app.ui.layer_filter = "ci".into();
        follow_layer_filter(&mut app);
        assert_eq!((app.session.active_layer, app.ui.layer_filter_hid), (None, Some(countries)), "hidden, so not active");
        follow_layer_filter(&mut app);
        assert_eq!(app.session.active_layer, None, "still hidden");
        // Escape (the filter cleared): Countries is active again.
        app.ui.layer_filter.clear();
        follow_layer_filter(&mut app);
        assert_eq!((app.session.active_layer, app.ui.layer_filter_hid), (Some(countries), None));
        // Another layer picked while Countries is hidden wins.
        app.ui.layer_filter = "ci".into();
        follow_layer_filter(&mut app);
        app.session.active_layer = Some(cities);
        follow_layer_filter(&mut app);
        app.ui.layer_filter.clear();
        follow_layer_filter(&mut app);
        assert_eq!((app.session.active_layer, app.ui.layer_filter_hid), (Some(cities), None));
        // Another map comes into view: no filter, nothing remembered.
        app.ui.layer_filter = "lakes".into();
        follow_layer_filter(&mut app);
        assert_eq!(app.ui.layer_filter_hid, Some(cities));
        let _ = app.run("map.new", json!({"name": "Second"}));
        follow_layer_filter(&mut app);
        assert_eq!((app.ui.layer_filter.as_str(), app.ui.layer_filter_hid), ("", None));
    }

    /// A layer listed because a group's name matches the filter stays active (#6402).
    #[test]
    fn a_layer_listed_by_its_groups_name_stays_active() {
        let mut app = RustGisApp::with_sample();
        let (countries, cities) = (layer(&app, "Countries"), layer(&app, "Cities"));
        app.run("group.add", json!({"name": "Basemap", "layers": [countries]})).unwrap();
        app.run("group.add", json!({"name": "Inner", "layers": [cities]})).unwrap();
        app.run("group.setParent", json!({"group": "Inner", "parent": "Basemap"})).unwrap();
        follow_layer_filter(&mut app);
        app.ui.layer_filter = "basemap".into();
        // In its group, or one further in.
        for id in [countries, cities] {
            app.run("layer.select", json!({"layer": id})).unwrap();
            follow_layer_filter(&mut app);
            assert_eq!((app.session.active_layer, app.ui.layer_filter_hid), (Some(id), None));
            reveal_in_filter(&mut app, id);
            assert_eq!(app.ui.layer_filter, "basemap", "it is in sight already");
        }
        // Picked together: those in the group stay picked, one outside it is let go.
        let rivers = layer(&app, "Rivers");
        app.run("layer.select", json!({"layer": [rivers, countries, cities]})).unwrap();
        follow_layer_filter(&mut app);
        let mut picked = app.session.selected_layers();
        picked.sort_unstable();
        let mut listed = vec![countries, cities];
        listed.sort_unstable();
        assert_eq!(picked, listed);
        app.run("layer.select", json!({"layer": cities})).unwrap();
        // The other views list layers by their own names only, so there it is out of sight.
        app.ui.layers_view = LayersView::DataSource;
        follow_layer_filter(&mut app);
        assert_eq!((app.session.active_layer, app.ui.layer_filter_hid), (None, Some(cities)));
        app.ui.layers_view = LayersView::DrawingOrder;
        follow_layer_filter(&mut app);
        assert_eq!((app.session.active_layer, app.ui.layer_filter_hid), (Some(cities), None));
    }

    /// The rows the pane draws are the layers `layer_shows` counts as listed, in every view, with
    /// groups nested, folded or renamed; a click on one under its group's name keeps it active (#6402).
    #[test]
    fn the_rows_drawn_are_the_layers_the_filter_counts_as_listed() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_four_layer_sample();
        app.run("group.add", json!({"name": "Outer", "layers": ["Countries", "Rivers", "Lakes"]})).unwrap();
        app.run("group.add", json!({"name": "Water", "parent": "Outer", "layers": ["Rivers", "Lakes"]})).unwrap();
        app.run("group.expand", json!({"group": "Water"})).unwrap();
        app.run("group.expand", json!({"group": "Outer"})).unwrap();
        assert!(app.session.map().groups.iter().all(|g| !g.expanded), "both folded");
        let (rivers, countries) = (layer(&app, "Rivers"), layer(&app, "Countries"));
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        let sorted = |mut ids: Vec<u32>| {
            ids.sort_unstable();
            ids
        };
        for view in [LayersView::DrawingOrder, LayersView::DataSource, LayersView::Selection] {
            for (typed, in_order) in [("outer", 3), ("WATER", 2), ("riv", 1), ("t", 4), ("nothing", 0)] {
                h.state_mut().ui.layers_view = view;
                h.state_mut().ui.layer_filter = typed.into();
                h.run_steps(2);
                let app = h.state();
                let (m, q) = (app.session.map(), filter_query(typed));
                let counted = m.layers.iter().filter(|l| layer_shows(m, view, &q, l)).map(|l| l.id).collect();
                assert_eq!(sorted(app.ui.layer_rows.clone()), sorted(counted), "{view:?} {typed}");
                if view == LayersView::DrawingOrder {
                    assert_eq!(app.ui.layer_rows.len(), in_order, "{typed}");
                }
            }
        }
        h.state_mut().ui.layers_view = LayersView::DrawingOrder;
        h.state_mut().ui.layer_filter = "outer".into();
        h.run_steps(2);
        for (name, id) in [("Countries", countries), ("Rivers", rivers)] {
            h.get_by_label(name).click();
            h.run_steps(3);
            assert_eq!(h.state().session.active_layer, Some(id), "{name} stays active");
        }
        // The group renamed while the filter is on hides the layer; named back, it is active again.
        h.state_mut().run("group.set", json!({"group": "Outer", "name": "Else"})).unwrap();
        h.run_steps(2);
        assert_eq!((h.state().session.active_layer, h.state().ui.layer_rows.len()), (None, 0));
        h.state_mut().run("group.set", json!({"group": "Else", "name": "Outer"})).unwrap();
        h.run_steps(2);
        assert_eq!(h.state().session.active_layer, Some(rivers));
    }

    /// The phone interface lists every layer and has no filter box: a filter typed in the desktop
    /// interface before the switch hides nothing there, and applies again on the way back.
    #[test]
    fn a_layer_filter_waits_while_the_phone_interface_is_on() {
        let mut app = RustGisApp::with_sample();
        let (countries, cities) = (layer(&app, "Countries"), layer(&app, "Cities"));
        app.run("layer.select", json!({"layer": countries})).unwrap();
        follow_layer_filter(&mut app);
        app.ui.layer_filter = "riv".into();
        follow_layer_filter(&mut app);
        assert_eq!(app.session.active_layer, None, "hidden");
        app.chrome = Some(|_, _| {});
        follow_layer_filter(&mut app);
        assert_eq!(app.session.active_layer, Some(countries), "its list shows it");
        app.run("layer.select", json!({"layer": cities})).unwrap();
        follow_layer_filter(&mut app);
        assert_eq!(app.session.active_layer, Some(cities), "a row tapped stays active");
        app.chrome = None;
        follow_layer_filter(&mut app);
        assert_eq!((app.session.active_layer, app.ui.layer_filter.as_str()), (None, "riv"));
    }

    #[test]
    fn mixed_geojson_exposes_polygon_fill_controls() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        app.run(
            "layer.addDataText",
            json!({"fileName":"mixed.geojson", "text":r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","properties":{},"geometry":{"type":"LineString","coordinates":[[0,0],[1,1]]}},
            {"type":"Feature","properties":{},"geometry":{"type":"LineString","coordinates":[[1,0],[2,1]]}},
            {"type":"Feature","properties":{},"geometry":{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}}
        ]}"#}),
        )
        .unwrap();
        assert_eq!(app.session.map().layer(app.session.active_layer.unwrap()).unwrap().geometry_type(), GeometryType::Polyline);
        app.ui.open_right(RightPane::Symbology);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        h.get_by_label("No Fill").click();
        h.run_steps(2);
        let s = &h.state().session;
        let l = s.map().layer(s.active_layer.unwrap()).unwrap();
        assert!(l.fill_layers.iter().all(|f| !f.draws(l.symbol(2).fill)));
        assert!(!l.fill_layers.is_empty());
        assert!(h.query_by_label("Add Fill").is_some());
        h.get_by_label("Restore Fill").click();
        h.run_steps(2);
        let s = &h.state().session;
        let l = s.map().layer(s.active_layer.unwrap()).unwrap();
        assert!(l.no_fill.is_none());
        assert!(l.fill_layers.is_empty());
        assert!(l.symbol(2).fill.a() > 0);
        assert!(h.query_by_label("No Fill").is_some());
    }

    /// The Symbology pane shows a line layer's width rows (#3684) under its Width by controls,
    /// and none without a mapping.
    #[test]
    fn the_symbology_pane_shows_the_width_rows() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::map::symbol_by::{SizeBy, SizeScaling};
        for mapped in [true, false] {
            let mut app = RustGisApp::with_sample();
            let id = layer(&app, "Rivers");
            if mapped {
                let by = SizeBy {
                    field: "scalerank".into(),
                    min: 1.0,
                    max: 5.0,
                    min_size: 0.5,
                    max_size: 6.0,
                    scaling: SizeScaling::Radius,
                    legend_values: Vec::new(),
                };
                app.session.map_mut().layer_mut(id).unwrap().size_by = Some(by);
            }
            let mut h = egui_kittest::Harness::builder().with_size(vec2(400.0, 300.0)).with_max_steps(8).build_ui_state(
                move |ui, app: &mut RustGisApp| {
                    let l = app.session.map().layer(id).unwrap().clone();
                    width_samples(ui, &l, &Tokens::get(ui.ctx()));
                },
                app,
            );
            h.run_steps(2);
            let shown: Vec<_> =
                ["scalerank 1", "scalerank 3", "scalerank 5"].into_iter().filter(|r| h.query_by_label(r).is_some()).collect();
            if mapped {
                assert_eq!(shown, ["scalerank 1", "scalerank 3", "scalerank 5"], "the widths where they are set");
                assert!(h.query_by_label("In the legend").is_some());
            } else {
                assert!(shown.is_empty() && h.query_by_label("In the legend").is_none(), "nothing without a mapping");
            }
        }
    }

    /// The Symbology pane's width rows (#3684) are the legend's: drawn as the first class is, with
    /// its own stroke stack, as the Layers pane draws them; no colour class rows among them.
    #[test]
    fn width_samples_take_the_first_class_strokes() {
        use rustgis_engine::map::symbol_by::{SizeBy, SizeScaling};
        use rustgis_engine::map::symbology::LineStroke;
        let mut app = RustGisApp::with_sample();
        let id = layer(&app, "Rivers");
        app.session.run("layer.symbology", &serde_json::json!({"layer": "Rivers", "type": "graduated", "field": "scalerank"})).unwrap();
        let l = app.session.map_mut().layer_mut(id).unwrap();
        let stack = vec![LineStroke { width: Some(2.0), offset: 1.5, ..Default::default() }, LineStroke::default()];
        let rustgis_engine::map::Renderer::Graduated { class_strokes, .. } = &mut l.renderer else { panic!("graduated") };
        class_strokes.insert(0, stack.clone());
        l.size_by = Some(SizeBy {
            field: "scalerank".into(),
            min: 1.0,
            max: 5.0,
            min_size: 0.5,
            max_size: 6.0,
            scaling: SizeScaling::Radius,
            legend_values: Vec::new(),
        });
        let l = l.clone();
        let rows = width_sample_rows(&l);
        assert_eq!(rows.len(), 3, "the width rows alone");
        assert!(rows.iter().all(|e| e.sized && e.strokes == stack), "the first class's own stack");
        let mut unmapped = l;
        unmapped.size_by = None;
        assert!(width_sample_rows(&unmapped).is_empty(), "none without a mapping");
    }

    /// A line layer's width rows (#3684) are drawn at their widths, at one scale that fits the
    /// widest in the patch, not clamped to 1 to 4 points as a single symbol's patch is.
    #[test]
    fn width_rows_draw_at_their_widths() {
        use rustgis_engine::map::symbol_by::{SizeBy, SizeScaling};
        let mut app = RustGisApp::with_sample();
        let id = layer(&app, "Rivers");
        let l = app.session.map_mut().layer_mut(id).unwrap();
        let by = SizeBy {
            field: "scalerank".into(),
            min: 1.0,
            max: 5.0,
            min_size: 0.5,
            max_size: 6.0,
            scaling: SizeScaling::Radius,
            legend_values: Vec::new(),
        };
        l.size_by = Some(by.clone());
        let l = l.clone();
        let rows = l.with_size_legend(Vec::new());
        assert_eq!(rows.iter().map(|e| e.symbol.stroke_width).collect::<Vec<_>>(), [0.5, 3.25, 6.0]);
        assert_eq!(size_rows_scale(&l, &rows), 1.0, "up to 14 points: at their widths");
        let mut wide = l.clone();
        wide.size_by = Some(SizeBy { max_size: 28.0, ..by.clone() });
        assert_eq!(size_rows_scale(&wide, &wide.with_size_legend(Vec::new())), 0.5, "the widest fills the patch's height");
        // A stack of strokes, offset and following the width, fits whole: 7 + 6 / 2 reaches 10.
        let mut stacked = l.clone();
        stacked.line_strokes = vec![rustgis_engine::map::LineStroke { offset: 7.0, ..Default::default() }];
        let rows = stacked.with_size_legend(Vec::new());
        assert!((size_rows_scale(&stacked, &rows) - 0.7).abs() < 1e-6, "the stack's reach sets the one scale");
        // A row drawn zero wide shows none of the layer's stack, as the map draws nothing there.
        stacked.line_strokes = vec![rustgis_engine::map::LineStroke { width: Some(3.0), ..Default::default() }];
        stacked.size_by = Some(SizeBy { min_size: 0.0, ..by });
        let rows = stacked.with_size_legend(Vec::new());
        let shown = rows.first().map(|e| Stack::of(&stacked, &e.strokes, &e.fills).strokes.to_vec()).unwrap_or_default();
        assert!(!shown.is_empty() && shown.iter().all(|st| st.width == Some(0.0)), "{shown:?}");
    }

    /// Roads by Type is offered for a layer with road types, and draws it in the palette picked.
    #[test]
    fn roads_by_type_is_offered_where_there_are_road_types() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::{Dataset, Field, FieldType, Geometry, Value};
        use rustgis_engine::geom::Coord;
        let harness = |values: [&str; 2]| {
            let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
            let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![Field::new("highway", FieldType::Text)]);
            for (y, v) in [0.0, 1.0].into_iter().zip(values) {
                let line = Geometry::Line(vec![vec![Coord::new(0.0, y), Coord::new(1.0, y)]]);
                ds.push(Some(line), vec![Value::Text(v.into())]);
            }
            let id = app.session.map_mut().add_dataset(ds);
            app.session.active_layer = Some(id);
            let mut h = egui_kittest::Harness::builder().with_size(vec2(400.0, 900.0)).with_max_steps(64).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    symbology(app, ui, &Tokens::light());
                },
                app,
            );
            h.run_steps(3);
            (h, id)
        };
        let (h, _) = harness(["A", "B"]);
        assert!(h.query_by_label("Roads by Type").is_none());
        let (mut h, id) = harness(["motorway", "path"]);
        h.get_by_label("Roads by Type").click();
        h.run_steps(3);
        h.get_by_label("Night").click();
        h.run_steps(3);
        let l = h.state().session.map().layer(id).unwrap();
        let Renderer::Unique { classes, .. } = &l.renderer else { panic!("{:?}", l.renderer) };
        assert_eq!(classes.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["motorway", "path"]);
        assert_eq!(classes[0].1.stroke, rustgis_engine::map::Rgba::rgb(0xF0, 0xA8, 0x3C));
        assert!(l.stroke_levels);
    }

    /// Graduated clicked again before Unique Values is applied leaves the layer as it was (#5536).
    #[test]
    fn graduated_after_an_unapplied_unique_keeps_its_classes() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        let id = layer(&app, "Countries");
        app.session.active_layer = Some(id);
        app.run("layer.symbology", json!({"layer": id, "type": "graduated", "field": "pop_est", "classes": 7})).unwrap();
        let before = app.session.map().layer(id).unwrap().renderer.clone();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(400.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                crate::theme::install_fonts(ui.ctx(), &[], None);
                symbology(app, ui, &Tokens::light());
            },
            app,
        );
        h.run_steps(3);
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Unique Values").click();
        h.run_steps(3);
        assert!(h.state().ui.symbology_pending.is_some());
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Graduated Colors").click();
        h.run_steps(3);
        assert!(h.state().ui.symbology_pending.is_none());
        assert_eq!(h.state().session.map().layer(id).unwrap().renderer, before);
    }

    /// Returning to the layer's current type while Unique Values is pending also clears any
    /// failed-switch retry error and field picker, leaving the renderer and undo stack unchanged.
    #[test]
    fn returning_to_applied_type_clears_failed_switch_retry() {
        use egui_kittest::kittest::Queryable;
        let mut h = symbology_retry_harness();
        let id = layer(h.state(), "retry");
        let before = h.state().session.map().layer(id).unwrap().renderer.clone();
        let undo = h.state().session.undo_depth();
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Unique Values").click();
        h.run_steps(3);
        assert!(h.state().ui.symbology_pending.is_some());
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Graduated Colors").click();
        h.run_steps(3);
        assert!(pending_symbology(h.state(), &h.ctx).is_some());
        assert!(h.query_all_by_label("'a_empty' has no numeric values").next().is_some());
        assert!(h.query_all_by_label("Choose a field to apply this renderer:").next().is_some());
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Single Symbol").click();
        h.run_steps(3);
        assert!(h.state().ui.symbology_pending.is_none());
        assert!(pending_symbology(h.state(), &h.ctx).is_none());
        assert_eq!(h.state().session.map().layer(id).unwrap().renderer, before);
        assert_eq!(h.state().session.undo_depth(), undo);
        assert!(h.query_all_by_label("Choose a field to apply this renderer:").next().is_none());
    }

    /// A size field with no usable automatic range still exposes bounds and can be applied,
    /// without changing the layer until Apply is clicked.
    #[test]
    fn size_fields_with_constant_or_missing_values_can_be_configured() {
        use egui_kittest::kittest::Queryable;
        for value in [rustgis_engine::data::Value::Float(5.0), rustgis_engine::data::Value::Null] {
            let mut app = RustGisApp::with_sample();
            let id = layer(&app, "Cities");
            app.run("layer.symbology", json!({"layer": id, "type": "unique", "field": "name"})).unwrap();
            let l = app.session.map_mut().layer_mut(id).unwrap();
            let field = l.dataset.field_index("pop_max").unwrap();
            l.dataset.features.edit_rows(|rows| {
                for feature in rows.iter_mut() {
                    feature.attrs[field] = value.clone();
                }
            });
            let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 400.0)).with_max_steps(64).build_ui_state(
                move |ui, app: &mut RustGisApp| {
                    let l = app.session.map().layer(id).unwrap().clone();
                    size_by_rows(app, ui, &l, &Tokens::light());
                },
                app,
            );
            h.run_steps(3);
            h.query_all_by_role(egui::accesskit::Role::ComboBox).find(|n| n.value().as_deref() == Some("None")).unwrap().click();
            h.run_steps(3);
            h.get_by_label("pop_max").click();
            let pending_id = egui::Id::unique(("size_by_pending", h.state().session.map().layer(id).unwrap().instance_id()));
            let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                h.step();
                if h.ctx.data(|d| d.get_temp::<SizeByDraft>(pending_id)).is_some_and(|d| d.scan.is_none()) {
                    break;
                }
                assert!(std::time::Instant::now() < end, "size-by range scan never finished");
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: background size-by range scan lands asynchronously
            }
            h.run_steps(2);
            let bounds: Vec<_> = h.query_all_by_label("Values").filter_map(|n| n.value()).collect();
            assert_eq!(bounds, ["0.0", "100.0"]);
            assert!(h.state().session.map().layer(id).unwrap().size_by.is_none());
            h.get_by_label("Apply").click();
            h.run_steps(3);
            let by = h.state().session.map().layer(id).unwrap().size_by.as_ref().unwrap();
            assert_eq!((by.field.as_str(), by.min, by.max), ("pop_max", 0.0, 100.0));
        }
    }

    fn symbology_retry_harness() -> egui_kittest::Harness<'static, RustGisApp> {
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        app.run(
            "layer.addDataText",
            json!({
                "fileName": "retry.geojson",
                "text": r#"{"type":"FeatureCollection","features":[
                    {"type":"Feature","properties":{"a_empty":null,"b_empty":null,"c_valid":10},"geometry":{"type":"Point","coordinates":[14,47]}},
                    {"type":"Feature","properties":{"a_empty":null,"b_empty":null,"c_valid":20},"geometry":{"type":"Point","coordinates":[15,48]}},
                    {"type":"Feature","properties":{"a_empty":100,"b_empty":200,"c_valid":30},"geometry":{"type":"Point","coordinates":[16,49]}}
                ]}"#
            }),
        )
        .unwrap();
        app.run("layer.definitionQuery", json!({"where": "c_valid < 30"})).unwrap();
        app.ui.open_right(RightPane::Symbology);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(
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

    /// The Symbology pane's Classes choice (#3586): how many values of a field become Unique
    /// Values classes, kept when the field changes, and back to the default.
    #[test]
    fn the_classes_choice_sets_how_many_values_become_classes() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        // 300 values in two fields, each on its own point.
        let features: Vec<Value> = (0..300)
            .map(|i| {
                json!({"type": "Feature", "properties": {"n": i, "code": format!("c{i:03}"), "few": i % 50, "s64": i % 64},
                    "geometry": {"type": "Point", "coordinates": [f64::from(i) * 0.01, 0.0]}})
            })
            .collect();
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        let text = json!({"type": "FeatureCollection", "features": features}).to_string();
        app.run("layer.addDataText", json!({"fileName": "many.geojson", "text": text})).unwrap();
        app.run("layer.symbology", json!({"type": "unique", "field": "n"})).unwrap();
        let id = app.session.active_layer.unwrap();
        let classes = |app: &RustGisApp| match &app.session.map().layer(id).unwrap().renderer {
            Renderer::Unique { classes, field, .. } => (field.clone(), classes.len()),
            r => panic!("{r:?}"),
        };
        assert_eq!(classes(&app), ("n".to_string(), MAX_UNIQUE));
        app.ui.open_right(RightPane::Symbology);
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 900.0)).with_max_steps(16).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                egui::ScrollArea::vertical().show(ui, |ui| symbology(app, ui, &Tokens::light()));
            },
            app,
        );
        h.run_steps(3);
        let choice =
            |h: &egui_kittest::Harness<'_, RustGisApp>| h.query_by_role_and_label(Role::ComboBox, "Classes").and_then(|n| n.value());
        assert_eq!(choice(&h).as_deref(), Some("64"));
        // 1000 chosen on a field of 50 values, then undone back to 64 classes of n, then that
        // field again by default: the box says the default it was classed with, not the 1000
        // that made 50 classes before.
        let pick_field = |h: &mut egui_kittest::Harness<'_, RustGisApp>, from: &str, to: &str| {
            h.query_all_by_role(Role::ComboBox).find(|n| n.value().as_deref() == Some(from)).unwrap().click();
            h.run_steps(3);
            h.get_by_label(to).click();
            h.run_steps(3);
        };
        pick_field(&mut h, "n", "few");
        h.get_by_role_and_label(Role::ComboBox, "Classes").click();
        h.run_steps(3);
        h.get_by_label("1000").click();
        h.run_steps(3);
        assert_eq!((classes(h.state()), choice(&h)), (("few".to_string(), 50), Some("1000".to_string())));
        while classes(h.state()) != ("n".to_string(), MAX_UNIQUE) {
            h.state_mut().run("edit.undo", json!({})).unwrap();
        }
        h.run_steps(3);
        assert_eq!(choice(&h).as_deref(), Some("64"));
        pick_field(&mut h, "n", "few");
        assert_eq!(classes(h.state()), ("few".to_string(), 50));
        assert_eq!(choice(&h).as_deref(), Some("64"), "classed by default, not with the 1000 undone");
        pick_field(&mut h, "few", "n");
        assert_eq!(classes(h.state()), ("n".to_string(), MAX_UNIQUE));
        // 1000 chosen on n, then a field of 64 values classed with it, both undone: n has its 64
        // default classes, as many as that field's but not the same ones, and the box says 64.
        h.get_by_role_and_label(Role::ComboBox, "Classes").click();
        h.run_steps(3);
        h.get_by_label("1000").click();
        h.run_steps(3);
        pick_field(&mut h, "n", "s64");
        assert_eq!((classes(h.state()), choice(&h)), (("s64".to_string(), 64), Some("1000".to_string())));
        while classes(h.state()) != ("n".to_string(), MAX_UNIQUE) {
            h.state_mut().run("edit.undo", json!({})).unwrap();
        }
        h.run_steps(3);
        assert_eq!(choice(&h).as_deref(), Some("64"), "n's own classes, not s64's");
        // 512 keeps all 300.
        h.get_by_role_and_label(Role::ComboBox, "Classes").click();
        h.run_steps(3);
        h.get_by_label("512").click();
        h.run_steps(3);
        assert_eq!(classes(h.state()), ("n".to_string(), 300));
        assert_eq!(choice(&h).as_deref(), Some("512"));
        // The number chosen shows, not only the smallest that keeps the classes.
        h.get_by_role_and_label(Role::ComboBox, "Classes").click();
        h.run_steps(3);
        h.get_by_label("1000").click();
        h.run_steps(3);
        assert_eq!(classes(h.state()), ("n".to_string(), 300));
        assert_eq!(choice(&h).as_deref(), Some("1000"));
        // The same classes in another order (moved with ▲ and ▼) keep it.
        h.state_mut().run("layer.orderClasses", json!({"values": ["299", "0"]})).unwrap();
        h.run_steps(3);
        assert_eq!(classes(h.state()), ("n".to_string(), 300));
        assert_eq!(choice(&h).as_deref(), Some("1000"), "moved classes are the same classes");
        h.state_mut().run("layer.orderClasses", json!({"by": "name"})).unwrap();
        h.run_steps(3);
        // Undone to 64 classes, the box follows the layer, and a new field takes the default.
        // (Choosing 1000 kept the same classes: it may leave no step of its own.)
        while classes(h.state()).1 != MAX_UNIQUE {
            h.state_mut().run("edit.undo", json!({})).unwrap();
        }
        h.run_steps(3);
        assert_eq!(classes(h.state()), ("n".to_string(), MAX_UNIQUE));
        assert_eq!(choice(&h).as_deref(), Some("64"));
        while classes(h.state()).1 != 300 {
            h.state_mut().run("edit.redo", json!({})).unwrap();
        }
        h.run_steps(3);
        // Redone, the layer has the classes the 1000 made again.
        assert_eq!(classes(h.state()), ("n".to_string(), 300));
        assert_eq!(choice(&h).as_deref(), Some("1000"));
        // Another field keeps as many as chosen, one with fewer values too, and the next after it.
        h.query_all_by_role(Role::ComboBox).find(|n| n.value().as_deref() == Some("n")).unwrap().click();
        h.run_steps(3);
        h.get_by_label("few").click();
        h.run_steps(3);
        assert_eq!(classes(h.state()), ("few".to_string(), 50));
        assert_eq!(choice(&h).as_deref(), Some("1000"));
        h.query_all_by_role(Role::ComboBox).find(|n| n.value().as_deref() == Some("few")).unwrap().click();
        h.run_steps(3);
        h.get_by_label("code").click();
        h.run_steps(3);
        assert_eq!(classes(h.state()), ("code".to_string(), 300));
        assert_eq!(choice(&h).as_deref(), Some("1000"));
        // Back to the default: the first 64, and the rest said.
        let mark = h.state().session.notice_mark();
        h.get_by_role_and_label(Role::ComboBox, "Classes").click();
        h.run_steps(3);
        h.get_by_label("64").click();
        h.run_steps(3);
        assert_eq!(classes(h.state()), ("code".to_string(), MAX_UNIQUE));
        let said: Vec<String> = h.state().session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        assert!(said.iter().any(|t| t.contains("past the first 64 values of code")), "{said:?}");
        assert_eq!(choice(&h).as_deref(), Some("64"));
    }

    /// A style imported with more classes than the pane can create still lets its Method choice
    /// reclassify the layer, at the same upper bound as the adjacent Classes control.
    #[test]
    fn the_graduated_method_choice_bounds_an_imported_class_count() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;

        let mut app = RustGisApp::with_sample();
        let id = layer(&app, "Countries");
        app.session.active_layer = Some(id);
        app.run("layer.symbology", json!({"layer": id, "type": "graduated", "field": "pop_est", "method": "equalInterval", "classes": 12}))
            .unwrap();
        let Renderer::Graduated { breaks, symbols, classes, .. } = &mut app.session.map_mut().layer_mut(id).unwrap().renderer else {
            panic!("graduated renderer expected");
        };
        // An imported style that remembers 20 classes over 11 bounds: Manual keeps the 11.
        breaks.remove(1);
        symbols.remove(1);
        *classes = 20;
        assert_eq!(breaks.len(), 11);
        let kept = breaks.clone();
        assert_eq!(graduated_pane_class_count(&app.session.map().layer(id).unwrap().renderer), 12);
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 900.0)).with_max_steps(16).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                symbology(app, ui, &Tokens::light());
            },
            app,
        );
        h.run_steps(3);
        let mark = h.state().session.notice_mark();
        h.get_by_role_and_label(Role::ComboBox, "Method").click();
        h.run_steps(3);
        h.get_by_label("Manual").click();
        h.run_steps(3);
        let renderer = &h.state().session.map().layer(id).unwrap().renderer;
        assert!(matches!(renderer, Renderer::Graduated { method: ClassMethod::Manual, breaks, .. } if *breaks == kept), "{renderer:?}");
        let notices = h.state().session.notices_since(mark);
        assert!(notices.is_empty(), "{notices:?}");

        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.run_steps(3);
        let renderer = &h.state().session.map().layer(id).unwrap().renderer;
        assert!(matches!(renderer, Renderer::Graduated { method: ClassMethod::EqualInterval, .. }), "{renderer:?}");
        assert_eq!(renderer.classes_asked(), 20);

        let mark = h.state().session.notice_mark();
        h.get_by_role_and_label(Role::ComboBox, "Method").click();
        h.run_steps(3);
        h.get_by_label("Quantile").click();
        h.run_steps(3);
        let renderer = &h.state().session.map().layer(id).unwrap().renderer;
        assert!(matches!(renderer, Renderer::Graduated { method: ClassMethod::Quantile, .. }), "{renderer:?}");
        assert_eq!(renderer.classes_asked(), 12);
        let notices = h.state().session.notices_since(mark);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(notices[0].text, "Countries: its style's 20 classes were asked for as 12, the most Graduated Colors takes");

        let mark = h.state().session.notice_mark();
        h.get_by_role_and_label(Role::ComboBox, "Method").click();
        h.run_steps(3);
        h.get_by_label("Equal Interval").click();
        h.run_steps(3);
        assert!(h.state().session.notices_since(mark).is_empty());
    }

    #[test]
    fn graduated_normalization_picker_sets_and_clears_the_divisor() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        let id = layer(&app, "Countries");
        app.session.active_layer = Some(id);
        app.run("layer.symbology", json!({"type":"graduated","field":"gdp_md","method":"quantile","classes":7})).unwrap();
        app.reads_off_frame = true;
        app.ui.open_right(RightPane::Symbology);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        for (choice, by, heading) in [("pop_est", Some("pop_est"), "gdp_md / pop_est"), ("None", None, "gdp_md")] {
            h.get_by_role_and_label(Role::ComboBox, "Normalization").click();
            h.run_steps(3);
            h.get_by_label(choice).click();
            h.run_steps(3);
            let start = std::time::Instant::now();
            while crate::readjob::busy(h.state()) {
                assert!(start.elapsed().as_secs() < 60, "normalized classes did not land");
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: wait for the classification worker
                h.run_steps(1);
            }
            h.run_steps(2);
            let r = &h.state().session.map().layer(id).unwrap().renderer;
            assert_eq!(r.normalization(), by);
            assert_eq!(classed_by(r), heading);
            assert_eq!(r.classes_asked(), 7);
            assert!(matches!(r, Renderer::Graduated { method: ClassMethod::Quantile, .. }));
        }
    }

    /// Another Field keeps the Method and Classes chosen, except Manual, whose bounds are the old
    /// field's.
    #[test]
    fn another_graduated_field_keeps_the_method_and_classes() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;

        for (method, expected) in [("quantile", (ClassMethod::Quantile, 7)), ("manual", (ClassMethod::NaturalBreaks, 5))] {
            let mut app = RustGisApp::with_sample();
            let id = layer(&app, "Countries");
            app.session.active_layer = Some(id);
            app.run("layer.symbology", json!({"type": "graduated", "field": "pop_est", "method": "quantile", "classes": 7})).unwrap();
            app.run("layer.symbology", json!({"type": "graduated", "field": "pop_est", "method": method, "classes": 7})).unwrap();
            let mut fonts = false;
            let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 900.0)).with_max_steps(16).build_ui_state(
                move |ui, app: &mut RustGisApp| {
                    if !fonts {
                        crate::theme::install_fonts(ui.ctx(), &[], None);
                        fonts = true;
                        return;
                    }
                    symbology(app, ui, &Tokens::light());
                },
                app,
            );
            h.run_steps(3);
            let mark = h.state().session.notice_mark();
            h.get_by_role_and_label(Role::ComboBox, "Field").click();
            h.run_steps(3);
            h.get_by_label("gdp_md").click();
            h.run_steps(3);
            let renderer = &h.state().session.map().layer(id).unwrap().renderer;
            let Renderer::Graduated { field, method: now, .. } = renderer else { panic!("{renderer:?}") };
            assert_eq!((field.as_str(), *now, renderer.classes_asked()), ("gdp_md", expected.0, expected.1), "{method}");
            assert!(h.state().session.notices_since(mark).is_empty(), "{method}");
        }

        // An imported style remembering more than 12 classes caps at 12 and says so when switching field.
        let mut app = RustGisApp::with_sample();
        let id = layer(&app, "Countries");
        app.session.active_layer = Some(id);
        app.run("layer.symbology", json!({"type": "graduated", "field": "pop_est", "method": "quantile", "classes": 12})).unwrap();
        let Renderer::Graduated { classes, .. } = &mut app.session.map_mut().layer_mut(id).unwrap().renderer else {
            panic!("graduated renderer expected");
        };
        *classes = 20;
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 900.0)).with_max_steps(16).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                symbology(app, ui, &Tokens::light());
            },
            app,
        );
        h.run_steps(3);
        let mark = h.state().session.notice_mark();
        h.get_by_role_and_label(Role::ComboBox, "Field").click();
        h.run_steps(3);
        h.get_by_label("gdp_md").click();
        h.run_steps(3);
        let renderer = &h.state().session.map().layer(id).unwrap().renderer;
        let Renderer::Graduated { field, method: now, .. } = renderer else { panic!("{renderer:?}") };
        assert_eq!((field.as_str(), *now, renderer.classes_asked()), ("gdp_md", ClassMethod::Quantile, 12));
        let notices = h.state().session.notices_since(mark);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert_eq!(notices[0].text, "Countries: its style's 20 classes were asked for as 12, the most Graduated Colors takes");
    }

    /// The classes' fingerprint is worked out again only when the session's revision moves on,
    /// not on every frame (#3586 review).
    #[test]
    fn the_classes_fingerprint_is_worked_out_once_a_revision() {
        let mut app = RustGisApp::with_sample();
        app.run("layer.symbology", json!({"layer": "Countries", "type": "unique", "field": "name"})).unwrap();
        let layer = app.session.map().layer_by_name("Countries").unwrap().clone();
        let mut other = layer.clone();
        if let Renderer::Unique { classes, .. } = &mut other.renderer {
            classes.truncate(3);
        }
        assert_ne!(classes_fingerprint(&layer.renderer), classes_fingerprint(&other.renderer));
        let mut seen = Vec::new();
        egui::__run_test_ui(|ui| {
            seen.push(classes_fingerprint_cached(ui, 7, &layer));
            // Other classes at the same revision: the one worked out before.
            seen.push(classes_fingerprint_cached(ui, 7, &other));
            // A new revision: worked out again.
            seen.push(classes_fingerprint_cached(ui, 8, &other));
        });
        assert_eq!(
            seen,
            [classes_fingerprint(&layer.renderer), classes_fingerprint(&layer.renderer), classes_fingerprint(&other.renderer)]
        );
    }

    /// The choice shown is the smallest that keeps a layer's classes.
    #[test]
    fn the_classes_choice_shows_the_smallest_that_keeps_the_classes() {
        let shown: Vec<usize> = [0, 3, 64, 65, 128, 129, 600, 1000, 4096].into_iter().map(max_classes_shown).collect();
        assert_eq!(shown, [64, 64, 64, 128, 128, 256, 1000, 1000, 1000]);
    }

    /// Unique Values class by the expression typed under the field; clearing it goes back to a field.
    #[test]
    fn unique_values_are_classed_by_the_expression_typed() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut h = symbology_retry_harness();
        let id = layer(h.state(), "retry");
        h.state_mut().run("layer.symbology", json!({"type": "unique", "field": "c_valid"})).unwrap();
        h.run_steps(3);
        let steps = h.state().session.undo_depth();
        let enter = |h: &mut egui_kittest::Harness<'static, RustGisApp>, text: &str| {
            h.get_by_role_and_label(Role::TextInput, "Expression").focus();
            h.run();
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.get_by_role_and_label(Role::TextInput, "Expression").type_text(text);
            h.run();
            h.key_press(egui::Key::Enter);
            h.run_steps(3);
        };
        let renderer = |h: &egui_kittest::Harness<'static, RustGisApp>| h.state().session.map().layer(id).unwrap().renderer.clone();
        enter(&mut h, "(c_valid > 1");
        h.get_by_label("Invalid: The expression is missing a closing parenthesis.");
        assert_eq!((renderer(&h).expression(), h.state().session.undo_depth()), (None, steps));
        h.get_by_label("Technical details").click();
        h.run();
        h.get_by_label("Copy diagnostics").click();
        let original =
            rustgis_engine::data::query::parse_fields_with_diagnostics("(c_valid > 1", &h.state().session.map().layer(id).unwrap().dataset)
                .unwrap_err();
        let copied = (0..8).any(|_| {
            h.step();
            h.output()
                .platform_output
                .commands
                .iter()
                .any(|command| matches!(command, egui::OutputCommand::CopyText(text) if text == &original))
        });
        assert!(copied, "Copy diagnostics retains the complete parser result");
        enter(&mut h, "nosuch + 1");
        assert!(h.query_by_label_contains("Invalid:").is_some(), "says why");
        assert_eq!((renderer(&h).expression(), h.state().session.undo_depth()), (None, steps), "not applied");
        h.get_by_role_and_label(Role::TextInput, "Expression").focus();
        h.run();
        h.key_press(egui::Key::Escape);
        h.run();
        enter(&mut h, "if(c_valid > 15, 'high', 'low')");
        let Renderer::Unique { classes, expression, .. } = renderer(&h) else { panic!() };
        assert_eq!(expression.as_deref(), Some("if(c_valid > 15, 'high', 'low')"));
        assert_eq!(classes.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["high", "low"], "the rows the query keeps");
        assert_eq!(h.state().session.undo_depth(), steps + 1);
        assert!(h.query_all_by_role(Role::ComboBox).any(|n| n.value().as_deref() == Some("(expression)")));
    }

    /// The Heading box under the Expression box (#2549) sets what heads the classes in the Layers
    /// pane, each change one undo step that leaves the classes alone; Escape drops what was typed,
    /// and clearing it removes the heading.
    #[test]
    fn the_heading_box_heads_the_classes_and_leaves_them_as_they_are() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut h = symbology_retry_harness();
        let id = layer(h.state(), "retry");
        h.state_mut().run("layer.symbology", json!({"type": "unique", "expression": "if(c_valid > 15, 'high', 'low')"})).unwrap();
        // A class the rows don't give, as an expression reading the map's scale can have.
        if let Some(l) = h.state_mut().session.map_mut().layer_mut(id)
            && let Renderer::Unique { classes, .. } = &mut l.renderer
        {
            let symbol = classes[0].1;
            classes.push(("near".into(), symbol));
        }
        h.run_steps(3);
        let renderer = |h: &egui_kittest::Harness<'static, RustGisApp>| h.state().session.map().layer(id).unwrap().renderer.clone();
        let (before, steps) = (renderer(&h), h.state().session.undo_depth());
        let write = |h: &mut egui_kittest::Harness<'static, RustGisApp>, text: &str| {
            h.get_by_role_and_label(Role::TextInput, "Heading").focus();
            h.run();
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.key_press(egui::Key::Backspace);
            h.run();
            if !text.is_empty() {
                h.get_by_role_and_label(Role::TextInput, "Heading").type_text(text);
                h.run();
            }
        };
        let enter = |h: &mut egui_kittest::Harness<'static, RustGisApp>, text: &str, key: egui::Key| {
            write(h, text);
            h.key_press(key);
            h.run_steps(3);
        };
        let press = |h: &mut egui_kittest::Harness<'static, RustGisApp>, pos: egui::Pos2| {
            for pressed in [true, false] {
                h.event(egui::Event::PointerMoved(pos));
                h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
                h.run_steps(2);
            }
            h.run_steps(3);
        };
        let top = |h: &egui_kittest::Harness<'static, RustGisApp>, label| h.get_by_role_and_label(Role::TextInput, label).rect().min.y;
        assert!(top(&h, "Heading") > top(&h, "Expression"));
        enter(&mut h, "Dropped", egui::Key::Escape);
        assert_eq!((renderer(&h), h.state().session.undo_depth()), (before.clone(), steps), "Escape");
        enter(&mut h, "Height", egui::Key::Enter);
        assert_eq!((renderer(&h).heading(), h.state().session.undo_depth()), (Some("Height"), steps + 1));
        assert!(h.query_by_role_and_label(Role::Label, "Height").is_some(), "in the Layers pane");
        enter(&mut h, "Height", egui::Key::Enter);
        assert_eq!(h.state().session.undo_depth(), steps + 1, "typed again as it was");
        enter(&mut h, "", egui::Key::Enter);
        assert_eq!((renderer(&h), h.state().session.undo_depth()), (before, steps + 2), "cleared");
        // Leaving for a box drawn before it applies it too.
        write(&mut h, "By height");
        h.get_by_role_and_label(Role::TextInput, "Expression").focus();
        h.run_steps(4);
        assert_eq!((renderer(&h).heading(), h.state().session.undo_depth()), (Some("By height"), steps + 3));
        // So does a press elsewhere in the pane, and one on another layer, for the layer it was typed for.
        write(&mut h, "Sizes");
        let beside = h.get_by_role_and_label(Role::TextInput, "Heading").rect().left_center() - vec2(12.0, 0.0);
        press(&mut h, beside);
        assert_eq!((renderer(&h).heading(), h.state().session.undo_depth()), (Some("Sizes"), steps + 4));
        let text = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"k":"a"},"geometry":{"type":"Point","coordinates":[14,47]}}]}"#;
        h.state_mut().run("layer.addDataText", json!({"fileName": "second.geojson", "text": text})).unwrap();
        h.state_mut().run("layer.symbology", json!({"layer": "second", "type": "unique", "field": "k"})).unwrap();
        h.state_mut().run("layer.select", json!({"layer": "retry"})).unwrap();
        h.run_steps(4);
        let steps = h.state().session.undo_depth();
        write(&mut h, "Heights");
        let row = h.query_all_by_label("second").map(|n| n.rect()).find(|r| r.max.x < 400.0).unwrap().center();
        press(&mut h, row);
        let second = layer(h.state(), "second");
        assert_eq!(h.state().session.selected_layers(), [second], "the press picked the other layer");
        assert_eq!((renderer(&h).heading(), h.state().session.undo_depth()), (Some("Heights"), steps + 1));
        assert_eq!(h.state().session.map().layer(second).unwrap().renderer.heading(), None);
    }

    /// Choosing Unique Values shows its Expression box at once, under the field still to apply
    /// (#2784): an expression typed there classes by it in one step, and the field choice goes; a
    /// blank box or one that doesn't read applies nothing and leaves the choice open.
    #[test]
    fn unique_values_offer_their_expression_before_a_field_is_applied() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut h = symbology_retry_harness();
        let id = layer(h.state(), "retry");
        let steps = h.state().session.undo_depth();
        h.get_by_role_and_label(Role::Button, "Unique Values").click();
        h.run_steps(3);
        assert!(h.state().ui.symbology_pending.is_some(), "the field still to apply");
        let enter = |h: &mut egui_kittest::Harness<'static, RustGisApp>, text: &str| {
            h.get_by_role_and_label(Role::TextInput, "Expression").focus();
            h.run();
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            if !text.is_empty() {
                h.get_by_role_and_label(Role::TextInput, "Expression").type_text(text);
                h.run();
            }
            h.key_press(egui::Key::Enter);
            h.run_steps(3);
        };
        let unique = |h: &egui_kittest::Harness<'static, RustGisApp>| {
            matches!(h.state().session.map().layer(id).unwrap().renderer, Renderer::Unique { .. })
        };
        let open = |h: &egui_kittest::Harness<'static, RustGisApp>| {
            (unique(h), h.state().session.undo_depth(), h.state().ui.symbology_pending.is_some())
        };
        enter(&mut h, "");
        assert_eq!(open(&h), (false, steps, true), "blank");
        enter(&mut h, "nosuch + 1");
        assert!(h.query_by_label_contains("Invalid:").is_some(), "says why");
        assert_eq!(open(&h), (false, steps, true), "doesn't read");
        h.get_by_role_and_label(Role::TextInput, "Expression").focus();
        h.run();
        h.key_press(egui::Key::Escape);
        h.run();
        enter(&mut h, "if(c_valid > 15, 'high', 'low')");
        let Renderer::Unique { expression, .. } = h.state().session.map().layer(id).unwrap().renderer.clone() else { panic!() };
        assert_eq!(expression.as_deref(), Some("if(c_valid > 15, 'high', 'low')"));
        assert_eq!((h.state().session.undo_depth(), h.state().ui.symbology_pending.is_some()), (steps + 1, false));
        assert!(h.query_all_by_role(Role::ComboBox).any(|n| n.value().as_deref() == Some("(expression)")));
        // Undone, the renderer before comes back, without the field choice.
        h.state_mut().run("edit.undo", json!(null)).unwrap();
        h.run_steps(3);
        assert_eq!(open(&h), (false, steps, false), "undone");
    }

    /// A By Expression box (symbols, Unique Values, labels) offers the fields as it's typed (#1240):
    /// a word still being chosen isn't said to be invalid, a click in the list writes the field and
    /// keeps the focus, so nothing half typed is applied, and leaving the box applies what's
    /// written.
    #[test]
    fn an_expression_box_completes_before_it_applies() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::{Dataset, Field, FieldType};
        let ds = Dataset::new("t", GeometryType::Polygon, vec![Field::new("pop_est", FieldType::Integer)]);
        let id = egui::Id::unique("expression_box_test");
        let mut h = egui_kittest::Harness::builder().with_size(vec2(480.0, 360.0)).allow_missing_glyphs().build_ui_state(
            move |ui, applied: &mut Vec<String>| {
                let t = Tokens::get(ui.ctx());
                if let Some(text) = expression_box(ui, id, "Size", None, &ds, &t) {
                    applied.push(text);
                }
                // Somewhere else to click.
                let _ = ui.button("Elsewhere");
            },
            Vec::new(),
        );
        h.run();
        h.ctx.memory_mut(|m| m.request_focus(id));
        h.run();
        h.event(egui::Event::Text("pop_".into()));
        h.run();
        assert!(h.query_by_label_contains("Invalid:").is_none(), "a word being chosen isn't an error yet");
        let at = h.get_by_role_and_label(Role::Button, "pop_est").rect().center();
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
        assert!(h.ctx.memory(|m| m.has_focus(id)), "the box keeps the focus");
        assert!(h.state().is_empty(), "nothing applied while the field is picked");
        h.event(egui::Event::Text(" / 1000".into()));
        h.run();
        h.get_by_label("Elsewhere").click();
        h.run();
        assert_eq!(h.state(), &["pop_est / 1000".to_string()], "applied on leaving the box");
    }

    /// A different populated field fixes classification without changing the query or styling on failure.
    #[test]
    fn failed_symbology_switch_retries_another_numeric_field() {
        use egui_kittest::kittest::Queryable;
        let mut h = symbology_retry_harness();
        let id = layer(h.state(), "retry");
        let before = h.state().session.map().layer(id).unwrap().renderer.clone();
        let undo = h.state().session.undo_depth();
        h.get_by_label("Graduated Colors").click();
        h.run_steps(3);
        assert_eq!(h.state().session.map().layer(id).unwrap().renderer, before);
        assert_eq!(h.state().session.undo_depth(), undo);
        assert!(h.query_all_by_label("'a_empty' has no numeric values").next().is_some());

        for field in ["b_empty", "c_valid"] {
            h.query_all_by_role(egui::accesskit::Role::ComboBox).find(|n| n.value().as_deref() == Some("Select a field")).unwrap().click();
            h.run_steps(3);
            h.get_by_label(field).click();
            h.run_steps(3);
            if field == "b_empty" {
                assert_eq!(h.state().session.map().layer(id).unwrap().renderer, before);
                assert_eq!(h.state().session.undo_depth(), undo);
                assert!(h.query_all_by_label("'b_empty' has no numeric values").next().is_some());
            }
        }
        let Renderer::Graduated { field, breaks, .. } = &h.state().session.map().layer(id).unwrap().renderer else {
            panic!("the populated field must apply Graduated Colors");
        };
        assert_eq!(field, "c_valid");
        assert_eq!(breaks.last(), Some(&20.0), "only the rows kept by the query are classified");
        assert_eq!(h.state().session.undo_depth(), undo + 1);
        assert!(h.query_all_by_label("Choose a field to apply this renderer:").next().is_none());
    }

    /// Manual classes on a layer read in place end in an open class (#2497): it has no bound to
    /// edit, and Split the widest class halves only a class with two bounds.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_open_manual_class_has_no_bound_to_edit_or_split() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V, raster::Crs, source::gpkg};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("buildings.gpkg");
        let mut data = Dataset::new("buildings", GeometryType::Point, vec![Field::new("height", FieldType::Double)]);
        for h in [2.0, 12.0, 40.0] {
            data.push(Some(Geometry::Point(Coord::new(h, 0.0))), vec![V::Float(h)]);
        }
        gpkg::write_in(&data, &path, Crs::LonLat).unwrap();
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        let id = app.run("layer.addData", json!({"path": &path, "stream": true})).unwrap()["layer"].as_u64().unwrap() as u32;
        app.run("layer.symbology", json!({"type": "graduated", "field": "height", "breaks": [4, 25]})).unwrap();
        app.ui.open_right(RightPane::Symbology);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        let breaks = |h: &egui_kittest::Harness<'_, RustGisApp>| match &h.state().session.map().layer(id).unwrap().renderer {
            Renderer::Graduated { breaks, .. } => breaks.clone(),
            r => panic!("{r:?}"),
        };
        assert_eq!(breaks(&h), [4.0, 25.0, OPEN_ABOVE]);
        for shown in ["Class 1 up to", "Class 2 up to", "Class 3 more than 25"] {
            assert!(h.query_by_label(shown).is_some(), "no {shown}");
        }
        assert!(h.query_by_label("Class 3 up to").is_none(), "the open class has a bound to edit");
        h.get_by_label("Split the widest class").click();
        h.run_steps(3);
        assert_eq!(breaks(&h), [4.0, 14.5, 25.0, OPEN_ABOVE]);
    }

    /// The panes name open classes through the catalog; closed classes and other renderers keep
    /// the renderer's labels.
    #[test]
    fn open_classes_are_named_in_the_interface_language() {
        use rustgis_engine::data::{Dataset, Field, FieldType};
        let g = GeometryType::Polygon;
        let d = Dataset::new("t", g, vec![Field::new("height", FieldType::Double)]);
        let r = Renderer::graduated_manual_open(&d, "height", &[4.0, 25.0], Ramp::Ember, Symbol::default_for(g, 0)).unwrap();
        let labels = |rows: Vec<LegendEntry>| rows.into_iter().map(|e| e.label).collect::<Vec<_>>();
        let up_to = crate::i18n::fmt("up to {bound}", &[("bound", "4")]);
        let more_than = crate::i18n::fmt("more than {bound}", &[("bound", "25")]);
        let want = [up_to.as_str(), "4 – 25", more_than.as_str()];
        assert_eq!(labels(interface_legend(&r, r.legend())), want);
        let strokes: Vec<String> = stroke_classes(&r).into_iter().map(|(_, label, _)| label).collect();
        assert_eq!(strokes, want);
        // A class named by hand like an open class keeps its name, and so does the open class.
        let mut named = r.clone();
        named.set_class_style(&ClassRef::Index(1), &ClassStyle { label: Some("up to 4".into()), ..Default::default() }, g).unwrap();
        assert_eq!(labels(interface_legend(&named, named.legend())), ["up to 4", "up to 4", more_than.as_str()]);
        // Another renderer's row named like an open class is left alone.
        let row = LegendEntry::plain("up to 4".into(), Symbol::default_for(g, 0));
        assert_eq!(labels(interface_legend(&Renderer::Single(Symbol::default_for(g, 0)), vec![row])), ["up to 4"]);
    }

    /// No numeric candidates means an explanation, not an empty field selector.
    #[test]
    fn failed_symbology_without_numeric_fields_has_no_empty_picker() {
        use egui_kittest::kittest::Queryable;
        let mut h = symbology_retry_harness();
        h.state_mut()
            .run(
                "layer.addDataText",
                json!({
                    "fileName": "text-only.geojson",
                    "text": r#"{"type":"Feature","properties":{"name":"Liezen"},"geometry":{"type":"Point","coordinates":[14,47]}}"#
                }),
            )
            .unwrap();
        h.run_steps(3);
        h.get_by_label("Graduated Colors").click();
        h.run_steps(3);
        assert!(h.query_all_by_label("no numeric field is available for this symbology").next().is_some());
        assert!(
            h.query_all_by_role(egui::accesskit::Role::ComboBox).all(|n| n.value().as_deref() != Some("Select a field")),
            "an empty picker cannot help choose a numeric field"
        );
        let id = layer(h.state(), "text-only");
        assert!(matches!(h.state().session.map().layer(id).unwrap().renderer, Renderer::Single(_)));
    }

    /// A failed switch is not offered again after the pane closes, or after a layer or map round
    /// trip back to the same layer id.
    #[test]
    fn pending_symbology_ends_with_the_pane_or_its_layer() {
        use egui_kittest::kittest::Queryable;
        let mut h = symbology_retry_harness();
        let map = h.state().session.map().name.clone();
        let id = layer(h.state(), "retry");
        h.state_mut()
            .run("layer.addDataText", json!({"fileName": "other.csv", "text": "x,y,name\n1,2,Other\n", "x": "x", "y": "y"}))
            .unwrap();
        let other = layer(h.state(), "other");
        h.state_mut().run("map.new", json!({"name": "Other map"})).unwrap();
        h.state_mut()
            .run("layer.addDataText", json!({"fileName": "collision.csv", "text": "x,y,name\n1,2,Other\n", "x": "x", "y": "y"}))
            .unwrap();
        assert_eq!(layer(h.state(), "collision"), id, "layer ids overlap across maps");
        h.state_mut().run("map.activate", json!({"name": map})).unwrap();
        h.state_mut().run("layer.select", json!({"layer": id})).unwrap();
        h.run_steps(3);

        for change in ["close the pane", "layer round trip", "map round trip"] {
            h.get_by_label("Graduated Colors").click();
            h.run_steps(3);
            assert!(h.query_all_by_label("Choose a field to apply this renderer:").next().is_some());
            match change {
                "close the pane" => {
                    h.state_mut().ui.right = None;
                    h.run_steps(3);
                    h.state_mut().ui.open_right(RightPane::Symbology);
                }
                "layer round trip" => {
                    h.state_mut().session.active_layer = Some(other);
                    h.run_steps(3);
                    h.state_mut().session.active_layer = Some(id);
                }
                _ => {
                    // The other map's active layer has the same id: only the map tells them apart.
                    h.state_mut().run("map.activate", json!({"name": "Other map"})).unwrap();
                    assert_eq!(h.state().session.active_layer, Some(id));
                    h.run_steps(3);
                    h.state_mut().run("map.activate", json!({"name": map})).unwrap();
                    h.state_mut().run("layer.select", json!({"layer": id})).unwrap();
                }
            }
            h.run_steps(3);
            assert!(h.query_all_by_label("Choose a field to apply this renderer:").next().is_none(), "{change}");
            assert!(matches!(h.state().session.map().layer(id).unwrap().renderer, Renderer::Single(_)));
        }
    }

    /// Both the existing field editor and commands from outside the pane supersede a failed switch.
    #[test]
    fn successful_symbology_edits_supersede_a_pending_switch() {
        use egui_kittest::kittest::Queryable;
        let mut h = symbology_retry_harness();
        let id = layer(h.state(), "retry");
        for edit in ["pane field", "ribbon", "agent"] {
            h.state_mut().run("layer.symbology", json!({"type": "unique", "field": "a_empty"})).unwrap();
            h.run_steps(3);
            h.get_by_label("Graduated Colors").click();
            h.run_steps(3);
            assert!(h.query_all_by_label("Choose a field to apply this renderer:").next().is_some());
            let params = json!({"type": "unique", "field": "c_valid"});
            match edit {
                "pane field" => {
                    h.query_all_by_role(egui::accesskit::Role::ComboBox).find(|n| n.value().as_deref() == Some("a_empty")).unwrap().click();
                    h.run_steps(3);
                    h.get_by_label("c_valid").click();
                }
                "ribbon" => drop(h.state_mut().run("layer.symbology", params).unwrap()),
                // An attached agent's command runs on the session, not through the app.
                _ => drop(h.state_mut().session.run("layer.symbology", &params).unwrap()),
            }
            h.run_steps(3);
            let Renderer::Unique { field, .. } = &h.state().session.map().layer(id).unwrap().renderer else {
                panic!("the successful edit must keep Unique Values");
            };
            assert_eq!(field, "c_valid");
            assert!(h.query_all_by_label("Choose a field to apply this renderer:").next().is_none());
        }
    }

    /// The Symbology pane's Transparency slider changes the layer while it's dragged, not only
    /// when it's let go, and the whole drag is one undo step back to where it started.
    #[test]
    fn transparency_follows_the_slider_while_dragging() {
        use egui::{Event, Modifiers, PointerButton};
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        let id = layer(&app, "Countries");
        app.session.active_layer = Some(id);
        app.ui.open_right(RightPane::Symbology);
        // Tall enough for the whole Symbology pane, its Diagram section included.
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 2200.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        let transparency = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer(id).map(|l| l.transparency);
        let start = transparency(&h);
        // The pane's slider, at its foot (the window is tall enough to show it): the rightmost one.
        let rect = h.query_all_by_role(egui::accesskit::Role::Slider).map(|n| n.rect()).max_by(|a, b| a.min.x.total_cmp(&b.min.x)).unwrap();
        let (from, to) = (rect.left_center(), rect.center());
        let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        h.event(Event::PointerMoved(from));
        h.step();
        h.event(button(from, true));
        h.step();
        for i in 1..=4 {
            h.event(Event::PointerMoved(from + (to - from) * i as f32 / 4.0));
            h.step();
        }
        let mid = transparency(&h);
        assert!(mid.is_some_and(|t| (40.0..=60.0).contains(&t)), "the layer follows the drag: {start:?} → {mid:?}");
        h.event(button(to, false));
        h.step();
        assert_eq!(transparency(&h), mid, "letting go keeps the value");
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        assert_eq!(transparency(&h), start, "one undo takes the whole drag back");
    }

    /// A diagram outline or background at zero opacity keeps a colour picked for it: raising the
    /// opacity later shows that colour, not black. An opacity-only edit keeps the stored channels.
    #[test]
    fn a_transparent_diagram_colour_keeps_its_picked_rgb() {
        use rustgis_engine::map::Rgba;
        let old = Rgba::new(0x4D, 0x4D, 0x4D, 0);
        let mut hsva = egui::ecolor::Hsva::from_srgb([200, 30, 40]);
        hsva.a = 0.0;
        let mut shown = egui::ecolor::Hsva::from_srgb([0x4D, 0x4D, 0x4D]);
        shown.a = 0.0;
        let picked = crate::widgets::picked_colour(hsva, shown, old);
        assert_eq!((picked.r(), picked.g(), picked.b(), picked.a()), (200, 30, 40, 0), "the RGB picked at zero opacity is kept");
        let mut raised = egui::ecolor::Hsva::from_srgb([200, 30, 40]);
        raised.a = 1.0;
        assert_eq!(crate::widgets::picked_colour(raised, hsva, picked), picked.with_alpha(255), "raising the opacity shows it");
        // A new colour and opacity in the same frame (two accessibility requests) keep both.
        let red = Rgba::new(255, 0, 0, 255);
        let mut before = egui::ecolor::Hsva::from_srgb([255, 0, 0]);
        before.a = 1.0;
        let mut blue = egui::ecolor::Hsva::from_srgb([0, 0, 255]);
        blue.a = 0.5;
        let both = crate::widgets::picked_colour(blue, before, red);
        assert_eq!((both.r(), both.g(), both.b()), (0, 0, 255), "the new colour is kept with the new opacity");
        assert!(both.a() > 0 && both.a() < 255, "and the new opacity: {}", both.a());
    }

    /// The Unique Values list shows as many classes as a command makes (MAX_UNIQUE_CLASSES,
    /// #3586), not only as many as a field's automatic classes (#1252); past that, as a
    /// categorized style import can bring, it says how many it doesn't list.
    #[test]
    fn unique_values_list_every_class_drawn_and_says_how_many_it_leaves_out() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("layer.symbology", json!({"layer": "Countries", "type": "unique", "field": "name"})).unwrap();
        let id = layer(&app, "Countries");
        // (A window tall enough to show every row: rows out of sight aren't built.)
        // A style import's classes past the automatic ones: `n` in all.
        let grow_to = |app: &mut RustGisApp, n: usize| {
            if let Some(l) = app.session.map_mut().layers.iter_mut().find(|l| l.id == id)
                && let Renderer::Unique { classes, .. } = &mut l.renderer
            {
                let symbol = classes[0].1;
                let had = classes.len();
                classes.extend((had..n.max(had)).map(|i| (format!("imported {i}"), symbol)));
            }
        };
        // Past the list's limit before #3586 (200).
        let n = 300;
        assert!(n > MAX_UNIQUE && n <= MAX_UNIQUE_CLASSES);
        grow_to(&mut app, n);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 30000.0)).with_max_steps(8).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                let layer = app.session.map().layer(id).unwrap().clone();
                egui::ScrollArea::vertical().show(ui, |ui| legend_list(app, ui, &layer, &Tokens::light()));
            },
            app,
        );
        h.run_steps(2);
        // A label box for each class, and one for `<all other values>`.
        assert_eq!(h.query_all_by_role(Role::TextInput).count(), n + 1);
        assert!(h.query_by_label_contains("more classes aren't listed").is_none());

        // More than can be listed, as a categorized style import can bring: the first ones,
        // `<all other values>`, and how many are left out.
        grow_to(h.state_mut(), MAX_UNIQUE_CLASSES + 37);
        h.run_steps(2);
        assert_eq!(h.query_all_by_role(Role::TextInput).count(), MAX_UNIQUE_CLASSES + 1);
        // `<all other values>` keeps the last row.
        let last = h.query_all_by_role(Role::TextInput).last().and_then(|n| n.value()).unwrap_or_default();
        assert_eq!(last, OTHER_VALUES);
        assert!(h.query_by_label_contains("37 more classes aren't listed").is_some());
        // One left out is said as one.
        if let Some(l) = h.state_mut().session.map_mut().layers.iter_mut().find(|l| l.id == id)
            && let Renderer::Unique { classes, .. } = &mut l.renderer
        {
            classes.truncate(MAX_UNIQUE_CLASSES + 1);
        }
        h.run_steps(2);
        assert!(h.query_by_label_contains("1 more class isn't listed").is_some());
    }

    /// Past the list's former limit, rows out of sight aren't built (#3586): the list keeps its
    /// height, `<all other values>` is still its last row, and a class ticked out of sight still
    /// counts towards a group.
    #[test]
    fn a_long_class_list_builds_only_the_rows_in_sight() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("layer.symbology", json!({"layer": "Countries", "type": "unique", "field": "name"})).unwrap();
        let id = layer(&app, "Countries");
        let n = 500;
        let key = {
            let l = app.session.map_mut().layer_mut(id).unwrap();
            if let Renderer::Unique { classes, .. } = &mut l.renderer {
                let symbol = classes[0].1;
                *classes = (0..n).map(|i| (format!("v{i:03}"), symbol)).collect();
            }
            egui::Id::unique(("group_classes", l.instance_id(), l.renderer.field().unwrap_or_default()))
        };
        // Set by the test to scroll to the end: the list's height past the view, as last drawn.
        let to_end = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let end = to_end.clone();
        let mut past_view = 0.0_f32;
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 600.0)).with_max_steps(16).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    // One class in sight and one far out of it are ticked.
                    ui.data_mut(|d| d.insert_temp(key, vec!["v000".to_string(), "v450".to_string()]));
                    fonts = true;
                    return;
                }
                let layer = app.session.map().layer(id).unwrap().clone();
                let area = egui::ScrollArea::vertical();
                let area = if end.load(std::sync::atomic::Ordering::Relaxed) { area.vertical_scroll_offset(past_view) } else { area };
                let out = area.show(ui, |ui| legend_list(app, ui, &layer, &Tokens::light()));
                past_view = (out.content_size.y - out.inner_rect.height()).max(0.0);
            },
            app,
        );
        h.run_steps(2);
        let built = h.query_all_by_role(Role::TextInput).count();
        assert!(built > 5 && built < 100, "{built} label fields built of {}", n + 1);
        // Both ticks count: the two can be grouped.
        assert!(h.query_by_label("Group as").is_some());
        // Scrolled to the end, the last rows are built, `<all other values>` last.
        to_end.store(true, std::sync::atomic::Ordering::Relaxed);
        h.run_steps(3);
        // (The last label field is the group's, below the list.)
        let values: Vec<String> = h.query_all_by_role(Role::TextInput).filter_map(|n| n.value()).collect();
        let at = |v: &str| values.iter().position(|x| x == v);
        assert!(at("v000").is_none(), "{values:?}");
        assert!(at("v499").is_some_and(|i| at(OTHER_VALUES) == Some(i + 1)), "{values:?}");
    }

    /// Values a legend lists as one entry keep a row each in the class editor (#3298).
    #[test]
    fn the_class_editor_lists_each_value_of_a_merged_legend_row() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;

        let mut app = RustGisApp::with_sample();
        app.run("layer.symbology", json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
        let id = layer(&app, "Countries");
        let mut classes_len = 0;
        if let Some(l) = app.session.map_mut().layer_mut(id)
            && let Renderer::Unique { classes, class_labels, .. } = &mut l.renderer
        {
            let first = classes[0].1;
            for (value, symbol) in classes.iter_mut() {
                *symbol = first;
                class_labels.insert(value.clone(), "Land".into());
            }
            classes_len = classes.len();
        }
        assert!(classes_len > 1);
        assert_eq!(app.session.map().layer(id).unwrap().renderer.legend().len(), 2, "one legend row and the other values");
        let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 600.0)).with_max_steps(8).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                let layer = app.session.map().layer(id).unwrap().clone();
                legend_list(app, ui, &layer, &Tokens::light());
            },
            app,
        );
        h.run_steps(2);
        assert_eq!(h.query_all_by_role(Role::TextInput).count(), classes_len + 1);
    }

    /// Two classes ticked in the Symbology pane's list can be grouped there: one command, one undo
    /// step (#3308).
    #[test]
    fn the_class_list_groups_the_classes_ticked() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};

        let mut app = RustGisApp::with_sample();
        app.run("layer.symbology", json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
        let id = layer(&app, "Countries");
        let renderer = app.session.map().layer(id).unwrap().renderer.clone();
        let (before, listed) = (renderer.legend().len(), renderer.class_entries());
        let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 900.0)).with_max_steps(8).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                let layer = app.session.map().layer(id).unwrap().clone();
                legend_list(app, ui, &layer, &Tokens::light());
            },
            app,
        );
        h.run_steps(2);
        // A box on each class, none on `<all other values>`.
        assert_eq!(h.query_all_by_role(Role::CheckBox).count(), listed.len() - 1);
        // The later one first: the label still names them as the list does.
        h.query_all_by_role(Role::CheckBox).nth(1).unwrap().click();
        h.run_steps(2);
        assert!(h.query_by_label("Group").is_none(), "one class is no group");
        h.get_by_role_and_label(Role::CheckBox, &listed[0].label).click();
        h.run_steps(2);
        // A label typed for these two doesn't stay for another set.
        let group_label = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.query_all_by_role(Role::TextInput).last().unwrap().accesskit_node().value().unwrap_or_default()
        };
        h.query_all_by_role(Role::TextInput).last().unwrap().focus();
        h.run_steps(2);
        h.query_all_by_role(Role::TextInput).last().unwrap().type_text("x");
        h.run_steps(2);
        assert!(group_label(&h).contains('x'), "{}", group_label(&h));
        h.get_by_role_and_label(Role::CheckBox, &listed[2].label).click();
        h.run_steps(2);
        let three = format!("{}, {}, {}", listed[0].label, listed[1].label, listed[2].label);
        assert_eq!(group_label(&h), three);
        h.get_by_role_and_label(Role::CheckBox, &listed[2].label).click();
        h.run_steps(2);
        let depth = h.state().session.undo_depth();
        h.get_by_label("Group").click();
        h.run_steps(2);
        let legend = h.state().session.map().layer(id).unwrap().renderer.legend();
        assert_eq!(legend.len(), before - 1);
        assert_eq!(legend[0].label, format!("{}, {}", listed[0].label, listed[1].label));
        assert_eq!(h.state().session.undo_depth(), depth + 1);
        assert!(h.query_by_label("Group").is_none(), "the ticks are cleared");
    }

    /// The class list keeps Unique Values classes as listed, moves one with ▲/▼, and sorts them by
    /// name again: one command and one undo step each (#3319).
    #[test]
    fn the_class_list_keeps_and_moves_the_classes_as_listed() {
        use egui_kittest::kittest::Queryable;

        let mut app = RustGisApp::with_sample();
        app.run("layer.symbology", json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
        let id = layer(&app, "Countries");
        let labels =
            |app: &RustGisApp| app.session.map().layer(id).unwrap().renderer.legend().into_iter().map(|e| e.label).collect::<Vec<_>>();
        let kept = |app: &RustGisApp| matches!(app.session.map().layer(id).unwrap().renderer, Renderer::Unique { keep_order: true, .. });
        let sorted = labels(&app);
        // The app's fonts draw ▲ and ▼.
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 900.0)).with_max_steps(8).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let layer = app.session.map().layer(id).unwrap().clone();
                ui.horizontal(|ui| class_order_choice(app, ui, &layer, &Tokens::light()));
                legend_list(app, ui, &layer, &Tokens::light());
            },
            app,
        );
        h.run_steps(2);
        assert!(h.query_by_label("▲").is_none(), "sorted by name: nothing to move");
        let depth = h.state().session.undo_depth();
        h.get_by_label("As listed").click();
        h.run_steps(2);
        assert!(kept(h.state()));
        assert_eq!(labels(h.state()), sorted, "the order shown is the one kept");
        assert_eq!(h.state().session.undo_depth(), depth + 1);
        // One ▲ and one ▼ on each class; the first can't go up, the last can't go down.
        let classes = sorted.len() - 1;
        assert_eq!(h.query_all_by_label("▼").count(), classes);
        h.query_all_by_label("▼").next().unwrap().click();
        h.run_steps(2);
        let mut moved = sorted.clone();
        moved.swap(0, 1);
        assert_eq!(labels(h.state()), moved);
        assert_eq!(h.state().session.undo_depth(), depth + 2);
        h.query_all_by_label("▲").nth(1).unwrap().click();
        h.run_steps(2);
        assert_eq!(labels(h.state()), sorted, "moved back up");
        h.get_by_label("By name").click();
        h.run_steps(2);
        assert!(!kept(h.state()));
        assert!(h.query_by_label("▲").is_none());
        assert_eq!(labels(h.state()), sorted);
    }

    /// Past the list's limit, the last class drawn can't move down out of sight (#3385 review),
    /// with a value listed twice among those drawn too (#3410 review).
    #[test]
    fn the_last_class_drawn_does_not_move_out_of_the_list() {
        use egui_kittest::kittest::{NodeT, Queryable};

        let distinct: Vec<String> = (0..MAX_UNIQUE_CLASSES + 5).map(|i| format!("v{i:04}")).collect();
        let mut repeated = distinct.clone();
        repeated.insert(1, distinct[0].clone());
        for values in [distinct, repeated] {
            let mut app = RustGisApp::with_sample();
            app.run("layer.symbology", json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
            let id = layer(&app, "Countries");
            let twice = values.len() - MAX_UNIQUE_CLASSES - 5;
            if let Some(l) = app.session.map_mut().layer_mut(id)
                && let Renderer::Unique { classes, keep_order, .. } = &mut l.renderer
            {
                let symbol = classes[0].1;
                *classes = values.iter().map(|v| (v.clone(), symbol)).collect();
                *keep_order = true;
            }
            let mut fonts = false;
            let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 30000.0)).with_max_steps(8).build_ui_state(
                move |ui, app: &mut RustGisApp| {
                    if !fonts {
                        crate::theme::install_fonts(ui.ctx(), &[], None);
                        fonts = true;
                        return;
                    }
                    let layer = app.session.map().layer(id).unwrap().clone();
                    egui::ScrollArea::vertical().show(ui, |ui| legend_list(app, ui, &layer, &Tokens::light()));
                },
                app,
            );
            h.run_steps(2);
            // A value's repeat is shown but not editable: it has no ▼ of its own.
            let downs: Vec<bool> = h.query_all_by_label("▼").map(|n| n.accesskit_node().is_disabled()).collect();
            let drawn = MAX_UNIQUE_CLASSES - twice;
            assert_eq!(downs.len(), drawn, "one ▼ on each class drawn ({twice} repeated)");
            assert!(!downs[drawn - 2]);
            assert!(downs[drawn - 1], "the last class drawn can't go down ({twice} repeated)");
        }
    }

    /// A group label typed for the classes ticked stays when one of them moves (#3385 review).
    #[test]
    fn a_typed_group_label_stays_when_a_ticked_class_moves() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};

        let mut app = RustGisApp::with_sample();
        app.run("layer.symbology", json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
        app.run("layer.orderClasses", json!({"layer": "Countries", "values": ["Africa"]})).unwrap();
        let id = layer(&app, "Countries");
        let listed = app.session.map().layer(id).unwrap().renderer.class_entries();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 900.0)).with_max_steps(8).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let layer = app.session.map().layer(id).unwrap().clone();
                legend_list(app, ui, &layer, &Tokens::light());
            },
            app,
        );
        h.run_steps(2);
        h.get_by_role_and_label(Role::CheckBox, &listed[0].label).click();
        h.get_by_role_and_label(Role::CheckBox, &listed[1].label).click();
        h.run_steps(2);
        let group_label = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.query_all_by_role(Role::TextInput).last().unwrap().accesskit_node().value().unwrap_or_default()
        };
        h.query_all_by_role(Role::TextInput).last().unwrap().focus();
        h.run_steps(2);
        h.query_all_by_role(Role::TextInput).last().unwrap().type_text("Regions");
        h.run_steps(2);
        assert!(group_label(&h).contains("Regions"), "{}", group_label(&h));
        // The first ticked class moves below the second: the same two are ticked.
        h.query_all_by_label("▼").next().unwrap().click();
        h.run_steps(2);
        assert_eq!(h.state().session.map().layer(id).unwrap().renderer.class_entries()[1].label, listed[0].label);
        assert!(group_label(&h).contains("Regions"), "{}", group_label(&h));
    }

    /// Layer ids repeat across maps and projects: the ticks made on one layer aren't another's.
    #[test]
    fn class_ticks_stay_with_their_map() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;

        let mut app = RustGisApp::with_sample();
        app.run("layer.symbology", json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
        let id = layer(&app, "Countries");
        let map = app.session.map().name.clone();
        app.run("map.duplicate", json!({"name": "Other map"})).unwrap();
        app.run("map.activate", json!({"name": map})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 900.0)).with_max_steps(8).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                let layer = app.session.map().layer(id).unwrap().clone();
                legend_list(app, ui, &layer, &Tokens::light());
            },
            app,
        );
        h.run_steps(2);
        for i in 0..2 {
            h.query_all_by_role(Role::CheckBox).nth(i).unwrap().click();
            h.run_steps(2);
        }
        assert!(h.query_by_label("Group").is_some());
        h.state_mut().run("map.activate", json!({"name": "Other map"})).unwrap();
        h.run_steps(2);
        assert!(h.query_by_label("Group").is_none(), "the other map's layer has no ticks");
        h.state_mut().run("map.activate", json!({"name": map})).unwrap();
        h.run_steps(2);
        assert!(h.query_by_label("Group").is_some(), "its own are still there");
        // Another project, with the same map names, layer ids and field.
        let mut other = RustGisApp::with_sample();
        other.run("layer.symbology", json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
        h.state_mut().session.project = other.session.project.clone();
        h.run_steps(2);
        assert!(h.query_by_label("Group").is_none(), "another project's layer has no ticks");
    }

    /// Editing opacity must not turn a transparent red or a near-transparent colour into black.
    /// Exercise the real class picker and command, including one-step undo after the edit.
    #[test]
    fn class_opacity_edits_keep_unmultiplied_rgb() {
        use egui::accesskit::{Action, ActionData, ActionRequest, Role};
        use egui_kittest::kittest::{NodeT, Queryable};
        use rustgis_engine::map::Rgba;

        for original in [Rgba::new(255, 0, 0, 0), Rgba::new(47, 162, 214, 1)] {
            let mut app = RustGisApp::with_sample();
            app.run("layer.symbology", json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "classes": 1})).unwrap();
            app.run("layer.classStyle", json!({"layer": "Countries", "index": 0, "color": original.hex8()})).unwrap();
            let id = layer(&app, "Countries");
            let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 600.0)).with_max_steps(64).build_ui_state(
                move |ui, app: &mut RustGisApp| {
                    finish_class_color_drag(app, ui);
                    let layer = app.session.map().layer(id).unwrap().clone();
                    legend_list(app, ui, &layer, &Tokens::light());
                },
                app,
            );
            h.run_steps(3);
            let fill =
                |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer(id).unwrap().renderer.legend()[0].symbol.fill;
            assert_eq!(fill(&h), original, "displaying the picker must not change the class");
            h.get_by_role(Role::ColorWell).click();
            h.run_steps(3);
            for alpha in [255, 0, 128] {
                let before = h.state().session.undo_depth();
                let previous = fill(&h);
                // The popup's RGBA editors are its four spin buttons, with alpha last.
                let (node, tree) = h.query_all_by_role(Role::SpinButton).last().unwrap().accesskit_node().locate();
                h.event(egui::Event::AccessKitActionRequest(ActionRequest {
                    action: Action::SetValue,
                    target_tree: tree,
                    target_node: node,
                    data: Some(ActionData::NumericValue(if previous.a() == 0 { f64::from(alpha) / 255.0 } else { f64::from(alpha) })),
                }));
                h.run_steps(3);
                assert_eq!(fill(&h), original.with_alpha(alpha), "opacity edits must retain the original RGB");
                assert_eq!(h.state().session.undo_depth(), before + 1);
                h.state_mut().run("edit.undo", Value::Null).unwrap();
                assert_eq!(fill(&h), previous, "one undo restores the previous colour and opacity");
                h.state_mut().run("edit.redo", Value::Null).unwrap();
                assert_eq!(fill(&h), original.with_alpha(alpha));
                // Closing and reopening must reconstruct the same hidden colour, even at zero.
                h.key_press(egui::Key::Escape);
                h.run_steps(3);
                h.get_by_role(Role::ColorWell).click();
                h.run_steps(3);
            }
        }
    }

    /// Numeric RGB edits at alpha zero keep the newly selected colour, not transparent black
    /// or the previous RGB. Reopening and raising opacity must reveal that selection.
    #[test]
    fn transparent_class_numeric_rgb_edits_survive_reopening() {
        use egui::accesskit::{Action, ActionData, ActionRequest, Role};
        use egui_kittest::kittest::{NodeT, Queryable};
        use rustgis_engine::map::Rgba;

        let mut app = RustGisApp::with_sample();
        app.run("layer.symbology", json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "classes": 1})).unwrap();
        app.run("layer.classStyle", json!({"layer": "Countries", "index": 0, "color": "#FF000000"})).unwrap();
        let id = layer(&app, "Countries");
        let mut h = egui_kittest::Harness::builder().with_size(vec2(600.0, 600.0)).with_max_steps(64).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                finish_class_color_drag(app, ui);
                let layer = app.session.map().layer(id).unwrap().clone();
                legend_list(app, ui, &layer, &Tokens::light());
            },
            app,
        );
        h.run_steps(3);
        let fill = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer(id).unwrap().renderer.legend()[0].symbol.fill;
        let inactive_theme = match h.ctx.theme() {
            egui::Theme::Light => egui::Theme::Dark,
            egui::Theme::Dark => egui::Theme::Light,
        };
        h.ctx.style_mut_of(inactive_theme, |style| style.visuals.numeric_color_space = egui::style::NumericColorSpace::Linear);
        let styles = [egui::Theme::Light, egui::Theme::Dark].map(|theme| h.ctx.style_of(theme).visuals.numeric_color_space);
        h.get_by_role(Role::ColorWell).click();
        h.run_steps(3);
        // Fully transparent fills use linear 0..1 numeric controls: green 1 makes yellow.
        let edit = |h: &mut egui_kittest::Harness<'_, RustGisApp>, channel, value| {
            let (node, tree) = h.query_all_by_role(Role::SpinButton).nth(channel).unwrap().accesskit_node().locate();
            h.event(egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::SetValue,
                target_tree: tree,
                target_node: node,
                data: Some(ActionData::NumericValue(value)),
            }));
            h.run_steps(3);
        };
        edit(&mut h, 1, 1.0);
        assert_eq!(fill(&h), Rgba::new(255, 255, 0, 0));
        // Even the popup's mode toggle must not leak changes into either theme.
        h.get_by_role_and_label(Role::Button, "F").click();
        h.run_steps(3);
        assert_eq!([egui::Theme::Light, egui::Theme::Dark].map(|theme| h.ctx.style_of(theme).visuals.numeric_color_space), styles);
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        assert_eq!(fill(&h), Rgba::new(255, 0, 0, 0));
        h.state_mut().run("edit.redo", Value::Null).unwrap();
        assert_eq!(fill(&h), Rgba::new(255, 255, 0, 0));
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        h.get_by_role(Role::ColorWell).click();
        h.run_steps(3);
        edit(&mut h, 3, 1.0);
        assert_eq!(fill(&h), Rgba::new(255, 255, 0, 255));
        // Opaque colours retain the ordinary byte-based editor.
        edit(&mut h, 1, 64.0);
        assert_eq!(fill(&h), Rgba::new(255, 64, 0, 255));
        assert_eq!([egui::Theme::Light, egui::Theme::Dark].map(|theme| h.ctx.style_of(theme).visuals.numeric_color_space), styles);
    }

    /// The layer menu selects its layer as it opens, not on every frame it stays open: each
    /// command moves the session's revision, which drew the whole map again every frame.
    #[test]
    fn an_open_layer_menu_leaves_the_map_alone() {
        let app = RustGisApp::with_sample();
        let layer = app.session.map().layers.iter().find(|l| l.name == "Cities").cloned().unwrap();
        let mut h = egui_kittest::Harness::builder().build_ui_state(|ui, app: &mut RustGisApp| layer_menu(app, ui, &layer, true), app);
        h.step();
        assert_eq!(h.state().session.active_layer, Some(layer.id));
        let rev = h.state().session.revision;
        for _ in 0..5 {
            h.step();
        }
        assert_eq!(h.state().session.revision, rev, "the menu ran a command on every frame");
    }

    /// The layer menu offers Move Up and Move Down only where `layer.moveUp` and `layer.moveDown`
    /// would move the layer: not past an end of the list, nor out of its group (#5309).
    #[test]
    fn the_layer_menu_offers_only_moves_that_work() {
        use egui_kittest::kittest::{NodeT, Queryable};
        // Whether each move is offered, checked against running it on a copy of the app.
        fn offered(app: impl Fn() -> RustGisApp, name: &str) -> [bool; 2] {
            let layer = app().session.map().layer_by_name(name).cloned().unwrap();
            let id = layer.id;
            let mut h =
                egui_kittest::Harness::builder().build_ui_state(move |ui, app: &mut RustGisApp| layer_menu(app, ui, &layer, true), app());
            h.step();
            [("Move Up", "layer.moveUp"), ("Move Down", "layer.moveDown")].map(|(label, command)| {
                let on = !h.get_by_label(label).accesskit_node().is_disabled();
                assert_eq!(on, app().session.run(command, &json!({"layer": id})).is_ok(), "{label} on {name}");
                on
            })
        }
        assert_eq!(offered(RustGisApp::with_sample, "Cities"), [false, true]);
        assert_eq!(offered(RustGisApp::with_sample, "Rivers"), [true, true]);
        assert_eq!(offered(RustGisApp::with_sample, "Countries"), [true, false]);
        // Rivers and Lakes in a group: each has the other to pass, and nothing else.
        let grouped = || {
            let mut app = RustGisApp::with_sample();
            app.run("group.add", json!({"name": "Water", "layers": ["Rivers", "Lakes"]})).unwrap();
            app
        };
        assert_eq!(offered(grouped, "Rivers"), [false, true]);
        assert_eq!(offered(grouped, "Lakes"), [true, false]);
        assert_eq!(offered(grouped, "Cities"), [false, true]);
        assert_eq!(offered(grouped, "Countries"), [true, false]);
    }

    /// The sample's layers, their symbols folded, and a group on each layer named in `groups`.
    fn grouped(groups: &[(&str, &str)]) -> RustGisApp {
        let mut app = RustGisApp::with_sample();
        for layer in ["Cities", "Rivers", "Lakes", "Countries"] {
            app.run("layer.expand", json!({"layer": layer, "on": false})).unwrap();
        }
        for (group, layer) in groups {
            app.run("group.add", json!({"name": group, "layers": [layer]})).unwrap();
        }
        app
    }

    /// Whether the Layers pane's menu of a layer or group offers Indent, and whether its command
    /// works there, run on a copy of the app.
    fn indent_offered_and_works(app: impl Fn() -> RustGisApp, name: &str) -> (bool, bool) {
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut h = menu_controls_harness(app());
        h.get_by_label(name).click_secondary();
        h.run_steps(3);
        let offered = !h.get_by_label("Indent").accesskit_node().is_disabled();
        let mut app = app();
        let done = match app.session.map().layer_by_name(name) {
            Some(_) => app.session.run("layer.indent", &json!({"layer": name})),
            None => app.session.run("group.indent", &json!({"group": name})),
        };
        (offered, done.is_ok())
    }

    /// The layer menu offers Indent only with a group just above the layer: not first at its
    /// level, nor under a layer or a service's group (#5380).
    #[test]
    fn the_layer_menu_offers_indent_only_under_a_group() {
        // Cities, the group Water with Rivers in it, Lakes, Countries.
        let app = || grouped(&[("Water", "Rivers")]);
        let seen = ["Cities", "Rivers", "Lakes", "Countries"].map(|layer| indent_offered_and_works(app, layer));
        assert_eq!(seen, [(false, false), (false, false), (true, true), (false, false)]);
    }

    /// A group's menu offers Indent only where `group.indent` works: with a layer group just above
    /// the group, and room for its levels in there (#5380).
    #[test]
    fn a_groups_menu_offers_indent_only_where_it_works() {
        use rustgis_engine::map::{ServiceChild, ServiceGroup};
        let one = || grouped(&[("Water", "Rivers")]);
        let two = || grouped(&[("Towns", "Cities"), ("Water", "Rivers")]);
        // Water with groups in it, one in the other, down to `levels` in all.
        let deep = |levels: usize| {
            move || {
                let mut app = two();
                let mut parent = "Water".to_string();
                for level in 2..=levels {
                    let name = format!("Level {level}");
                    app.run("group.add", json!({"name": name, "parent": parent})).unwrap();
                    parent = name;
                }
                app
            }
        };
        // Rivers, just above, is a service's.
        let service = || {
            let mut app = grouped(&[("Water", "Lakes")]);
            let layer = app.session.map().layer_by_name("Rivers").unwrap().id;
            app.session.map_mut().add_service_group(ServiceGroup {
                id: 0,
                name: "Service".into(),
                url: String::new(),
                kind: "wms".into(),
                anonymous: false,
                expanded: true,
                children: vec![ServiceChild { layer, collection: "Rivers".into(), source_url: String::new() }],
            });
            app
        };
        let seen = [
            ("under a layer", indent_offered_and_works(one, "Water")),
            ("first", indent_offered_and_works(two, "Towns")),
            ("under a group", indent_offered_and_works(two, "Water")),
            ("with room for its levels", indent_offered_and_works(deep(MAX_GROUP_DEPTH - 1), "Water")),
            ("too deep", indent_offered_and_works(deep(MAX_GROUP_DEPTH), "Water")),
            ("under a service's group", indent_offered_and_works(service, "Water")),
        ];
        let (yes, no) = ((true, true), (false, false));
        let expected = [
            ("under a layer", no),
            ("first", no),
            ("under a group", yes),
            ("with room for its levels", yes),
            ("too deep", no),
            ("under a service's group", no),
        ];
        assert_eq!(seen, expected);
    }

    /// A feature layer's menu converts its labels into an annotation layer (#858), as View ›
    /// Labeling › Convert does, by the command's name.
    #[test]
    fn the_layer_menu_converts_labels_to_annotation() {
        use egui_kittest::kittest::Queryable;
        let app = RustGisApp::with_sample();
        let layer = app.session.map().layers.iter().find(|l| l.name == "Cities").cloned().unwrap();
        let mut h = egui_kittest::Harness::builder().build_ui_state(|ui, app: &mut RustGisApp| layer_menu(app, ui, &layer, true), app);
        h.step();
        h.get_by_label("Convert To Annotation").click();
        h.step();
        let map = h.state().session.map();
        assert!(map.layer_by_name("Cities Annotation").is_some(), "no annotation layer");
        assert!(!map.layer_by_name("Cities").unwrap().labels.enabled, "the layer's own labels give way to it");
    }

    /// Define Projection… is on the Source tab of Properties…, not in the layer menu (#1803); the
    /// menu's data actions stay, for the layers they apply to: here a file read in place.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_layer_menu_leaves_define_projection_to_properties() {
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V, raster::Crs, source::gpkg};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("places.gpkg");
        let mut data = Dataset::new("places", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        data.push(Some(Geometry::Point(Coord::new(1.0, 20.0))), vec![V::Text("a".into())]);
        gpkg::write_in(&data, &path, Crs::LonLat).unwrap();
        let mut app = RustGisApp::with_sample();
        app.run("layer.addData", json!({"path": &path, "stream": true, "name": "Places"})).unwrap();
        let l = app.session.map().layer_by_name("Places").cloned().unwrap();
        assert!(l.is_streamed() && l.linked_file().is_some());
        let mut h = egui_kittest::Harness::builder().build_ui_state(move |ui, app: &mut RustGisApp| layer_menu(app, ui, &l, true), app);
        h.step();
        assert!(h.query_by_label("Define Projection…").is_none(), "Define Projection… is still in the menu");
        for kept in ["Rename…", "Export Features…", "Load All Features", "Reload Data", "Repair Data Source…", "Properties…"] {
            assert!(h.query_by_label(kept).is_some(), "no {kept}");
        }
    }

    /// F2 renames the active layer: it opens the Rename dialog with the layer's name, as the
    /// layer menu's Rename… does.
    #[test]
    fn f2_opens_the_rename_dialog_for_the_active_layer() {
        let mut app = RustGisApp::with_sample();
        app.session.active_layer = Some(layer(&app, "Rivers"));
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(2);
        h.key_press(egui::Key::F2);
        h.run_steps(2);
        assert_eq!(h.state().dialogs.open, Some("renameLayer"));
        assert_eq!(h.state().dialogs.text, "Rivers");
    }

    /// A curve drag whose channel a command changes before the release is dropped: letting go
    /// keeps the command's points, not the drag's stale ones (#3148).
    #[test]
    fn a_curve_drag_never_overwrites_a_change_made_meanwhile() {
        // The same gesture with and without a command in the middle: without, the point moves
        // (the drag did start); with, the command's points survive the release.
        let drag = |interrupt: bool| {
            use egui::{Event, Modifiers, PointerButton};
            use egui_kittest::kittest::Queryable;
            use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
            let mut app = RustGisApp::with_sample();
            let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
            let r =
                Raster::new("grey", 2, 2, vec![vec![0.0, 80.0, 160.0, 255.0]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
            let id = app.session.map_mut().add_raster("grey", rustgis_engine::map::RasterLayer::from_path(r, "grey.tif"));
            app.session.active_layer = Some(id);
            // A curve set, so the Curve section opens, with a point in the middle to drag.
            app.run("raster.curve", json!({"layer": id, "points": [[0, 0], [128, 64], [255, 255]]})).unwrap();
            let mut fonts = false;
            let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 2400.0)).build_ui_state(
                move |ui, app: &mut RustGisApp| {
                    if !fonts {
                        crate::theme::install_fonts(ui.ctx(), &[], None);
                        fonts = true;
                        return;
                    }
                    let layer = app.session.map().layer(id).unwrap().clone();
                    egui::ScrollArea::vertical().show(ui, |ui| raster_symbology(app, ui, &layer, &Tokens::light()));
                },
                app,
            );
            h.run_steps(4);
            let rect = h.get_by_label("Tone curve").rect();
            let at = |p: [f32; 2]| egui::pos2(rect.left() + p[0] / 255.0 * rect.width(), rect.bottom() - p[1] / 255.0 * rect.height());
            let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            let (from, to) = (at([128.0, 64.0]), at([128.0, 160.0]));
            h.event(Event::PointerMoved(from));
            h.step();
            h.event(button(from, true));
            h.step();
            for i in 1..=3 {
                h.event(Event::PointerMoved(from + (to - from) * i as f32 / 3.0));
                h.step();
            }
            if interrupt {
                // A script (or Undo) changes the channel while the drag is held.
                h.state_mut().run("raster.curve", json!({"layer": id, "points": [[0, 0], [255, 200]]})).unwrap();
                h.step();
            }
            h.event(Event::PointerMoved(to));
            h.step();
            h.event(button(to, false));
            h.step();
            h.state().session.map().layer(id).and_then(|l| l.raster.as_ref()).map(|r| r.style.curve.all.clone())
        };
        let moved = drag(false).unwrap_or_default();
        assert!(moved.len() == 3 && moved.get(1).is_some_and(|p| p[1] > 120), "the drag moves the point: {moved:?}");
        assert_eq!(drag(true), Some(vec![[0, 0], [255, 200]]), "the command's points survive the release");
    }

    fn classify_pane(edit: impl FnOnce(&mut RustGisApp, u32)) -> (egui_kittest::Harness<'static, RustGisApp>, u32) {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut app = RustGisApp::with_sample();
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let bands = vec![vec![1.0, 8.0, 14.0, 20.0], vec![100.0, 110.0, 120.0, 130.0]];
        let r = Raster::new("pm25", 2, 2, bands, gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let id = app.session.map_mut().add_raster("pm25", rustgis_engine::map::RasterLayer::from_path(r, "pm25.tif"));
        app.session.active_layer = Some(id);
        edit(&mut app, id);
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let layer = app.session.map().layer(id).unwrap().clone();
                raster_symbology(app, ui, &layer, &Tokens::light());
            },
            app,
        );
        h.run_steps(3);
        (h, id)
    }

    #[test]
    fn the_classify_pane_does_not_trim_an_oversized_count_on_open() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let (mut h, id) = classify_pane(|app, id| {
            app.run("raster.symbology", json!({"layer": id, "type": "classify", "method": "equalInterval"})).unwrap();
            let rl = app.session.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap();
            let RasterRenderer::Classify { classes, .. } = &mut rl.style.renderer else { panic!("expected Classify") };
            *classes = 40;
        });
        let check = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            let rl = h.state().session.map().layer(id).unwrap().raster.as_ref().unwrap();
            assert!(matches!(rl.style.renderer, RasterRenderer::Classify { classes: 40, band: 0, .. }));
        };
        check(&h);
        // Focusing the count and leaving it untouched must not apply a new class count either.
        h.get_by_role_and_label(Role::SpinButton, "Classes").click();
        h.run_steps(3);
        h.get_by_label("Primary symbology").click();
        h.run_steps(3);
        check(&h);
        let mark = h.state().session.notice_mark();
        h.get_by_role_and_label(Role::ComboBox, "Band").click();
        h.run_steps(3);
        h.get_by_label("Band 2").click();
        h.run_steps(3);
        check(&h);
        let [notice] = h.state().session.notices_since(mark) else { panic!("expected one class count error") };
        assert!(notice.error);
        assert_eq!(notice.text, "classes 40: Classify takes a whole number of classes from 1 to 32");
    }

    #[test]
    fn the_classify_pane_changes_band_and_method_with_no_saved_count_or_breaks() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        for (control, choice, band, method) in
            [("Band", "Band 2", 1, ClassMethod::EqualInterval), ("Method", "Quantile", 0, ClassMethod::Quantile)]
        {
            let (mut h, id) = classify_pane(|app, id| {
                app.run("raster.symbology", json!({"layer": id, "type": "classify", "method": "equalInterval"})).unwrap();
                let rl = app.session.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap();
                let RasterRenderer::Classify { classes, breaks, .. } = &mut rl.style.renderer else { panic!("expected Classify") };
                *classes = 0;
                breaks.clear();
            });
            let renderer = |h: &egui_kittest::Harness<'_, RustGisApp>| {
                h.state().session.map().layer(id).unwrap().raster.as_ref().unwrap().style.renderer.clone()
            };
            // Just showing the pane must not reclassify the raster.
            assert!(matches!(renderer(&h), RasterRenderer::Classify { classes: 0, breaks, .. } if breaks.is_empty()));
            h.get_by_role_and_label(Role::ComboBox, control).click();
            h.run_steps(3);
            h.get_by_label(choice).click();
            h.run_steps(3);
            let RasterRenderer::Classify { band: got, method: how, classes, .. } = renderer(&h) else { panic!("expected Classify") };
            assert_eq!((got, how, classes), (band, method, 1), "{control}");
        }
    }

    /// A raster Classify's bounds typed by hand (#4074) are edited in its style pane as Graduated
    /// Colors' are: each bound has its field, Split the widest class adds one, and Manual is among
    /// the methods, keeping the breaks of the method before it. Another band takes the bounds over.
    #[test]
    fn the_classify_pane_edits_manual_breaks() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let (mut h, id) = classify_pane(|app, id| {
            app.run("raster.symbology", json!({"layer": id, "type": "classify", "breaks": [5]})).unwrap();
        });
        let classes = |h: &egui_kittest::Harness<'_, RustGisApp>| match h.state().session.map().layer(id).and_then(|l| l.raster.as_ref()) {
            Some(rl) => match &rl.style.renderer {
                RasterRenderer::Classify { method, breaks, .. } => (*method, breaks.clone()),
                other => panic!("{other:?}"),
            },
            None => panic!("no raster"),
        };
        assert_eq!(classes(&h), (ClassMethod::Manual, vec![5.0, 20.0]));
        for shown in ["Class 1 up to", "Class 2 up to"] {
            assert!(h.query_by_label(shown).is_some(), "no {shown}");
        }
        assert!(h.query_by_label("Classes").is_none(), "manual bounds set the classes");
        h.get_by_label("Split the widest class").click();
        h.run_steps(3);
        assert_eq!(classes(&h), (ClassMethod::Manual, vec![5.0, 12.5, 20.0]));
        // Another method works the classes out; Manual then keeps what it worked out, as it is.
        let mut worked_out = Vec::new();
        for (method, want) in [("Quantile", ClassMethod::Quantile), ("Manual", ClassMethod::Manual)] {
            h.get_by_role_and_label(Role::ComboBox, "Method").click();
            h.run_steps(3);
            h.get_by_label(method).click();
            h.run_steps(3);
            let (got, breaks) = classes(&h);
            assert_eq!(got, want);
            if want == ClassMethod::Quantile {
                assert_ne!(breaks, [5.0, 12.5, 20.0], "worked out again");
                worked_out = breaks;
            } else {
                assert_eq!(breaks, worked_out);
            }
        }
        // Another band takes the bounds over, without the one that closed them at this band's
        // largest value: its own closes them, both ways.
        h.state_mut().run("raster.symbology", json!({"layer": id, "type": "classify", "breaks": [5]})).unwrap();
        h.run_steps(3);
        for (band, want) in [("Band 2", [5.0, 130.0]), ("Band 1", [5.0, 20.0])] {
            h.get_by_role_and_label(Role::ComboBox, "Band").click();
            h.run_steps(3);
            h.get_by_label(band).click();
            h.run_steps(3);
            assert_eq!(classes(&h), (ClassMethod::Manual, want.to_vec()), "{band}");
        }
        // A last bound at f32's largest value, as a QGIS discrete style's "inf" is read, leaves the
        // last class open: no field for it, and Split the widest class halves a class with a width.
        let open = f64::from(f32::MAX);
        h.state_mut().run("raster.symbology", json!({"layer": id, "type": "classify", "breaks": [5, open]})).unwrap();
        h.run_steps(3);
        assert_eq!(classes(&h), (ClassMethod::Manual, vec![5.0, open]));
        assert!(h.query_by_label("Class 2 up to").is_none(), "the open class has no bound to type");
        assert!(h.query_by_label("Class 2 more than 5").is_some(), "the open class is named");
        h.get_by_label("Split the widest class").click();
        h.run_steps(3);
        assert_eq!(classes(&h), (ClassMethod::Manual, vec![3.0, 5.0, open]));
    }

    /// A Shaded Relief's style pane sets its generalisation (#3145), in metres: a size smooths the
    /// heights its light reads, 0 turns it off again, and the field goes no further than the
    /// command takes. It comes after flat ground's detail and its size, which stay together.
    #[test]
    fn the_relief_pane_sets_its_generalisation() {
        use egui::accesskit::{Action, ActionData, ActionRequest, Role};
        use egui_kittest::kittest::{NodeT, Queryable};
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut app = RustGisApp::with_sample();
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let r = Raster::new("dem", 2, 2, vec![vec![0.0, 1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let id = app.session.map_mut().add_raster("dem", rustgis_engine::map::RasterLayer::from_path(r, "dem.tif"));
        app.session.active_layer = Some(id);
        app.run("raster.symbology", json!({"layer": id, "type": "shadedRelief"})).unwrap();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let layer = app.session.map().layer(id).unwrap().clone();
                raster_symbology(app, ui, &layer, &Tokens::light());
            },
            app,
        );
        h.run_steps(3);
        let generalize = |h: &egui_kittest::Harness<'_, RustGisApp>| match h.state().session.map().layer(id).and_then(|l| l.raster.as_ref())
        {
            Some(rl) => match rl.style.renderer {
                RasterRenderer::ShadedRelief { generalize, .. } => generalize,
                ref other => panic!("{other:?}"),
            },
            None => panic!("no raster"),
        };
        let set_field = |h: &mut egui_kittest::Harness<'_, RustGisApp>, label: &str, value: f64| {
            let (node, tree) = h.get_by_role_and_label(Role::SpinButton, label).accesskit_node().locate();
            h.event(egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::SetValue,
                target_tree: tree,
                target_node: node,
                data: Some(ActionData::NumericValue(value)),
            }));
            h.run_steps(3);
        };
        let set = |h: &mut egui_kittest::Harness<'_, RustGisApp>, value: f64| set_field(h, "Generalise", value);
        assert_eq!(generalize(&h), 0.0);
        set(&mut h, 120.0);
        assert_eq!(generalize(&h), 120.0);
        set(&mut h, 25_000.0);
        assert_eq!(generalize(&h), rustgis_engine::map::raster::GENERALIZE_MAX, "no further than the command takes");
        set(&mut h, 0.0);
        assert_eq!(generalize(&h), 0.0);
        // A step of the arrow keys stays in the range: egui clamps before it adds the step (and
        // rounds to it), so 0.2 less a metre would ask for -1, which the command refuses.
        let step = |h: &mut egui_kittest::Harness<'_, RustGisApp>, action: Action| {
            let (node, tree) = h.get_by_role_and_label(Role::SpinButton, "Generalise").accesskit_node().locate();
            h.event(egui::Event::AccessKitActionRequest(ActionRequest { action, target_tree: tree, target_node: node, data: None }));
            h.run_steps(3);
        };
        for (from, action, to) in [
            (0.2, Action::Decrement, 0.0),
            (rustgis_engine::map::raster::GENERALIZE_MAX - 0.4, Action::Increment, rustgis_engine::map::raster::GENERALIZE_MAX),
        ] {
            set(&mut h, from);
            assert_eq!(generalize(&h), from);
            step(&mut h, action);
            assert_eq!(generalize(&h), to, "{action:?} from {from}");
        }
        set(&mut h, 0.0);
        // Flat ground's detail turned on shows its size right below it, then Generalise.
        set_field(&mut h, "Flat-area detail", 0.5);
        let top = |h: &egui_kittest::Harness<'_, RustGisApp>, label: &str| h.get_by_role_and_label(Role::SpinButton, label).rect().min.y;
        let (detail, size, generalise) = (top(&h, "Flat-area detail"), top(&h, "Flat-area size"), top(&h, "Generalise"));
        assert!(detail < size && size < generalise, "{detail} {size} {generalise}");
    }

    /// The check box adjusts the Z factor to the scale and back, and the factor of the view shows
    /// beside it, more the further out (#5183).
    #[test]
    fn the_relief_pane_adjusts_the_z_factor_to_the_scale() {
        use egui_kittest::kittest::{NodeT, Queryable};
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut app = RustGisApp::with_sample();
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let r = Raster::new("dem", 2, 2, vec![vec![0.0, 1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let id = app.session.map_mut().add_raster("dem", rustgis_engine::map::RasterLayer::from_path(r, "dem.tif"));
        app.session.active_layer = Some(id);
        app.run("raster.symbology", json!({"layer": id, "type": "shadedRelief", "zFactor": 2})).unwrap();
        app.session.map_mut().camera.center = rustgis_engine::data::Coord::new(0.0, 0.0);
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 1400.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let layer = app.session.map().layer(id).unwrap().clone();
                egui::ScrollArea::vertical().show(ui, |ui| raster_symbology(app, ui, &layer, &Tokens::light()));
            },
            app,
        );
        h.run_steps(3);
        let shown = |h: &egui_kittest::Harness<'_, RustGisApp>| -> Option<f64> {
            let at = h.query_by_label_contains("at this scale")?;
            at.accesskit_node()
                .value()
                .or_else(|| at.accesskit_node().label())?
                .trim_start_matches('×')
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        };
        assert_eq!(shown(&h), None);
        h.get_by_label("Adjust Z factor to the scale").click();
        h.run_steps(3);
        let mut z = Vec::new();
        for res in [100_000.0, 200_000.0] {
            h.state_mut().session.map_mut().camera.res = res;
            h.run_steps(2);
            z.push(shown(&h).expect("the factor of the view"));
        }
        assert!(z[0] > 2.0 && z[1] > z[0], "{z:?}");
        // A tilted view is lit as its flat one is.
        h.state_mut().session.map_mut().camera.pitch = 50.0;
        h.run_steps(2);
        assert_eq!(shown(&h), z.last().copied());
        h.get_by_label("Adjust Z factor to the scale").click();
        h.run_steps(3);
        assert_eq!(shown(&h), None);
        assert!(
            h.state_mut().run("raster.symbology", json!({"layer": id, "type": "shadedRelief", "zPower": 1})).is_err(),
            "a power is refused once it is off"
        );
    }

    /// A value applied in the same frame as a Shaded Relief check box is clicked (a typed value
    /// committed as the pointer moves to the box) is kept: each check box, and a rock field, sends
    /// the layer's light as it is then, not as it was at the start of the frame (#3919).
    #[test]
    fn a_relief_check_box_keeps_a_value_applied_in_the_same_frame() {
        use egui::accesskit::{Action, ActionRequest, Role};
        use egui_kittest::kittest::{NodeT, Queryable};
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut app = RustGisApp::with_sample();
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let r = Raster::new("dem", 2, 2, vec![vec![0.0, 1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let id = app.session.map_mut().add_raster("dem", rustgis_engine::map::RasterLayer::from_path(r, "dem.tif"));
        app.session.active_layer = Some(id);
        app.run("raster.symbology", json!({"layer": id, "type": "shadedRelief"})).unwrap();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 1400.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let layer = app.session.map().layer(id).unwrap().clone();
                egui::ScrollArea::vertical().show(ui, |ui| raster_symbology(app, ui, &layer, &Tokens::light()));
            },
            app,
        );
        h.run_steps(3);
        let relief = |h: &egui_kittest::Harness<'_, RustGisApp>| match h.state().session.map().layer(id).and_then(|l| l.raster.as_ref()) {
            Some(rl) => rl.style.renderer.clone(),
            None => panic!("no raster"),
        };
        let azimuth = |h: &egui_kittest::Harness<'_, RustGisApp>| match relief(h) {
            RasterRenderer::ShadedRelief { azimuth, .. } => azimuth,
            other => panic!("{other:?}"),
        };
        // The azimuth typed (not committed: the field commits when it loses focus), then a press
        // and release on the control, both in one frame: the field commits as the press takes its
        // focus, and the control acts in the same frame.
        let type_into = |h: &mut egui_kittest::Harness<'_, RustGisApp>, field: &str, value: f64| {
            let (node, tree) = h.get_by_role_and_label(Role::SpinButton, field).accesskit_node().locate();
            h.event(egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Focus,
                target_tree: tree,
                target_node: node,
                data: None,
            }));
            h.run_steps(2);
            let all = egui::Modifiers { command: true, ctrl: true, ..egui::Modifiers::NONE };
            h.event(egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: all });
            h.event(egui::Event::Text(format!("{value}")));
            h.run_steps(2);
        };
        let type_azimuth = |h: &mut egui_kittest::Harness<'_, RustGisApp>, az: f64| type_into(h, "Azimuth", az);
        // What each check box sets, read from the layer.
        let ticked = |h: &egui_kittest::Harness<'_, RustGisApp>, label: &str| match relief(h) {
            RasterRenderer::ShadedRelief { balanced, rock, sun_color, shadow_color, ramp, .. } => match label {
                "Balanced light" => balanced,
                "Rock on steep slopes" => rock.is_some(),
                "Coloured light" => sun_color.is_some() && shadow_color.is_some(),
                _ => ramp.is_some(),
            },
            other => panic!("{other:?}"),
        };
        let press_and_release = |h: &mut egui_kittest::Harness<'_, RustGisApp>, at: egui::Pos2| {
            h.event(egui::Event::PointerMoved(at));
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            h.step();
            h.run_steps(3);
        };
        // A click on a plain label commits what was typed: the harness types as a user does.
        type_azimuth(&mut h, 190.0);
        // The row's label, the leftmost of what is named so: its slider and box carry the name too.
        let at = h.get_all_by_label("Altitude").map(|n| n.rect()).min_by(|a, b| a.min.x.total_cmp(&b.min.x)).map(|r| r.center());
        let at = at.expect("the Altitude row's label");
        press_and_release(&mut h, at);
        assert_eq!(azimuth(&h), 190.0, "a click elsewhere commits the value typed");
        let mut az = 200.0;
        for label in ["Balanced light", "Rock on steep slopes", "Coloured light", "Tint by elevation"] {
            let before = ticked(&h, label);
            type_azimuth(&mut h, az);
            assert_ne!(azimuth(&h), az, "{label}: typed, not yet committed");
            let at = h.get_by_role_and_label(Role::CheckBox, label).rect().center();
            press_and_release(&mut h, at);
            assert_eq!(azimuth(&h), az, "{label}: the azimuth typed is kept");
            assert_eq!(ticked(&h, label), !before, "{label}: the check box's own change applies");
            az += 10.0;
        }
        // Rock is on now: its start typed, then the azimuth committed by a click on it, keeps both.
        type_azimuth(&mut h, az);
        let at = h.get_by_role_and_label(Role::SpinButton, "From").rect().center();
        press_and_release(&mut h, at);
        assert_eq!(azimuth(&h), az, "the azimuth typed is kept when a rock field takes the focus");
        // The rock's start typed, then Rock turned off by a click on it in the same frame: the
        // rock stays off, not turned on again with its old ends by the field committing after it.
        type_into(&mut h, "From", 33.0);
        let at = h.get_by_role_and_label(Role::CheckBox, "Rock on steep slopes").rect().center();
        press_and_release(&mut h, at);
        assert!(!ticked(&h, "Rock on steep slopes"), "Rock turned off in the same frame stays off");
        // Rock turned off: in the very frame of the click, its controls (From, To and its colour)
        // aren't drawn, so none of them can send the rock, and turn it on again, in that frame.
        let at = h.get_by_role_and_label(Role::CheckBox, "Rock on steep slopes").rect().center();
        press_and_release(&mut h, at);
        assert!(ticked(&h, "Rock on steep slopes") && h.query_by_label("From").is_some(), "Rock on again, with its controls");
        let at = h.get_by_role_and_label(Role::CheckBox, "Rock on steep slopes").rect().center();
        h.event(egui::Event::PointerMoved(at));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        h.step();
        assert!(!ticked(&h, "Rock on steep slopes"), "the click turns Rock off");
        assert!(
            h.query_by_label("From").is_none() && h.query_by_label("To").is_none() && h.query_by_label("Color").is_none(),
            "no rock control in the frame Rock is turned off in"
        );
        h.run_steps(3);
        // The azimuth typed, then another renderer picked by a click on its block (the first,
        // Stretch, right below "Primary symbology") in the same frame: the layer becomes a
        // Stretch, not a Shaded Relief again by the field committing after it.
        type_azimuth(&mut h, 300.0);
        let heading = h.get_by_label("Primary symbology").rect();
        press_and_release(&mut h, egui::pos2(heading.min.x + 34.0, heading.max.y + 32.0));
        assert!(matches!(relief(&h), RasterRenderer::Stretch { .. }), "{:?}", relief(&h));
    }

    /// A Shaded Relief's style pane sets its texture (#3146), from 0 to 1, right below Generalise:
    /// a strength turns it on, the field goes no further than the command takes, an arrow key's
    /// step stays within it, Undo gives the strength before back, and 0 turns it off.
    #[test]
    fn the_relief_pane_sets_its_texture() {
        use egui::accesskit::{Action, ActionData, ActionRequest, Role};
        use egui_kittest::kittest::{NodeT, Queryable};
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut app = RustGisApp::with_sample();
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let r = Raster::new("dem", 2, 2, vec![vec![0.0, 1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let id = app.session.map_mut().add_raster("dem", rustgis_engine::map::RasterLayer::from_path(r, "dem.tif"));
        app.session.active_layer = Some(id);
        app.run("raster.symbology", json!({"layer": id, "type": "shadedRelief"})).unwrap();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let layer = app.session.map().layer(id).unwrap().clone();
                raster_symbology(app, ui, &layer, &Tokens::light());
            },
            app,
        );
        h.run_steps(3);
        let texture = |h: &egui_kittest::Harness<'_, RustGisApp>| match h.state().session.map().layer(id).and_then(|l| l.raster.as_ref()) {
            Some(rl) => match rl.style.renderer {
                RasterRenderer::ShadedRelief { texture, .. } => texture,
                ref other => panic!("{other:?}"),
            },
            None => panic!("no raster"),
        };
        let act = |h: &mut egui_kittest::Harness<'_, RustGisApp>, action: Action, data: Option<ActionData>| {
            let (node, tree) = h.get_by_role_and_label(Role::SpinButton, "Texture").accesskit_node().locate();
            h.event(egui::Event::AccessKitActionRequest(ActionRequest { action, target_tree: tree, target_node: node, data }));
            h.run_steps(3);
        };
        let set =
            |h: &mut egui_kittest::Harness<'_, RustGisApp>, value: f64| act(h, Action::SetValue, Some(ActionData::NumericValue(value)));
        assert_eq!(texture(&h), 0.0, "none by default");
        set(&mut h, 0.6);
        assert_eq!(texture(&h), 0.6);
        set(&mut h, 1.5);
        assert_eq!(texture(&h), 1.0, "no further than the command takes");
        set(&mut h, 0.995);
        act(&mut h, Action::Increment, None);
        assert_eq!(texture(&h), 1.0, "an arrow key's step stays within it");
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        h.run_steps(3);
        assert_eq!(texture(&h), 0.995, "Undo gives the strength before back");
        set(&mut h, 0.0);
        assert_eq!(texture(&h), 0.0, "0 turns it off");
        let top = |h: &egui_kittest::Harness<'_, RustGisApp>, label: &str| h.get_by_role_and_label(Role::SpinButton, label).rect().min.y;
        assert!(top(&h, "Generalise") < top(&h, "Texture"), "right below Generalise");
    }

    /// A Shaded Relief's style pane sets its flat-area detail (#3143): an amount turns it on, with
    /// the default size, and shows its size, which is set in whole cells; 0 turns it off again.
    #[test]
    fn the_relief_pane_sets_its_flat_area_detail() {
        use egui::accesskit::{Action, ActionData, ActionRequest, Role};
        use egui_kittest::kittest::{NodeT, Queryable};
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut app = RustGisApp::with_sample();
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let r = Raster::new("dem", 2, 2, vec![vec![0.0, 1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let id = app.session.map_mut().add_raster("dem", rustgis_engine::map::RasterLayer::from_path(r, "dem.tif"));
        // The pane styles the layer selected.
        app.session.active_layer = Some(id);
        app.run("raster.symbology", json!({"layer": id, "type": "shadedRelief"})).unwrap();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let layer = app.session.map().layer(id).unwrap().clone();
                raster_symbology(app, ui, &layer, &Tokens::light());
            },
            app,
        );
        h.run_steps(3);
        let flats = |h: &egui_kittest::Harness<'_, RustGisApp>| match h.state().session.map().layer(id).and_then(|l| l.raster.as_ref()) {
            Some(rl) => match rl.style.renderer {
                RasterRenderer::ShadedRelief { flats, .. } => flats,
                ref other => panic!("{other:?}"),
            },
            None => panic!("no raster"),
        };
        let set = |h: &mut egui_kittest::Harness<'_, RustGisApp>, label: &str, value: f64| {
            let (node, tree) = h.get_by_role_and_label(Role::SpinButton, label).accesskit_node().locate();
            h.event(egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::SetValue,
                target_tree: tree,
                target_node: node,
                data: Some(ActionData::NumericValue(value)),
            }));
            h.run_steps(3);
        };
        assert!(h.query_by_role_and_label(Role::SpinButton, "Flat-area size").is_none(), "no size while it is off");
        set(&mut h, "Flat-area detail", 0.7);
        assert_eq!(flats(&h), Some(Flats { amount: 0.7, size: Flats::DEFAULT.size }));
        set(&mut h, "Flat-area size", 9.6);
        assert_eq!(flats(&h), Some(Flats { amount: 0.7, size: 10 }), "a whole number of cells");
        set(&mut h, "Flat-area detail", 0.0);
        assert_eq!(flats(&h), None);
        assert!(h.query_by_role_and_label(Role::SpinButton, "Flat-area size").is_none(), "off again, no size");
    }

    /// A Shaded Relief layer on a small elevation model, changed by `edit`.
    fn relief_app(edit: impl FnOnce(&mut RustGisApp, u32)) -> (RustGisApp, u32) {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut app = RustGisApp::with_sample();
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let r = Raster::new("dem", 2, 2, vec![vec![0.0, 1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let id = app.session.map_mut().add_raster("dem", rustgis_engine::map::RasterLayer::from_path(r, "dem.tif"));
        app.session.active_layer = Some(id);
        app.run("raster.symbology", json!({"layer": id, "type": "shadedRelief"})).unwrap();
        edit(&mut app, id);
        (app, id)
    }

    /// [`relief_app`], the Symbology pane's relief rows drawn alone in a window of 420 points (#3999).
    fn relief_sliders_harness(edit: impl FnOnce(&mut RustGisApp, u32)) -> (egui_kittest::Harness<'static, RustGisApp>, u32) {
        let (app, id) = relief_app(edit);
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(420.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let layer = app.session.map().layer(id).unwrap().clone();
                raster_symbology(app, ui, &layer, &Tokens::light());
            },
            app,
        );
        h.run_steps(3);
        (h, id)
    }

    /// The relief of a layer, read back.
    fn relief_of(h: &egui_kittest::Harness<'_, RustGisApp>, id: u32) -> (f64, f64, f64, Option<f64>, bool) {
        match h.state().session.map().layer(id).and_then(|l| l.raster.as_ref()).map(|r| &r.style.renderer) {
            Some(RasterRenderer::ShadedRelief { z_factor, generalize, azimuth, ambient, balanced, .. }) => {
                (*z_factor, *generalize, *azimuth, *ambient, *balanced)
            }
            other => panic!("{other:?}"),
        }
    }

    /// Each Shaded Relief setting is a slider with its value beside it (#3999): a drag sends
    /// nothing until the slider is let go, then one `raster.symbology` with the value, one Undo
    /// step; so does a click on the rail without a move.
    #[test]
    fn a_relief_slider_sends_once_on_release_with_one_undo_step() {
        use egui::accesskit::Role;
        use egui::{Event, Modifiers, PointerButton};
        use egui_kittest::kittest::Queryable;
        let (mut h, id) = relief_sliders_harness(|_, _| {});
        let ambient = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            let (_, _, _, ambient, balanced) = relief_of(h, id);
            rustgis_engine::map::raster::relief_ambient(ambient, balanced)
        };
        let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let rail = h.get_by_role_and_label(Role::Slider, "Ambient").rect();
        assert_eq!(ambient(&h), 0.25);
        let undo_before = h.state().session.undo_depth();
        let (from, to) = (rail.lerp_inside(egui::vec2(0.25, 0.5)), rail.lerp_inside(egui::vec2(0.75, 0.5)));
        h.event(Event::PointerMoved(from));
        h.step();
        h.event(button(from, true));
        h.step();
        for i in 1..=4 {
            h.event(Event::PointerMoved(from + (to - from) * i as f32 / 4.0));
            h.step();
        }
        assert_eq!(ambient(&h), 0.25, "nothing is sent while it is held");
        h.event(button(to, false));
        h.run_steps(3);
        let dragged = ambient(&h);
        assert!((0.6..=0.9).contains(&dragged), "the value dragged to: {dragged}");
        assert_eq!(h.state().session.undo_depth(), undo_before + 1, "the drag is one step");
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        h.run_steps(3);
        assert_eq!(ambient(&h), 0.25, "one Undo takes the whole drag back");
        assert_eq!(h.state().session.undo_depth(), undo_before, "and it was one step");
        // A click on the rail, no move: one send, so one Undo step.
        let at = rail.lerp_inside(egui::vec2(0.5, 0.5));
        h.event(Event::PointerMoved(at));
        h.step();
        h.event(button(at, true));
        h.step();
        h.event(button(at, false));
        h.run_steps(3);
        let clicked = ambient(&h);
        assert!((0.4..=0.6).contains(&clicked), "the click sets its place: {clicked}");
        assert_eq!(h.state().session.undo_depth(), undo_before + 1, "the click is one step");
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        h.run_steps(3);
        assert_eq!(ambient(&h), 0.25, "one Undo takes the click back");
        assert_eq!(h.state().session.undo_depth(), undo_before, "a click is one step");
    }

    /// In the app's own frame, the pane keeps the stops (#4002) of a relief, on a ramp or grey under them, as its light is
    /// changed by a slider or a check box, and says the colours are the stops'; Tint by elevation,
    /// ticked for them, takes them off.
    #[test]
    fn relief_controls_keep_the_stops_until_the_tint_is_unticked() {
        use egui::accesskit::Role;
        use egui::{Event, Modifiers, PointerButton};
        use egui_kittest::kittest::Queryable;
        for under in [json!({"ramp": "Viridis"}), json!({"grey": true})] {
            let (mut app, id) = relief_app(|app, id| {
                let mut p = under.clone();
                p["layer"] = json!(id);
                p["type"] = json!("shadedRelief");
                app.run("raster.symbology", p).unwrap();
                let stops = json!([[0, "#000000"], [3, "#FFFFFF"]]);
                app.run("raster.symbology", json!({"layer": id, "type": "shadedRelief", "stops": stops})).unwrap();
            });
            app.ui.open_right(RightPane::Symbology);
            let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1600.0)).with_max_steps(64).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
            h.run_steps(6);
            let stops = |h: &egui_kittest::Harness<'_, RustGisApp>| {
                let rl = h.state().session.map().layer(id).and_then(|l| l.raster.as_ref()).unwrap();
                rl.style.renderer.stops().map(|s| s.at().len())
            };
            h.get_by_label_contains("Colors are set at fixed values");
            let at = h.get_by_role_and_label(Role::Slider, "Azimuth").rect().center();
            h.event(Event::PointerMoved(at));
            h.step();
            for pressed in [true, false] {
                h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
                h.step();
            }
            h.get_by_role_and_label(Role::CheckBox, "Balanced light").click();
            h.run_steps(3);
            let (_, _, azimuth, _, balanced) = relief_of(&h, id);
            assert!(azimuth < 300.0 && balanced, "both were sent: {azimuth}, {balanced}");
            assert_eq!(stops(&h), Some(2), "{under}");
            h.get_by_role_and_label(Role::CheckBox, "Tint by elevation").click();
            h.run_steps(3);
            assert_eq!(stops(&h), None, "{under}");
        }
    }

    /// A slider let go in the frame its pointer last moved takes the place it is let go at, not the
    /// one the frame before held (#3999).
    #[test]
    fn a_relief_slider_let_go_as_it_moves_takes_where_it_is_let_go() {
        use egui::accesskit::Role;
        use egui::{Event, Modifiers, PointerButton};
        use egui_kittest::kittest::Queryable;
        let (mut h, id) = relief_sliders_harness(|_, _| {});
        let ambient = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            let (_, _, _, ambient, balanced) = relief_of(h, id);
            rustgis_engine::map::raster::relief_ambient(ambient, balanced)
        };
        let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let rail = h.get_by_role_and_label(Role::Slider, "Ambient").rect();
        let (from, mid, to) =
            (rail.lerp_inside(egui::vec2(0.25, 0.5)), rail.lerp_inside(egui::vec2(0.5, 0.5)), rail.lerp_inside(egui::vec2(0.75, 0.5)));
        h.event(Event::PointerMoved(from));
        h.step();
        h.event(button(from, true));
        h.step();
        h.event(Event::PointerMoved(mid));
        h.step();
        h.event(Event::PointerMoved(to));
        h.event(button(to, false));
        h.run_steps(3);
        let set = ambient(&h);
        assert!((0.65..=0.85).contains(&set), "let go at three quarters: {set}");
    }

    /// Leaving a box with nothing typed, on a value with more decimals than the box shows, sends
    /// nothing: the box's text is cut to its decimals, which is not an edit (#3999).
    #[test]
    fn leaving_a_relief_box_unedited_keeps_its_decimals() {
        use egui::accesskit::{Action, ActionRequest, Role};
        use egui_kittest::kittest::{NodeT, Queryable};
        let (mut h, id) = relief_sliders_harness(|app, id| {
            if let Some(RasterRenderer::ShadedRelief { z_factor, .. }) =
                app.session.map_mut().layer_mut(id).and_then(|l| l.raster.as_mut()).map(|r| &mut r.style.renderer)
            {
                *z_factor = 0.0012345;
            }
        });
        let undo = h.state().session.undo_depth();
        for label in ["Z factor", "Altitude"] {
            let (node, tree) = h.get_by_role_and_label(Role::SpinButton, label).accesskit_node().locate();
            h.event(egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Focus,
                target_tree: tree,
                target_node: node,
                data: None,
            }));
            h.run_steps(3);
        }
        assert_eq!(relief_of(&h, id).0, 0.0012345, "left as it was");
        assert_eq!(h.state().session.undo_depth(), undo, "no step made");
    }

    /// Leaving a number box with no edit, on a value saved past an end of its range, sends nothing:
    /// the focus going away is not a change (#3999).
    #[test]
    fn leaving_a_relief_box_unedited_doesnt_rewrite_a_value_past_its_range() {
        use egui::accesskit::{Action, ActionRequest, Role};
        use egui_kittest::kittest::{NodeT, Queryable};
        let (mut h, id) = relief_sliders_harness(|app, id| {
            if let Some(RasterRenderer::ShadedRelief { z_factor, .. }) =
                app.session.map_mut().layer_mut(id).and_then(|l| l.raster.as_mut()).map(|r| &mut r.style.renderer)
            {
                *z_factor = 2000.0;
            }
        });
        let undo = h.state().session.undo_depth();
        let focus = |h: &mut egui_kittest::Harness<'_, RustGisApp>, label: &str| {
            let (node, tree) = h.get_by_role_and_label(Role::SpinButton, label).accesskit_node().locate();
            h.event(egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Focus,
                target_tree: tree,
                target_node: node,
                data: None,
            }));
            h.run_steps(3);
        };
        focus(&mut h, "Z factor");
        focus(&mut h, "Altitude");
        assert_eq!(relief_of(&h, id).0, 2000.0, "left as it was");
        assert_eq!(h.state().session.undo_depth(), undo, "no step made");
        // Typing the very end the value would be clamped to is an edit, and sets it.
        focus(&mut h, "Z factor");
        let all = egui::Modifiers { command: true, ctrl: true, ..egui::Modifiers::NONE };
        h.event(egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: all });
        h.event(egui::Event::Text("1000".into()));
        h.run_steps(2);
        focus(&mut h, "Altitude");
        assert_eq!(relief_of(&h, id).0, 1000.0, "the end typed is sent");
        assert_eq!(h.state().session.undo_depth(), undo + 1, "as one step");
        // A step of the arrow key and Enter in one frame is an edit too.
        focus(&mut h, "Altitude");
        let key = |key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        let altitude = |h: &egui_kittest::Harness<'_, RustGisApp>| match h
            .state()
            .session
            .map()
            .layer(id)
            .and_then(|l| l.raster.as_ref())
            .map(|r| &r.style.renderer)
        {
            Some(RasterRenderer::ShadedRelief { altitude, .. }) => *altitude,
            other => panic!("{other:?}"),
        };
        let before = altitude(&h);
        h.event(key(egui::Key::ArrowUp));
        h.event(key(egui::Key::Enter));
        h.run_steps(3);
        assert_eq!(altitude(&h), before + 0.5, "stepped and committed in one frame");
    }

    /// The Z factor slider is logarithmic and reaches 0.001 and 1000, sending them as they are,
    /// set by assistive technology (a SetValue on the slider) or dragged to the ends of its rail (#3999).
    #[test]
    fn the_relief_z_factor_slider_reaches_both_ends_and_sends_them_as_they_are() {
        use egui::accesskit::{Action, ActionData, ActionRequest, Role};
        use egui::{Event, Modifiers, PointerButton};
        use egui_kittest::kittest::{NodeT, Queryable};
        let (mut h, id) = relief_sliders_harness(|_, _| {});
        let z = |h: &egui_kittest::Harness<'_, RustGisApp>| relief_of(h, id).0;
        let set = |h: &mut egui_kittest::Harness<'_, RustGisApp>, value: f64| {
            let (node, tree) = h.get_by_role_and_label(Role::Slider, "Z factor").accesskit_node().locate();
            h.event(Event::AccessKitActionRequest(ActionRequest {
                action: Action::SetValue,
                target_tree: tree,
                target_node: node,
                data: Some(ActionData::NumericValue(value)),
            }));
            h.run_steps(3);
        };
        for (typed, sent) in [(0.001, 0.001), (1000.0, 1000.0), (5000.0, 1000.0), (0.0001, 0.001), (2.5, 2.5), (0.0014, 0.0014)] {
            set(&mut h, typed);
            assert_eq!(z(&h), sent, "{typed} set");
        }
        // Dragged to each end of the rail.
        let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let drag_to = |h: &mut egui_kittest::Harness<'_, RustGisApp>, x: f32| {
            let rail = h.get_by_role_and_label(Role::Slider, "Z factor").rect();
            let from = rail.center();
            let to = egui::pos2(x, from.y);
            h.event(Event::PointerMoved(from));
            h.step();
            h.event(button(from, true));
            h.step();
            h.event(Event::PointerMoved(to));
            h.step();
            h.event(button(to, false));
            h.run_steps(3);
        };
        let rail = h.get_by_role_and_label(Role::Slider, "Z factor").rect();
        drag_to(&mut h, rail.left() - 40.0);
        assert_eq!(z(&h), 0.001, "dragged past the left end");
        drag_to(&mut h, rail.right() + 400.0);
        assert_eq!(z(&h), 1000.0, "dragged past the right end");
        // Half way along a logarithmic rail is about 1: a click there.
        drag_to(&mut h, rail.center().x);
        assert!((0.3..=3.0).contains(&z(&h)), "the middle of the rail: {}", z(&h));
    }

    /// A value past an end of its range, as an old file may hold, is shown as it is: looking at
    /// the pane sends nothing, so it makes no Undo step and rewrites nothing (#3999).
    #[test]
    fn a_relief_value_past_an_end_is_not_rewritten_on_display() {
        let (mut h, id) = relief_sliders_harness(|app, id| {
            if let Some(RasterRenderer::ShadedRelief { z_factor, generalize, .. }) =
                app.session.map_mut().layer_mut(id).and_then(|l| l.raster.as_mut()).map(|r| &mut r.style.renderer)
            {
                *z_factor = 2000.0;
                *generalize = 20_000.0;
            }
        });
        let undo = h.state().session.undo_depth();
        h.run_steps(6);
        let (z, generalize, ..) = relief_of(&h, id);
        assert_eq!((z, generalize), (2000.0, 20_000.0), "left as they were");
        assert_eq!(h.state().session.undo_depth(), undo, "no step made");
    }
}

#[cfg(test)]
mod install_completion_tests {
    use super::*;

    /// The card's real progress control acknowledges a click before the worker finishes a read.
    #[test]
    fn install_cancel_shows_pending_state() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let install = std::sync::Arc::new(std::sync::Mutex::new(Install { done: 13_442, total: Some(20_000_000), ..Default::default() }));
        let mut h = egui_kittest::Harness::builder()
            .build_ui_state(|ui, st: &mut std::sync::Arc<std::sync::Mutex<Install>>| geolibre_install_progress(ui, st), install);
        h.run();
        assert!(h.query_by_label("Downloading… 14 KB").is_some());
        h.get_by_label("Cancel").click();
        h.run();
        assert!(h.state().lock().unwrap().cancel.load(std::sync::atomic::Ordering::Relaxed));
        assert!(h.query_by_label("Cancelling… 14 KB").is_some());
        assert!(h.get_by_label("Cancel").accesskit_node().is_disabled());
    }

    /// An install completing in the frame loop cannot replace an open tool form's feedback.
    #[test]
    fn install_completion_preserves_open_tool_failure() {
        use egui_kittest::kittest::Queryable;
        for (text, error, web) in [
            ("fixture: install failed", true, false),
            ("GeoLibre installation cancelled", false, false),
            ("fixture: manifest failed", true, true),
        ] {
            let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
            app.gp.open(Some("buffer"), &app.session);
            app.ui.right = Some(RightPane::Geoprocessing);
            let tool_error = "fixture: buffer tool failed";
            app.gp.last = Some((false, vec![tool_error.into()]));
            let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 860.0)).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    app.logic(ui.ctx());
                    app.ui(ui);
                },
                app,
            );
            h.run();
            assert!(h.query_by_label(tool_error).is_some(), "the open form shows its tool error");
            let mark = h.state().session.notice_mark();
            if web {
                let slot = crate::Slot::default();
                *slot.lock().unwrap() = Some(Err(text.into()));
                h.state_mut().gp.web_load = Some(slot);
            } else {
                h.state_mut().gp.install =
                    Some(std::sync::Arc::new(std::sync::Mutex::new(Install { result: Some(Err(text.into())), ..Default::default() })));
            }
            h.step();
            assert!(h.state().gp.install.is_none() && h.state().gp.web_load.is_none(), "the normal frame collects install completion");
            assert_eq!(h.state().gp.last, Some((false, vec![tool_error.into()])), "install completion preserves the tool result");
            assert!(h.query_by_label(tool_error).is_some(), "the tool error remains visible");
            let notices = h.state().session.notices_since(mark);
            assert_eq!(notices.iter().map(|n| (n.text.as_str(), n.error)).collect::<Vec<_>>(), [(text, error)]);
        }
    }

    /// The normal frame, with Tools closed, preserves a worker failure after a late Cancel
    /// request and reports genuine cancellation as information, each exactly once.
    #[test]
    fn closed_tools_pane_still_reports_install_failure() {
        for (text, error) in [("fixture: truncated runner", true), ("GeoLibre installation cancelled", false)] {
            let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
            app.ui.right = None;
            app.gp.install = Some(std::sync::Arc::new(std::sync::Mutex::new(Install {
                result: Some(Err(text.into())),
                cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
                ..Default::default()
            })));
            let mark = app.session.notice_mark();
            let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 800.0)).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    app.logic(ui.ctx());
                    app.ui(ui);
                },
                app,
            );
            h.step();
            assert!(h.state().gp.install.is_none());
            assert_eq!(h.state().ui.right, None);
            assert!(h.state().gp.last.is_none(), "install feedback belongs to the install card");
            assert_eq!(h.state().gp.install_error.is_some(), error, "the worker result determines whether a failure is retained");
            let notices = h.state().session.notices_since(mark);
            assert_eq!(notices.iter().map(|n| (n.text.as_str(), n.error)).collect::<Vec<_>>(), [(text, error)]);
            h.step();
            assert_eq!(h.state().session.notices_since(mark).len(), 1);
        }
    }

    /// Update (a runner older than the pinned release, #4076) waits while a tool runs, a script
    /// (or a model, in the same read queue) runs, or the Assistant has a request out: a runner
    /// switched under any of them stops its next GeoLibre step. With none of them, it can be
    /// pressed.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn update_waits_for_a_tool_a_script_or_the_assistant() {
        let mut app = RustGisApp::with_sample();
        assert!(!geolibre_runs_under_way(&app), "nothing runs");
        let run = rustgis_engine::cmd::gp::tool_start(&mut app.session, "buffer", &json!({"input": "Cities", "distance": 50})).unwrap();
        let control = rustgis_engine::analysis::control::Control::new();
        app.gp.tool_run = Some(ToolJob { id: run.id, tool: run.tool, slot: crate::Slot::default(), control, recording: None });
        assert!(geolibre_runs_under_way(&app), "a tool runs");
        app.gp.tool_run = None;
        // A script the Script pane runs off the frame (a table write), in the read queue.
        let mut queued = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        queued.run("layer.addDataText", json!({"fileName": "records.csv", "text": "n\n1\n2\n"})).unwrap();
        queued.reads_off_frame = true;
        let script = json!({"script": "edit.addField {\"table\":\"records\",\"name\":\"result\",\"type\":\"long\"}"});
        assert_eq!(crate::readjob::run(&mut queued, "script.run", script).unwrap()["started"], "Run Script");
        assert!(geolibre_runs_under_way(&queued), "a script runs");
        let mut config = rustgis_assistant::Config::from_env("custom");
        config.base_url = "https://example.test/v1".into();
        config.model = "test".into();
        let mut agent = rustgis_assistant::Agent::new(config, &app.session);
        let _request = agent.ask("Run Slope on the DEM", &app.session);
        assert!(agent.busy());
        app.assistant.agent = Some(agent);
        assert!(geolibre_runs_under_way(&app), "the Assistant has a request out");
    }

    /// While the GeoLibre install runs, Run of a built-in tool isn't held back (only a GeoLibre
    /// tool's is, which needs GeoLibre tools registered: process-wide, so not here).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_install_under_way_doesnt_hold_back_built_in_runs() {
        let mut app = RustGisApp::with_sample();
        let buffer = rustgis_engine::analysis::tool("buffer").expect("the built-in Buffer tool");
        assert!(!waits_for_geolibre_install(&app, buffer));
        app.gp.install = Some(std::sync::Arc::new(std::sync::Mutex::new(Install::default())));
        assert!(!waits_for_geolibre_install(&app, buffer), "a built-in tool runs while the install does");
    }

    /// Raster Unique Values classes in the Symbology pane expose editable colour buttons and
    /// legend label fields backed by `layer.classStyle`, using exact value keys so values that
    /// format alike (12000 and 12345) edit independently (#889).
    #[test]
    fn raster_unique_values_pane_edits_label_and_drag_commits_one_undo() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use rustgis_engine::map::raster::{RasterLayer, unique_values};
        use rustgis_engine::map::{Ramp, Rgba};

        let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("Hazard", 3, 1, vec![vec![0.0, 12000.0, 12345.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let mut rl = RasterLayer::from_path(r, "hazard.tif");
        rl.style.renderer = unique_values(rl.preview_ok("test fixture").unwrap(), 0, Ramp::Harbour);
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        let id = app.session.map_mut().add_raster("Hazard", rl);

        let mut h = egui_kittest::Harness::builder().with_size(vec2(360.0, 900.0)).with_max_steps(8).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                let layer = app.session.map().layer(id).unwrap().clone();
                let rl = layer.raster.as_ref().unwrap().clone();
                raster_class_list(app, ui, &layer, &rl, &Tokens::light());
                finish_class_color_drag(app, ui);
            },
            app,
        );
        h.run_steps(2);
        let inputs: Vec<String> = h.query_all_by_role(Role::TextInput).map(|n| n.accesskit_node().value().unwrap_or_default()).collect();
        assert_eq!(inputs, vec!["0", "12K", "12K"]);

        // Edit the third class (12345) via the TextEdit and blur it to commit: only 12345 changes.
        h.query_all_by_role(Role::TextInput).nth(2).unwrap().focus();
        h.run_steps(2);
        h.query_all_by_role(Role::TextInput).nth(2).unwrap().type_text(" High");
        h.run_steps(2);
        h.query_all_by_role(Role::TextInput).next().unwrap().focus();
        h.run_steps(2);
        let rl = h.state().session.map().layer(id).unwrap().raster.as_ref().unwrap();
        assert_eq!(rl.style.renderer.class_label_for_value(12000.0), None);
        assert_eq!(rl.style.renderer.class_label_for_value(12345.0), Some("12K High"));

        // Dragging a raster class colour previews, keeps uncommitted previews out of undo history
        // even when an external command runs mid-drag, and commits as a single undo step on release.
        let before = rl.style.clone();
        let RasterRenderer::UniqueValues { values: before_values, .. } = &before.renderer else { panic!("unique expected") };
        let orig_color = before_values[2].1;
        let preview_color = Rgba::rgb(10, 20, 30);
        let before_color = RasterClassColorBefore::capture(rl, &ClassRef::Value("12345".into())).unwrap();
        let opened = h.state().session.opened;
        let map1_id = h.state().session.map().instance_id();
        // Start drag preview and arm `class_color_drag` before running an intervening label command.
        h.state_mut()
            .session
            .map_mut()
            .layer_mut(id)
            .unwrap()
            .raster
            .as_mut()
            .unwrap()
            .set_class_style(&ClassRef::Value("12345".into()), Some(preview_color), None)
            .unwrap();
        h.state_mut().class_color_drag = Some(ClassColorDrag {
            opened,
            map: map1_id,
            layer: id,
            class: ClassRef::Value("12345".into()),
            preview: preview_color,
            params: json!({"layer": id, "value": "12345", "color": "#FF0000FF"}),
            before: ClassColorBefore::Raster(before_color.clone()),
            viewport: egui::ViewportId::ROOT,
        });
        // Run an intervening label edit mid-drag: its undo snapshot must record `orig_color`, not
        // `preview_color`, and the drag stays alive for release.
        h.state_mut().run("layer.classStyle", json!({"layer": id, "value": "12000", "label": "Mid-drag"})).unwrap();
        assert!(h.state().class_color_drag.is_some());
        let depth = h.state().session.undo_depth();
        h.step();
        let rl = h.state().session.map().layer(id).unwrap().raster.as_ref().unwrap();
        let RasterRenderer::UniqueValues { values, .. } = &rl.style.renderer else { panic!("unique expected") };
        assert_eq!(values[2].1, Rgba::rgb(255, 0, 0));
        assert_eq!(rl.style.renderer.class_label_for_value(12000.0), Some("Mid-drag"), "intervening edit survives drag release");
        assert_eq!(h.state().session.undo_depth(), depth + 1);
        // Undo #1 reverts the committed drag colour while preserving the intervening label.
        h.state_mut().run("edit.undo", json!({})).unwrap();
        let rl_undo1 = h.state().session.map().layer(id).unwrap().raster.as_ref().unwrap();
        let RasterRenderer::UniqueValues { values: u1_values, .. } = &rl_undo1.style.renderer else { panic!("unique expected") };
        assert_eq!(u1_values[2].1, orig_color, "first undo restores pre-drag class colour");
        assert_eq!(rl_undo1.style.renderer.class_label_for_value(12000.0), Some("Mid-drag"), "first undo keeps intervening label");
        // Undo #2 reverts the intervening label without restoring the uncommitted preview colour.
        h.state_mut().run("edit.undo", json!({})).unwrap();
        let rl_undo2 = h.state().session.map().layer(id).unwrap().raster.as_ref().unwrap();
        let RasterRenderer::UniqueValues { values: u2_values, .. } = &rl_undo2.style.renderer else { panic!("unique expected") };
        assert_eq!(u2_values[2].1, orig_color, "second undo never restores uncommitted preview colour");
        assert_eq!(rl_undo2.style.renderer.class_label_for_value(12000.0), None);

        // Vector colour drag follows the exact same undo-isolation guarantee: two undos after a
        // mid-drag label edit never expose the uncommitted preview colour.
        let mut pts = rustgis_engine::data::Dataset::new(
            "Sites",
            rustgis_engine::data::GeometryType::Point,
            vec![rustgis_engine::data::Field::new("kind", rustgis_engine::data::FieldType::Text)],
        );
        pts.push(
            Some(rustgis_engine::data::Geometry::Point(rustgis_engine::geom::Coord::new(0.0, 0.0))),
            vec![rustgis_engine::data::Value::Text("a".into())],
        );
        pts.push(
            Some(rustgis_engine::data::Geometry::Point(rustgis_engine::geom::Coord::new(1.0, 0.0))),
            vec![rustgis_engine::data::Value::Text("b".into())],
        );
        let vid = h.state_mut().session.map_mut().add_dataset(pts);
        h.state_mut().run("layer.symbology", json!({"layer": vid, "type": "unique", "field": "kind"})).unwrap();
        let v_before_renderer = h.state().session.map().layer(vid).unwrap().renderer.clone();
        let v_orig_fill = vector_class_fill(&v_before_renderer, &ClassRef::Value("a".into())).unwrap();
        let v_preview = Rgba::rgb(10, 20, 30);
        {
            let layer = h.state_mut().session.map_mut().layer_mut(vid).unwrap();
            let g = layer.geometry_type();
            layer
                .renderer
                .set_class_style(&ClassRef::Value("a".into()), &ClassStyle { color: Some(v_preview), ..Default::default() }, g)
                .unwrap();
        }
        h.state_mut().class_color_drag = Some(ClassColorDrag {
            opened: h.state().session.opened,
            map: map1_id,
            layer: vid,
            class: ClassRef::Value("a".into()),
            preview: v_preview,
            params: json!({"layer": vid, "value": "a", "color": "#00AA00FF"}),
            before: ClassColorBefore::Vector { renderer: Box::new(v_before_renderer), fill: Some(v_orig_fill) },
            viewport: egui::ViewportId::ROOT,
        });
        h.state_mut().run("layer.classStyle", json!({"layer": vid, "value": "b", "label": "Mid-drag vector"})).unwrap();
        h.step();
        assert_eq!(
            vector_class_fill(&h.state().session.map().layer(vid).unwrap().renderer, &ClassRef::Value("a".into())),
            Some(Rgba::rgb(0, 0xAA, 0))
        );
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(
            vector_class_fill(&h.state().session.map().layer(vid).unwrap().renderer, &ClassRef::Value("a".into())),
            Some(v_orig_fill),
            "vector first undo restores original fill"
        );
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(
            vector_class_fill(&h.state().session.map().layer(vid).unwrap().renderer, &ClassRef::Value("a".into())),
            Some(v_orig_fill),
            "vector second undo never restores uncommitted preview colour"
        );

        // Label drafts and colour drags are scoped per map: switching maps never carries an
        // uncommitted draft or colour drag onto another map's raster layer with the same id.
        let r2 =
            Raster::new("Hazard2", 3, 1, vec![vec![0.0, 12000.0, 12345.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let mut rl2 = RasterLayer::from_path(r2, "hazard2.tif");
        rl2.style.renderer = unique_values(rl2.preview_ok("test fixture").unwrap(), 0, Ramp::Harbour);
        let RasterRenderer::UniqueValues { values: map2_orig_values, .. } = &rl2.style.renderer else { panic!("unique expected") };
        let map2_orig_color = map2_orig_values[2].1;
        let mut map2 = rustgis_engine::map::Map::new("Second");
        let id2 = map2.add_raster("Hazard2", rl2);
        assert_eq!(id2, id, "both maps assign the same layer id");
        h.state_mut().session.project.maps.push(map2);

        // Start a drag on Map 1, switch active_map to Map 2, and release: Map 2 must remain
        // untouched and Map 1's preview must be cleaned up back to `orig_color`.
        h.state_mut()
            .session
            .map_mut()
            .layer_mut(id)
            .unwrap()
            .raster
            .as_mut()
            .unwrap()
            .set_class_style(&ClassRef::Value("12345".into()), Some(preview_color), None)
            .unwrap();
        h.state_mut().class_color_drag = Some(ClassColorDrag {
            opened: h.state().session.opened,
            map: map1_id,
            layer: id,
            class: ClassRef::Value("12345".into()),
            preview: preview_color,
            params: json!({"layer": id, "value": "12345", "color": "#0000FFFF"}),
            before: ClassColorBefore::Raster(before_color),
            viewport: egui::ViewportId::ROOT,
        });
        h.state_mut().session.project.active_map = 1;
        h.step();
        let map1_rl = h.state().session.project.maps[0].layer(id).unwrap().raster.as_ref().unwrap();
        let RasterRenderer::UniqueValues { values: map1_values, .. } = &map1_rl.style.renderer else { panic!("unique expected") };
        assert_eq!(map1_values[2].1, orig_color, "originating map's preview is cleaned up on cross-map release");
        let map2_rl = h.state().session.project.maps[1].layer(id2).unwrap().raster.as_ref().unwrap();
        let RasterRenderer::UniqueValues { values: map2_values, .. } = &map2_rl.style.renderer else { panic!("unique expected") };
        assert_eq!(map2_values[2].1, map2_orig_color, "newly active map is untouched by Map 1's drag");

        h.state_mut().session.project.active_map = 0;
        h.run_steps(2);
        h.query_all_by_role(Role::TextInput).next().unwrap().focus();
        h.run_steps(2);
        h.query_all_by_role(Role::TextInput).next().unwrap().type_text(" Draft");
        h.run_steps(2);
        h.state_mut().session.project.active_map = 1;
        h.run_steps(2);
        let map2_inputs: Vec<String> =
            h.query_all_by_role(Role::TextInput).map(|n| n.accesskit_node().value().unwrap_or_default()).collect();
        assert_eq!(map2_inputs[0], "0", "map 2 does not inherit map 1's uncommitted draft");
        assert_eq!(h.state().session.map().layer(id2).unwrap().raster.as_ref().unwrap().style.renderer.class_label_for_value(0.0), None);
    }

    /// Completing a delayed download (`add_landed` -> `add_download` -> `run_with_prepared`) while
    /// a raster colour-picker drag is active excludes the preview colour from the download's undo
    /// snapshot, so releasing the picker and undoing both operations never restores the preview.
    #[test]
    fn delayed_download_during_class_color_drag_keeps_preview_out_of_undo() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use rustgis_engine::map::raster::{RasterLayer, unique_values};
        use rustgis_engine::map::{Ramp, Rgba};

        let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("Hazard", 3, 1, vec![vec![0.0, 1.0, 2.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let mut rl = RasterLayer::from_path(r, "hazard.tif");
        rl.style.renderer = unique_values(rl.preview_ok("test fixture").unwrap(), 0, Ramp::Harbour);
        let RasterRenderer::UniqueValues { values: orig_values, .. } = &rl.style.renderer else { panic!("unique expected") };
        let orig_color = orig_values[1].1;
        let before_color = RasterClassColorBefore::capture(&rl, &ClassRef::Value("1".into())).unwrap();

        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        let id = app.session.map_mut().add_raster("Hazard", rl);
        let dl_id = app.session.download_started();
        let preview_color = Rgba::rgb(11, 22, 33);
        let committed_color = Rgba::rgb(200, 50, 40);

        let mut h = egui_kittest::Harness::builder().with_size(vec2(360.0, 400.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                finish_class_color_drag(app, ui);
            },
            app,
        );

        let opened = h.state().session.opened;
        let map_id = h.state().session.map().instance_id();
        h.state_mut()
            .session
            .map_mut()
            .layer_mut(id)
            .unwrap()
            .raster
            .as_mut()
            .unwrap()
            .set_class_style(&ClassRef::Value("1".into()), Some(preview_color), None)
            .unwrap();
        h.state_mut().class_color_drag = Some(ClassColorDrag {
            opened,
            map: map_id,
            layer: id,
            class: ClassRef::Value("1".into()),
            preview: preview_color,
            params: json!({"layer": id, "value": "1", "color": committed_color.hex8()}),
            before: ClassColorBefore::Raster(before_color),
            viewport: egui::ViewportId::ROOT,
        });

        let color_of_1 = |app: &RustGisApp| -> Rgba {
            let rl = app.session.map().layer(id).unwrap().raster.as_ref().unwrap();
            let RasterRenderer::UniqueValues { values, .. } = &rl.style.renderer else { panic!("unique expected") };
            values[1].1
        };

        // Complete the download while the colour picker is still held.
        h.state_mut().add_landed(
            crate::serviceui::Landed {
                id: dl_id,
                url: "https://example.com/points.csv".into(),
                params: json!({"name": "Downloaded"}),
                origin: None,
            },
            b"name,lon,lat\nA,10,50\n".to_vec(),
        );
        assert!(h.state().session.map().layer_by_name("Downloaded").is_some(), "download added");
        assert!(h.state().class_color_drag.is_some(), "unrelated download keeps the drag active");
        assert_eq!(color_of_1(h.state()), preview_color, "live preview stays visible while dragging");

        // Release the colour picker so the drag commits as its own undo step.
        h.step();
        assert_eq!(color_of_1(h.state()), committed_color);

        // First undo reverts the colour pick; second undo reverts the download without restoring
        // the uncommitted preview colour.
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(color_of_1(h.state()), orig_color, "first undo restores pre-drag colour");
        assert!(h.state().session.map().layer_by_name("Downloaded").is_some());

        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert!(h.state().session.map().layer_by_name("Downloaded").is_none(), "second undo reverts download");
        assert_eq!(color_of_1(h.state()), orig_color, "second undo never restores uncommitted preview colour");
    }

    /// A background tool that lands while a class colour is dragged (`poll_tool_run` ->
    /// `finish_gp`) keeps the preview colour out of its Undo step (#4604): after the release,
    /// Undo twice leaves the colour the one from before the drag.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn tool_landing_during_class_color_drag_keeps_preview_out_of_undo() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use rustgis_engine::map::raster::{RasterLayer, unique_values};
        use rustgis_engine::map::{Ramp, Rgba};

        let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("Hazard", 3, 1, vec![vec![0.0, 1.0, 2.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let mut rl = RasterLayer::from_path(r, "hazard.tif");
        rl.style.renderer = unique_values(rl.preview_ok("test fixture").unwrap(), 0, Ramp::Harbour);
        let RasterRenderer::UniqueValues { values: orig_values, .. } = &rl.style.renderer else { panic!("unique expected") };
        let orig_color = orig_values[1].1;
        let before_color = RasterClassColorBefore::capture(&rl, &ClassRef::Value("1".into())).unwrap();

        let mut app = RustGisApp::with_sample();
        let id = app.session.map_mut().add_raster("Hazard", rl);
        let run = rustgis_engine::cmd::gp::tool_start(&mut app.session, "buffer", &json!({"input": "Cities", "distance": 50})).unwrap();
        let job_id = run.id;
        let control = rustgis_engine::analysis::control::Control::stoppable();
        let done = run.run(&control);
        let slot = crate::Slot::default();
        *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(done);
        app.gp.tool_run = Some(ToolJob { id: job_id, tool: "buffer", slot, control, recording: None });
        let layers = app.session.map().layers.len();
        let preview_color = Rgba::rgb(11, 22, 33);
        let committed_color = Rgba::rgb(200, 50, 40);

        let mut h = egui_kittest::Harness::builder().with_size(vec2(360.0, 400.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                finish_class_color_drag(app, ui);
            },
            app,
        );
        let opened = h.state().session.opened;
        let map_id = h.state().session.map().instance_id();
        h.state_mut()
            .session
            .map_mut()
            .layer_mut(id)
            .unwrap()
            .raster
            .as_mut()
            .unwrap()
            .set_class_style(&ClassRef::Value("1".into()), Some(preview_color), None)
            .unwrap();
        h.state_mut().class_color_drag = Some(ClassColorDrag {
            opened,
            map: map_id,
            layer: id,
            class: ClassRef::Value("1".into()),
            preview: preview_color,
            params: json!({"layer": id, "value": "1", "color": committed_color.hex8()}),
            before: ClassColorBefore::Raster(before_color),
            viewport: egui::ViewportId::ROOT,
        });
        let color_of_1 = |app: &RustGisApp| -> Rgba {
            let rl = app.session.map().layer(id).unwrap().raster.as_ref().unwrap();
            let RasterRenderer::UniqueValues { values, .. } = &rl.style.renderer else { panic!("unique expected") };
            values[1].1
        };

        // The tool lands while the picker is still held.
        poll_tool_run(h.state_mut(), &egui::Context::default());
        assert!(h.state().gp.tool_run.is_none(), "the run landed");
        assert_eq!(h.state().session.map().layers.len(), layers + 1, "the tool's layer was added");
        assert!(h.state().class_color_drag.is_some(), "the drag stays active");
        assert_eq!(color_of_1(h.state()), preview_color, "the live preview stays visible");

        // Release: the drag commits as its own step.
        h.step();
        assert_eq!(color_of_1(h.state()), committed_color);
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(color_of_1(h.state()), orig_color, "first undo restores the pre-drag colour");
        assert_eq!(h.state().session.map().layers.len(), layers + 1);
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(h.state().session.map().layers.len(), layers, "second undo takes the tool back");
        assert_eq!(color_of_1(h.state()), orig_color, "second undo never restores the preview colour");
    }

    /// Desktop autosave recovery copies serialize committed class colours rather than any live
    /// drag preview, while keeping the preview visible in the live project.
    #[test]
    fn desktop_autosave_excludes_pending_class_color_preview() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use rustgis_engine::map::raster::{RasterLayer, unique_values};
        use rustgis_engine::map::{Ramp, Rgba};
        use std::cell::RefCell;
        use std::rc::Rc;

        #[derive(Clone, Default)]
        struct CapturingStore(Rc<RefCell<Vec<rustgis_engine::Project>>>);

        impl crate::RecoveryStore for CapturingStore {
            fn write(&self, project: rustgis_engine::Project, _about: crate::Recovery) {
                self.0.borrow_mut().push(project);
            }
            fn clear(&self) {}
            fn flush_for(&self, _wait: web_time::Duration) {}
            fn pending(&self) -> Option<crate::Recovery> {
                None
            }
            fn waiting(&self) -> usize {
                0
            }
            fn read_pending(&self) -> Result<String, String> {
                Err("none".into())
            }
            fn discard_pending(&self) {}
            fn adopt_pending(&self) {}
            fn take_error(&self) -> Option<String> {
                None
            }
        }

        let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("Land", 2, 1, vec![vec![1.0, 2.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let mut rl = RasterLayer::from_path(r, "land.tif");
        rl.style.renderer = unique_values(rl.preview_ok("test fixture").unwrap(), 0, Ramp::Harbour);
        let RasterRenderer::UniqueValues { values: orig_values, .. } = &rl.style.renderer else { panic!("unique expected") };
        let orig_color = orig_values[0].1;
        let before_color = RasterClassColorBefore::capture(&rl, &ClassRef::Value("1".into())).unwrap();

        let store = CapturingStore::default();
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        app.services.recovery = Some(Box::new(store.clone()));
        app.autosave.minutes = 1;
        let id = app.session.map_mut().add_raster("Land", rl);
        // Make the project dirty so autosave is eligible to write.
        app.run("layer.classStyle", json!({"layer": id, "value": "2", "label": "Water"})).unwrap();
        assert!(app.session.dirty());

        // Arm a live preview colour without committing.
        let preview_color = Rgba::rgb(12, 34, 56);
        app.session
            .map_mut()
            .layer_mut(id)
            .unwrap()
            .raster
            .as_mut()
            .unwrap()
            .set_class_style(&ClassRef::Value("1".into()), Some(preview_color), None)
            .unwrap();
        app.class_color_drag = Some(ClassColorDrag {
            opened: app.session.opened,
            map: app.session.map().instance_id(),
            layer: id,
            class: ClassRef::Value("1".into()),
            preview: preview_color,
            params: json!({"layer": id, "value": "1", "color": "#FF0000FF"}),
            before: ClassColorBefore::Raster(before_color),
            viewport: egui::ViewportId::ROOT,
        });

        let mut h = egui_kittest::Harness::builder().with_size(vec2(200.0, 200.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                crate::autosave::tick(app, ui.ctx());
            },
            app,
        );
        h.step();

        let copies = store.0.borrow();
        assert_eq!(copies.len(), 1, "autosave wrote a recovery copy");
        let saved_rl = copies[0].maps[0].layer(id).unwrap().raster.as_ref().unwrap();
        let RasterRenderer::UniqueValues { values: saved_values, .. } = &saved_rl.style.renderer else {
            panic!("unique expected");
        };
        assert_eq!(saved_values[0].1, orig_color, "recovery copy contains committed pre-drag colour");

        let live_rl = h.state().session.map().layer(id).unwrap().raster.as_ref().unwrap();
        let RasterRenderer::UniqueValues { values: live_values, .. } = &live_rl.style.renderer else {
            panic!("unique expected");
        };
        assert_eq!(live_values[0].1, preview_color, "live project keeps the preview visible");
    }

    /// Switching a Classify raster's band or breaks cancels an active colour drag and discards
    /// any open label draft instead of applying them to the new band's class at the same index,
    /// while a label-only edit on the same band keeps the colour drag alive.
    #[test]
    fn classify_band_change_cancels_color_drag_and_discards_label_draft() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use rustgis_engine::map::Rgba;
        use rustgis_engine::map::raster::RasterLayer;

        let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new(
            "Multi",
            4,
            1,
            vec![vec![0.0, 10.0, 20.0, 30.0], vec![100.0, 200.0, 300.0, 400.0]],
            gt,
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        let rl = RasterLayer::from_path(r, "multi.tif");
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        let id = app.session.map_mut().add_raster("Multi", rl);
        app.run("raster.symbology", json!({"layer": id, "type": "classify", "band": 1, "classes": 3})).unwrap();

        let mut h = egui_kittest::Harness::builder().with_size(vec2(360.0, 600.0)).with_max_steps(8).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                let layer = app.session.map().layer(id).unwrap().clone();
                let rl = layer.raster.as_ref().unwrap().clone();
                raster_class_list(app, ui, &layer, &rl, &Tokens::light());
                finish_class_color_drag(app, ui);
            },
            app,
        );
        h.run_steps(2);

        // Part 1: Colour drag on Classify index 0 (no override yet): label edit on index 1 keeps
        // the drag active, whereas switching to band 2 (also with no override on index 0) cancels
        // it so release never writes the old pick onto band 2.
        let before =
            RasterClassColorBefore::capture(h.state().session.map().layer(id).unwrap().raster.as_ref().unwrap(), &ClassRef::Index(0))
                .unwrap();
        let preview = Rgba::rgb(10, 20, 30);
        h.state_mut()
            .session
            .map_mut()
            .layer_mut(id)
            .unwrap()
            .raster
            .as_mut()
            .unwrap()
            .set_class_style(&ClassRef::Index(0), Some(preview), None)
            .unwrap();
        h.state_mut().class_color_drag = Some(ClassColorDrag {
            opened: h.state().session.opened,
            map: h.state().session.map().instance_id(),
            layer: id,
            class: ClassRef::Index(0),
            preview,
            params: json!({"layer": id, "index": 0, "color": "#FF0000FF"}),
            before: ClassColorBefore::Raster(before),
            viewport: egui::ViewportId::ROOT,
        });
        h.state_mut().run("layer.classStyle", json!({"layer": id, "index": 1, "label": "Mid"})).unwrap();
        assert!(h.state().class_color_drag.is_some(), "label-only edit on same band keeps Classify colour drag alive");

        h.state_mut().run("raster.symbology", json!({"layer": id, "type": "classify", "band": 2, "classes": 3})).unwrap();
        assert!(h.state().class_color_drag.is_none(), "switching band cancels Classify colour drag");
        h.step();
        let rl_after = h.state().session.map().layer(id).unwrap().raster.as_ref().unwrap();
        let RasterRenderer::Classify { band, class_colors, .. } = &rl_after.style.renderer else {
            panic!("classify expected");
        };
        assert_eq!(*band, 1);
        assert!(class_colors.is_empty(), "band 2 class 0 did not receive band 1's dragged colour");

        // Part 2: Open label draft on band 2 class 0, then externally switch back to band 1:
        // blurring must not write band 2's draft onto band 1's class 0.
        h.run_steps(2);
        h.query_all_by_role(Role::TextInput).next().unwrap().focus();
        h.run_steps(2);
        h.query_all_by_role(Role::TextInput).next().unwrap().type_text(" Band2Draft");
        h.run_steps(2);
        h.state_mut().run("raster.symbology", json!({"layer": id, "type": "classify", "band": 1, "classes": 3})).unwrap();
        h.run_steps(2);
        h.query_all_by_role(Role::TextInput).nth(1).unwrap().focus();
        h.run_steps(2);
        let rl_band1 = h.state().session.map().layer(id).unwrap().raster.as_ref().unwrap();
        assert_eq!(rl_band1.style.renderer.class_label_for_index(0), None, "band 2 draft was not written to band 1");
    }

    /// A Colormap raster with >256 distinct values (stats.categories == None) still displays a
    /// bounded editable class list and omitted-class notice in the Symbology pane without masking.
    #[test]
    fn large_unmasked_colormap_shows_bounded_editable_list_and_omitted_notice() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use rustgis_engine::map::raster::{MAX_UNIQUE_VALUES, RasterLayer};

        let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 1.0, pixel_height: -1.0 };
        let pal: Vec<[u8; 4]> = (0..300usize).map(|i| [(i % 256) as u8, 120, 200, 255]).collect();
        let vals: Vec<f32> = (0..300u16).map(f32::from).collect();
        let r = Raster::new("BigPal", 300, 1, vec![vals], gt, Crs::LonLat, None, ColorHint::Palette(pal), "UInt16").unwrap();
        assert!(r.bands[0].stats.categories.is_none());
        let mut rl = RasterLayer::from_path(r, "bigpal.tif");
        rl.style.renderer = RasterRenderer::colormap();
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        let id = app.session.map_mut().add_raster("BigPal", rl);

        let mut h = egui_kittest::Harness::builder().with_size(vec2(360.0, 900.0)).with_max_steps(8).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                let layer = app.session.map().layer(id).unwrap().clone();
                let rl = layer.raster.as_ref().unwrap().clone();
                raster_class_list(app, ui, &layer, &rl, &Tokens::light());
            },
            app,
        );
        h.run_steps(2);
        assert_eq!(h.query_all_by_role(Role::TextInput).count(), MAX_UNIQUE_VALUES);
        assert!(
            h.query_by_label("44 more classes aren't listed: the list's limit doesn't change how they're drawn").is_some(),
            "omitted-class notice is shown for entries beyond the list cap"
        );
        // Editing the first listed entry commits through `layer.classStyle`.
        h.query_all_by_role(Role::TextInput).next().unwrap().focus();
        h.run_steps(2);
        h.query_all_by_role(Role::TextInput).next().unwrap().type_text(" Water");
        h.run_steps(2);
        h.query_all_by_role(Role::TextInput).nth(1).unwrap().focus();
        h.run_steps(2);
        let rl = h.state().session.map().layer(id).unwrap().raster.as_ref().unwrap();
        assert_eq!(rl.style.renderer.class_label_for_value(0.0), Some("0 Water"));
    }

    /// Focusing a raster class label without typing (or leaving a draft open when an external
    /// command changes that class's label) must not overwrite the newer committed label on blur,
    /// while normal edits with an unchanged baseline still commit on blur.
    #[test]
    fn raster_label_blur_does_not_overwrite_external_label_edit() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        use rustgis_engine::map::Ramp;
        use rustgis_engine::map::raster::{RasterLayer, unique_values};

        let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("Classes", 2, 1, vec![vec![1.0, 2.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let mut rl = RasterLayer::from_path(r, "classes.tif");
        rl.style.renderer = unique_values(rl.preview_ok("test fixture").unwrap(), 0, Ramp::Harbour);
        let mut app = RustGisApp::new(Session::new(rustgis_engine::Project::default()));
        let id = app.session.map_mut().add_raster("Classes", rl);

        let mut h = egui_kittest::Harness::builder().with_size(vec2(360.0, 400.0)).with_max_steps(8).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                let layer = app.session.map().layer(id).unwrap().clone();
                let rl = layer.raster.as_ref().unwrap().clone();
                raster_class_list(app, ui, &layer, &rl, &Tokens::light());
            },
            app,
        );
        h.run_steps(2);

        // Case 1: focus class 2 without typing, external command labels it "Low", then blur.
        h.query_all_by_role(Role::TextInput).nth(1).unwrap().focus();
        h.run_steps(2);
        h.state_mut().run("layer.classStyle", json!({"layer": id, "value": "2", "label": "Low"})).unwrap();
        h.query_all_by_role(Role::TextInput).next().unwrap().focus();
        h.run_steps(2);
        let rl = h.state().session.map().layer(id).unwrap().raster.as_ref().unwrap();
        assert_eq!(rl.style.renderer.class_label_for_value(2.0), Some("Low"), "untouched focus blur keeps external label");

        // Case 2: focus class 2, type a draft, external command relabels it "Medium", then blur.
        h.query_all_by_role(Role::TextInput).nth(1).unwrap().focus();
        h.run_steps(2);
        h.query_all_by_role(Role::TextInput).nth(1).unwrap().type_text(" Draft");
        h.run_steps(2);
        h.state_mut().run("layer.classStyle", json!({"layer": id, "value": "2", "label": "Medium"})).unwrap();
        h.query_all_by_role(Role::TextInput).next().unwrap().focus();
        h.run_steps(2);
        let rl = h.state().session.map().layer(id).unwrap().raster.as_ref().unwrap();
        assert_eq!(rl.style.renderer.class_label_for_value(2.0), Some("Medium"), "newer external label invalidates stale draft");

        // Case 3: normal edit when baseline has not changed still commits on blur.
        h.query_all_by_role(Role::TextInput).nth(1).unwrap().focus();
        h.run_steps(2);
        h.query_all_by_role(Role::TextInput).nth(1).unwrap().type_text(" Plus");
        h.run_steps(2);
        h.query_all_by_role(Role::TextInput).next().unwrap().focus();
        h.run_steps(2);
        let rl = h.state().session.map().layer(id).unwrap().raster.as_ref().unwrap();
        assert_eq!(rl.style.renderer.class_label_for_value(2.0), Some("Medium Plus"));
    }

    /// `ParamKind::LineLayer` accepts only polyline layers, and `SizeByDraft` populates values
    /// from the field range scan while dropping stale results when features are edited (#2643).
    #[test]
    fn line_layer_chooser_and_size_by_draft_range_scan() {
        let mut app = RustGisApp::with_sample();
        let map = app.session.map();
        let rivers = map.layer_by_name("Rivers").unwrap();
        let cities = map.layer_by_name("Cities").unwrap();
        let countries = map.layer_by_name("Countries").unwrap();
        assert!(takes_layer(ParamKind::LineLayer, rivers));
        assert!(!takes_layer(ParamKind::LineLayer, cities));
        assert!(!takes_layer(ParamKind::LineLayer, countries));
        // Background range scan returns actual numeric min/max of Cities' first numeric field.
        let cities_id = cities.id;
        let pop_field = cities.dataset.fields.iter().find(|f| f.ty.is_numeric()).unwrap().name.clone();
        let pop_fi = cities.dataset.field_index(&pop_field).unwrap();
        let snap = cities.dataset.features.column_snapshot(pop_fi);
        let expected = scan_numeric_range(&snap, None).expect("Cities numeric field has a range");
        assert!(expected.1 > expected.0, "expected real numeric range, got {expected:?}");
        // Cancelled scan returns None cleanly.
        let cancel = std::sync::atomic::AtomicBool::new(true);
        assert!(scan_numeric_range(&snap, Some(&cancel)).is_none());
        // Overflowing numeric span (e.g. -1e308..1e308 where `hi - lo` is infinite) is rejected
        // so Size-by keeps usable 0..100 defaults (#5064).
        let mut extreme = rustgis_engine::data::Dataset::new(
            "Extreme",
            rustgis_engine::data::GeometryType::Point,
            vec![rustgis_engine::data::Field::new("v", rustgis_engine::data::FieldType::Double)],
        );
        extreme.push(None, vec![rustgis_engine::data::Value::Float(-1e308)]);
        extreme.push(None, vec![rustgis_engine::data::Value::Float(1e308)]);
        assert!(scan_numeric_range(&extreme.features.column_snapshot(0), None).is_none());
        // Parallel chunk scan over >= SIZE_BY_PARALLEL_MIN_ROWS matches 1-thread output bit for
        // bit, including signed-zero normalization when -0.0 and +0.0 appear in different chunks.
        let mut big = rustgis_engine::data::Dataset::new(
            "Big",
            rustgis_engine::data::GeometryType::Point,
            vec![rustgis_engine::data::Field::new("v", rustgis_engine::data::FieldType::Double)],
        );
        for i in 0..(SIZE_BY_PARALLEL_MIN_ROWS + 500) {
            let v = match i {
                0 => -0.0,
                5000 => 0.0,
                _ => (i as f64) * 0.5,
            };
            big.push(None, vec![rustgis_engine::data::Value::Float(v)]);
        }
        let big_snap = big.features.column_snapshot(0);
        let serial = scan_numeric_range_with_threads(&big_snap, None, 1);
        let parallel = scan_numeric_range_with_threads(&big_snap, None, 4);
        assert_eq!(serial.map(|(a, b)| (a.to_bits(), b.to_bits())), parallel.map(|(a, b)| (a.to_bits(), b.to_bits())));
        assert_eq!(
            serial.map(|(a, b)| (a.to_bits(), b.to_bits())),
            Some((0.0_f64.to_bits(), (((SIZE_BY_PARALLEL_MIN_ROWS + 499) as f64) * 0.5).to_bits()))
        );
        assert!(scan_numeric_range_with_threads(&big_snap, Some(&cancel), 4).is_none());
        // A pending SizeByDraft drops a stale scan result if the layer's features changed.
        let stale_rows = app.session.map().layer(cities_id).unwrap().dataset.features.allocation_key();
        let stale_slot = std::sync::Arc::new(std::sync::Mutex::new(Some(Some((1.0, 2.0)))));
        app.run("edit.setValue", json!({"layer": cities_id, "row": 0, "field": pop_field, "value": 999_999_999.0})).unwrap();
        let fresh_rows = app.session.map().layer(cities_id).unwrap().dataset.features.allocation_key();
        assert!(!stale_rows.ptr_eq(&fresh_rows));
        let pending_id = egui::Id::unique(("size_by_pending", app.session.map().layer(cities_id).unwrap().instance_id()));
        let mut h = egui_kittest::Harness::builder().with_size(vec2(360.0, 300.0)).with_max_steps(8).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                let layer = app.session.map().layer(cities_id).unwrap().clone();
                size_by_rows(app, ui, &layer, &Tokens::light());
            },
            app,
        );
        h.ctx.data_mut(|d| {
            d.insert_temp(
                pending_id,
                SizeByDraft {
                    base: None,
                    by: rustgis_engine::map::symbol_by::SizeBy {
                        field: pop_field.clone(),
                        min: 0.0,
                        max: 100.0,
                        min_size: 4.0,
                        max_size: 24.0,
                        scaling: rustgis_engine::map::symbol_by::SizeScaling::Area,
                        legend_values: Vec::new(),
                    },
                    rows: stale_rows,
                    touched: false,
                    scan: Some(stale_slot),
                    cancel: None,
                },
            );
        });
        h.step();
        // Wait for the fresh background scan to land and verify it does NOT adopt the stale (1, 2) range.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            h.step();
            let draft = h.ctx.data(|d| d.get_temp::<SizeByDraft>(pending_id)).unwrap();
            if draft.scan.is_none() {
                assert_ne!((draft.by.min, draft.by.max), (1.0, 2.0), "stale scan must be discarded after feature edit");
                assert!(
                    draft.by.max >= 999_999_999.0,
                    "fresh scan must reflect the edited feature value: {:?}",
                    (draft.by.min, draft.by.max)
                );
                break;
            }
            assert!(std::time::Instant::now() < end, "fresh size-by range scan never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: background size-by range scan lands asynchronously
        }
    }
}
