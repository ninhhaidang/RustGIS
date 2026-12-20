//! The Infographics pane's charts (#3678): **Chart this layer…** on a layer's card makes a chart
//! of that layer using grouped bars or pairs of numeric fields. The scope is the whole
//! layer, or the features in view. A chart stays in the pane's Charts section, above the overview,
//! until its own close button removes it: panning, or the overview working itself out again,
//! leaves it. Charts last for the session and aren't saved with the project.
//!
//! Each chart is read by `info.chart`, on a thread of its own on the desktop, with the status
//! bar's progress and Cancel, one chart at a time. A chart of the whole layer is read again when
//! the data change; one of the view, when the view changes too, once the pointer lets go of the
//! map.

use egui::{Color32, Sense, Ui, vec2};
use serde_json::{Value, json};

use crate::RustGisApp;
use crate::theme::{Tokens, semibold};

/// The statistics a chart's value can be, by `info.chart`'s code.
const STATISTICS: [&str; 5] = ["count", "sum", "mean", "min", "max"];

/// A statistic's name in the current language, in logical order, by its code.
fn statistic_name(code: &str) -> &'static str {
    match code {
        "count" => tl_raw!("Count"),
        "sum" => tl_raw!("Sum"),
        "mean" => tl_raw!("Mean"),
        "min" => tl_raw!("Minimum"),
        "max" => tl_raw!("Maximum"),
        _ => "",
    }
}

/// How long the view stands still, in seconds, before a chart of the view is read again.
const STILL: f64 = 0.3;

/// The most bars a chart in the pane has, the last one gathering the rest: the pane is narrow.
const BARS: usize = 10;

/// What a chart shows: asked of `info.chart` as it is.
#[derive(Clone, PartialEq)]
struct Asked {
    /// The map the layer is in, by its instance: the chart shows while that map does.
    map: u64,
    /// The layer, by its id and by its instance (a layer that takes a removed one's id is another).
    layer: u32,
    instance: u64,
    /// The layer's name when the chart was made, shown once the layer is gone.
    name: String,
    axes: Option<(String, String)>,
    group: String,
    statistic: &'static str,
    /// The numeric field the statistic is of; not read by a count.
    field: String,
    in_view: bool,
}

impl Asked {
    fn params(&self) -> Value {
        if let Some((x, y)) = &self.axes {
            return json!({"form":"scatter","layer":self.layer,"x":x,"y":y,"scope":if self.in_view {"view"} else {"layer"}});
        }
        let field = (self.statistic != "count").then_some(self.field.as_str());
        json!({"layer": self.layer, "group": self.group, "statistic": self.statistic, "field": field,
            "scope": if self.in_view { "view" } else { "layer" }, "bars": BARS})
    }

    /// Its title, of the layer as it is named now (`name`).
    fn title(&self, name: &str) -> String {
        if let Some((x, y)) = &self.axes {
            return crate::i18n::fmt("{layer}: {y} vs {x}", &[("layer", name), ("x", x), ("y", y)]);
        }
        if self.statistic == "count" {
            crate::i18n::fmt("{layer}: count by {group}", &[("layer", name), ("group", &self.group)])
        } else {
            crate::i18n::fmt(
                "{layer}: {statistic} of {field} by {group}",
                &[("layer", name), ("statistic", statistic_name(self.statistic)), ("field", &self.field), ("group", &self.group)],
            )
        }
    }
}

/// What a chart was read for: it is read again when any of it changes. Of the layer itself, not
/// the session's revision, which every command moves, `info.chart` too.
#[derive(Clone)]
struct Key {
    /// The rows read, by their allocation: an edit to a value, or a row added or deleted, stops
    /// it matching ([`rustgis_engine::data::Features::allocation_key`]).
    rows: std::sync::Weak<rustgis_engine::data::Table>,
    fields: Vec<rustgis_engine::data::Field>,
    query: Option<String>,
    /// The coordinate system its coordinates are in: Define Projection changes where they are,
    /// and so what is in view, without changing a row.
    crs: rustgis_engine::data::raster::Crs,
    /// The view, for a chart of the features in view: the camera and the view's size.
    view: Option<[f64; 7]>,
}

impl Key {
    fn of(app: &RustGisApp, l: &rustgis_engine::map::Layer, asked: &Asked) -> Key {
        Key {
            rows: l.dataset.features.allocation_key(),
            fields: l.dataset.fields.clone(),
            query: l.definition_query.clone(),
            crs: l.dataset.coord_crs(),
            view: view_of(app, asked),
        }
    }

    /// Whether `l` and the view are still what it was read for.
    fn holds(&self, app: &RustGisApp, l: &rustgis_engine::map::Layer, asked: &Asked) -> bool {
        l.dataset.features.allocation_key().ptr_eq(&self.rows)
            && l.dataset.fields == self.fields
            && l.definition_query == self.query
            && l.dataset.coord_crs() == self.crs
            && view_of(app, asked) == self.view
    }
}

/// The view a chart of the features in view reads; none for a chart of the whole layer.
fn view_of(app: &RustGisApp, asked: &Asked) -> Option<[f64; 7]> {
    asked.in_view.then(|| view(app))
}

/// The view: the camera, turned and tilted as it is, and the view's size.
fn view(app: &RustGisApp) -> [f64; 7] {
    let cam = app.session.map().camera;
    let (w, h) = app.session.view_size;
    [cam.center.x, cam.center.y, cam.res, cam.bearing, cam.pitch, w, h]
}

/// The request id while the pane is asking `info.chart`, so that what the command answers is a chart's
/// ([`landed`]); run by anyone else, it is theirs alone. The browser reads in place and asks no one.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) fn asking(app: &RustGisApp) -> Option<u64> {
    app.ws.charts.asking
}

#[derive(Clone)]
struct Chart {
    id: u64,
    asked: Asked,
    key: Option<Key>,
    /// What `info.chart` answered, or why it didn't; none until its first read lands.
    shown: Option<Result<Value, String>>,
}

/// The form open on a layer's card, as filled in so far.
struct Form {
    asked: Asked,
    /// The chart it edits; none while it makes a new one.
    editing: Option<u64>,
}

/// The charts of the Infographics pane, and the form that makes or edits one.
#[derive(Default)]
pub struct InfoCharts {
    charts: Vec<Chart>,
    form: Option<Form>,
    next: u64,
    /// The chart whose read is under way, and what was asked for it: charts are read one at a time.
    reading: Option<(u64, Asked)>,
    /// The pane is asking `info.chart` now: only then is the answer, or why there is none, a
    /// chart's ([`asking`]). The command is anyone's to run, and another's failure isn't a chart's.
    asking: Option<u64>,
    /// Last request issued, retained when the project changes.
    generation: u64,
    /// The view as last seen and when (the frame's time, in seconds): a chart of the view is read
    /// once the view has stood still for [`STILL`], not at each step of a zoom or a flight.
    view: Option<([f64; 7], f64)>,
    /// The project the charts are of: another one starts with none, as its layers' ids start again.
    opened: u64,
}

impl InfoCharts {
    /// How many charts the pane holds, for tests.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.charts.len()
    }
}

/// The layer a chart is of, while the map shown still has it.
fn live<'a>(app: &'a RustGisApp, asked: &Asked) -> Option<&'a rustgis_engine::map::Layer> {
    let map = app.session.map();
    map.layer(asked.layer).filter(|l| map.instance_id() == asked.map && l.instance_id() == asked.instance)
}

/// Whether `answer` is `info.chart`'s for `asked`: an answer to another request (a read that
/// outlived what it was asked for, say) is not this chart's.
fn answers(answer: &Value, asked: &Asked) -> bool {
    if let Some((x, y)) = &asked.axes {
        return answer["form"] == "scatter"
            && answer["layerId"] == asked.layer
            && answer["x"] == x.as_str()
            && answer["y"] == y.as_str()
            && answer["scope"] == if asked.in_view { "view" } else { "layer" };
    }
    let field = (asked.statistic != "count").then_some(asked.field.as_str());
    answer["layerId"].as_u64() == Some(u64::from(asked.layer))
        && answer["group"].as_str() == Some(asked.group.as_str())
        && answer["statistic"].as_str() == Some(asked.statistic)
        && answer["field"].as_str() == field
        && answer["scope"].as_str() == Some(if asked.in_view { "view" } else { "layer" })
}

/// Keeps what `info.chart` answered for the chart that asked (on a thread of its own on the
/// desktop, so here as it lands), or why it never ran.
pub(crate) fn landed(app: &mut RustGisApp, request: u64, landed: crate::Landed) {
    if request != app.ws.charts.generation {
        return;
    }
    let Some((id, sent)) = app.ws.charts.reading.take() else { return };
    let shown = match landed {
        crate::Landed::Ran(answer) => answer,
        crate::Landed::NotRun(why) => Err(why),
    };
    // Only the pane's own run lands here ([`asking`]), so the read is over whatever it answered:
    // left waiting, no chart would be read again. An answer that isn't to what was sent is not
    // shown as the chart's: the chart says so and offers to try again.
    let shown = match shown {
        Ok(answer) if !answers(&answer, &sent) => Err(tl!("The answer was to another request.").to_string()),
        shown => shown,
    };
    // A chart edited while it was read asks something else by now: this answer isn't its own, and
    // it is read again, having no key.
    if let Some(chart) = app.ws.charts.charts.iter_mut().find(|c| c.id == id && c.asked == sent) {
        chart.shown = Some(shown);
    }
}

/// Asks `info.chart` for the first chart that is out of date, when none is being read.
fn refresh(app: &mut RustGisApp, ui: &Ui) {
    if app.ws.charts.opened != app.session.opened {
        app.ws.charts = InfoCharts {
            opened: app.session.opened,
            next: app.ws.charts.next,
            generation: app.ws.charts.generation,
            ..InfoCharts::default()
        };
    }
    // A view that moves (a drag, the wheel, a flight) is read once it has stood still a moment,
    // not at each step: every read goes over the layer.
    let (now, seen) = (ui.input(|i| i.time), view(app));
    if app.ws.charts.view.is_none_or(|(v, _)| v != seen) {
        app.ws.charts.view = Some((seen, now));
    }
    let still = app.ws.charts.view.is_some_and(|(_, since)| now - since >= STILL) && !ui.input(|i| i.pointer.any_down());
    if app.ws.charts.reading.is_some() {
        return;
    }
    // Only the charts of the map shown: another map's wait until it is shown again.
    let due = app.ws.charts.charts.iter().enumerate().find_map(|(at, c)| {
        let l = live(app, &c.asked)?;
        let settled = c.key.as_ref().is_some_and(|k| k.holds(app, l, &c.asked));
        // A chart of the view waits for the view to stand still; those after it don't wait for it.
        (!settled && (still || !c.asked.in_view)).then(|| (at, Key::of(app, l, &c.asked), c.asked.params()))
    });
    // A chart of the view is looked at again once the view stands still.
    if !still && app.ws.charts.charts.iter().any(|c| c.asked.in_view && live(app, &c.asked).is_some()) {
        ui.ctx().request_repaint_after(web_time::Duration::from_secs_f64(STILL));
    }
    let Some((at, key, params)) = due else { return };
    if let Some(chart) = app.ws.charts.charts.get_mut(at) {
        chart.key = Some(key);
        app.ws.charts.reading = Some((chart.id, chart.asked.clone()));
    }
    // On the desktop the read starts on its thread and lands through `landed` (its start answers
    // `started`, which has no bars); read here, or refused, it is kept now.
    app.ws.charts.generation += 1;
    let request = app.ws.charts.generation;
    app.ws.charts.asking = Some(request);
    let answer = app.run("info.chart", params);
    app.ws.charts.asking = None;
    match answer {
        Ok(answer) if answer.get("bars").is_some() || answer.get("points").is_some() => {
            landed(app, request, crate::Landed::Ran(Ok(answer)))
        }
        Ok(_) => {}
        Err(e) => landed(app, request, crate::Landed::Ran(Err(e))),
    }
}

fn close_chart(app: &mut RustGisApp, id: u64) {
    if app.ws.charts.reading.as_ref().is_some_and(|(chart, _)| *chart == id) {
        app.ws.charts.reading = None;
        #[cfg(not(target_arch = "wasm32"))]
        app.reads.cancel_info_chart(app.ws.charts.generation);
    }
    app.ws.charts.charts.retain(|c| c.id != id);
    if app.ws.charts.form.as_ref().is_some_and(|f| f.editing == Some(id)) {
        app.ws.charts.form = None;
    }
}

/// The Charts section: each chart made, above the overview. Nothing while there is none.
pub fn section(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    refresh(app, ui);
    // A chart shows with its map: one of another map of the project is kept for when that map is shown.
    let map = app.session.map().instance_id();
    if !app.ws.charts.charts.iter().any(|c| c.asked.map == map) {
        return;
    }
    ui.label(egui::RichText::new(tl!("Charts")).font(semibold(12.5)));
    let (mut edit, mut close, mut again) = (None, None, None);
    let editing = app.ws.charts.form.as_ref().and_then(|f| f.editing);
    for at in 0..app.ws.charts.charts.len() {
        let Some(chart) = app.ws.charts.charts.get(at) else { break };
        if chart.asked.map != map {
            continue;
        }
        egui::Frame::NONE.fill(t.canvas).corner_radius(8).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
            let Some(chart) = app.ws.charts.charts.get(at) else { return };
            let id = chart.id;
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                let name = live(app, &chart.asked).map_or(chart.asked.name.as_str(), |l| l.name.as_str());
                ui.label(egui::RichText::new(chart.asked.title(name)).font(semibold(13.0)));
                if live(app, &chart.asked).is_some() && editing != Some(id) && ui.small_button(tl!("Edit chart")).clicked() {
                    edit = Some(chart.id);
                }
                if crate::widgets::icon_button(ui, "close", tl!("Remove this chart")).clicked() {
                    close = Some(chart.id);
                }
            });
            if body(app, ui, t, chart) {
                again = Some(id);
            }
            // Edited where it is, so the form is in sight of the chart it changes.
            if editing == Some(id) {
                form(app, ui);
            }
        });
        ui.add_space(6.0);
    }
    if let Some(id) = close {
        close_chart(app, id);
        ui.ctx().request_repaint();
    }
    if let Some(chart) = again.and_then(|id| app.ws.charts.charts.iter_mut().find(|c| c.id == id)) {
        (chart.key, chart.shown) = (None, None);
    }
    if let Some(chart) = edit.and_then(|id| app.ws.charts.charts.iter().find(|c| c.id == id)) {
        app.ws.charts.form = Some(Form { asked: chart.asked.clone(), editing: Some(chart.id) });
    }
    ui.label(egui::RichText::new(tl!("Overview")).font(semibold(12.5)));
}

/// A chart's card under its title: its scope and bars, or why it has none. Whether **Try again**
/// was clicked, which a chart that failed or was cancelled offers.
fn body(app: &RustGisApp, ui: &mut Ui, t: &Tokens, chart: &Chart) -> bool {
    let dim = |ui: &mut Ui, text: String| ui.label(egui::RichText::new(text).small().color(t.text_dim));
    if live(app, &chart.asked).is_none() {
        dim(ui, tl!("This layer is no longer in the map. Remove this chart, or undo to bring the layer back.").to_string());
        return false;
    }
    let answer = match &chart.shown {
        None => {
            dim(ui, tl!("Reading…").to_string());
            return false;
        }
        Some(Err(why)) => {
            crate::diagnosticlog::error_line(ui, why, |text| text.small().color(Color32::from_rgb(0xC0, 0x30, 0x30)));
            return ui.small_button(tl!("Try again")).clicked();
        }
        Some(Ok(answer)) => answer,
    };
    let features = answer["features"].as_u64().unwrap_or(0).to_string();
    let scope = if chart.asked.in_view {
        crate::i18n::fmt("In view · {n} features", &[("n", &features)])
    } else {
        crate::i18n::fmt("Whole layer · {n} features", &[("n", &features)])
    };
    dim(ui, scope);
    if let Some((x, y)) = &chart.asked.axes {
        // No feature in scope says so, as the bars do, rather than that no pair had numbers.
        if answer["features"].as_u64() == Some(0) {
            dim(ui, if chart.asked.in_view { tl!("No features in view.") } else { tl!("No features to chart.") }.to_string());
        } else {
            scatter(ui, t, answer, x, y);
        }
        return false;
    }
    let bars = answer["bars"].as_array().map(Vec::as_slice).unwrap_or_default();
    if bars.is_empty() {
        dim(ui, if chart.asked.in_view { tl!("No features in view.") } else { tl!("No features to chart.") }.to_string());
    }
    // The last bar gathers those past the limit: often far the largest, it would leave the others
    // too short to compare, so they are measured against the largest of their own, and it is drawn
    // dimmer, no longer than the room. (A value that reads "Other" and comes last is drawn so too.)
    let gathers = |at: usize, b: &Value| at + 1 == bars.len() && bars.len() > 1 && b["label"] == rustgis_engine::map::layout::CHART_OTHER;
    // Bars are measured from zero, the longest the largest size: one below zero is as long as its size.
    let size = |b: &Value| b["value"].as_f64().map_or(0.0, f64::abs);
    let max = bars.iter().enumerate().filter(|(at, b)| !gathers(*at, b)).map(|(_, b)| size(b)).fold(0.0, f64::max);
    for (at, b) in bars.iter().enumerate() {
        let v = b["value"].as_f64().unwrap_or(0.0);
        let share = if max > 0.0 { (size(b) / max).min(1.0) as f32 } else { 0.0 };
        let fill = if gathers(at, b) { t.text_dim } else { t.accent };
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(80.0, 10.0), Sense::hover());
            ui.painter().rect_filled(egui::Rect::from_min_size(r.min, vec2(80.0 * share, 10.0)), 2.0, fill);
            let value = rustgis_engine::map::symbology::fmt_num(v);
            ui.label(egui::RichText::new(format!("{} ({value})", b["label"].as_str().unwrap_or(""))).small());
        });
    }
    if let Some(n) = answer["noNumber"].as_u64().filter(|n| *n > 0) {
        dim(ui, crate::i18n::fmt("{n} features with no number in the field are left out.", &[("n", &n.to_string())]));
    }
    if let Some(n) = answer["outOfRange"].as_u64().filter(|n| *n > 0) {
        dim(ui, crate::i18n::fmt("{n} bars past a number's range are left out.", &[("n", &n.to_string())]));
    }
    false
}

/// Draws finite pairs in increasing X and upward Y, with constant axes centered.
fn scatter(ui: &mut Ui, t: &Tokens, answer: &Value, x: &str, y: &str) {
    let pairs = answer["points"].as_array().into_iter().flatten().filter_map(|p| Some((p.get(0)?.as_f64()?, p.get(1)?.as_f64()?)));
    if let Some(n) = answer["skipped"].as_u64().filter(|v| *v > 0) {
        ui.small(crate::i18n::fmt("Skipped rows with missing or non-finite values: {n}", &[("n", &n.to_string())]));
    }
    let Some((a, b)) = pairs.clone().next() else {
        ui.small(tl!("No numeric pairs to chart."));
        return;
    };
    let (xmin, xmax, ymin, ymax) =
        pairs.clone().fold((a, a, b, b), |(lo, hi, low, high), (x, y)| (lo.min(x), hi.max(x), low.min(y), high.max(y)));
    let axis = |v: f64, lo: f64, hi: f64| -> f32 {
        if lo == hi {
            0.5
        } else if (hi - lo).is_finite() {
            ((v - lo) / (hi - lo)) as f32
        } else {
            ((v * 0.5 - lo * 0.5) / (hi * 0.5 - lo * 0.5)) as f32
        }
    };
    ui.small(crate::i18n::fmt("Y · {field}", &[("field", y)]));
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 124.0), Sense::hover());
    let plot = egui::Rect::from_min_max(rect.min + vec2(36.0, 7.0), rect.max - vec2(15.0, 18.0));
    if !plot.is_positive() {
        ui.small(crate::i18n::fmt("X · {field}", &[("field", x)]));
        return;
    }
    let paint = ui.painter();
    let font = egui::FontId::proportional(10.0);
    for frac in [0.0_f32, 0.5, 1.0] {
        let f = f64::from(frac);
        let fmt = rustgis_engine::map::symbology::fmt_num;
        if ymin != ymax || frac == 0.5 {
            paint.text(
                egui::pos2(plot.left() - 4.0, plot.bottom() - frac * plot.height()),
                egui::Align2::RIGHT_CENTER,
                fmt(ymin * (1.0 - f) + ymax * f),
                font.clone(),
                t.text_dim,
            );
        }
        if xmin != xmax || frac == 0.5 {
            paint.text(
                egui::pos2(plot.left() + frac * plot.width(), plot.bottom() + 3.0),
                egui::Align2::CENTER_TOP,
                fmt(xmin * (1.0 - f) + xmax * f),
                font.clone(),
                t.text_dim,
            );
        }
        let yy = egui::lerp(plot.y_range(), frac);
        paint.line_segment([egui::pos2(plot.left(), yy), egui::pos2(plot.right(), yy)], (0.5, t.text_dim));
    }
    paint.line_segment([plot.left_top(), plot.left_bottom()], (1.0, t.text_dim));
    for (a, b) in pairs {
        paint.circle_filled(
            egui::pos2(plot.left() + axis(a, xmin, xmax) * plot.width(), plot.bottom() - axis(b, ymin, ymax) * plot.height()),
            3.5,
            t.accent,
        );
    }
    ui.small(crate::i18n::fmt("X · {field}", &[("field", x)]));
}

/// On the overview's card of layer `id`: **Chart this layer…**, and the form it opens there to
/// make a chart. (A chart is edited in its own card.)
pub fn offer(app: &mut RustGisApp, ui: &mut Ui, id: u32) {
    let map = app.session.map().instance_id();
    let Some((instance, name)) = app.session.map().layer(id).map(|l| (l.instance_id(), l.name.clone())) else { return };
    let name = name.as_str();
    let open = app.ws.charts.form.as_ref().is_some_and(|f| f.editing.is_none() && (f.asked.layer, f.asked.instance) == (id, instance));
    if !open {
        if ui.button(tl!("Chart this layer…")).clicked() {
            let Some(l) = app.session.map().layer(id) else { return };
            // Of fields of one name, `info.chart` reads the first: only that one is started on.
            let ds = &l.dataset;
            let fields: Vec<_> = ds.fields.iter().enumerate().filter(|(i, f)| ds.reads_field(*i, &f.name)).map(|(_, f)| f).collect();
            // Grouped by the first field that isn't a number, as the overview's bars are.
            let group = fields.iter().find(|f| !f.ty.is_numeric() && !f.name.eq_ignore_ascii_case("name")).or(fields.first());
            let field = fields.iter().find(|f| f.ty.is_numeric()).map(|f| f.name.clone()).unwrap_or_default();
            let Some(group) = group.map(|f| f.name.clone()) else {
                app.session.notify(crate::i18n::fmt("{layer} has no fields to chart", &[("layer", name)]), true);
                return;
            };
            let asked =
                Asked { map, layer: id, instance, name: name.to_string(), axes: None, group, statistic: "count", field, in_view: false };
            app.ws.charts.form = Some(Form { asked, editing: None });
        }
        return;
    }
    form(app, ui);
}

/// The open form: the field to group by, the value and the scope, then Cancel and Add chart, or
/// Save for a chart being edited. Nothing once its layer is gone.
fn form(app: &mut RustGisApp, ui: &mut Ui) {
    let Some((id, name)) = app.ws.charts.form.as_ref().and_then(|f| live(app, &f.asked)).map(|l| (l.id, l.name.clone())) else {
        app.ws.charts.form = None;
        return;
    };
    let name = name.as_str();
    // Of fields of one name, `info.chart` reads the first: only that one is listed.
    let (mut groups, mut numbers): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    for (i, f) in app.session.map().layer(id).map(|l| l.dataset.fields.as_slice()).unwrap_or_default().iter().enumerate() {
        let first = app.session.map().layer(id).and_then(|l| l.dataset.field_index(&f.name)) == Some(i);
        if first {
            groups.push(f.name.clone());
            if f.ty.is_numeric() {
                numbers.push(f.name.clone());
            }
        }
    }
    let Some(form) = app.ws.charts.form.as_mut() else { return };
    let asked = &mut form.asked;
    ui.separator();
    ui.label(egui::RichText::new(crate::i18n::fmt("Chart {layer}", &[("layer", name)])).font(semibold(12.5)));
    ui.horizontal_wrapped(|ui| {
        if ui.selectable_label(asked.axes.is_none(), tl!("Bar")).clicked() {
            asked.axes = None;
        }
        if ui.add_enabled(!numbers.is_empty(), egui::Button::selectable(asked.axes.is_some(), tl!("Scatter"))).clicked()
            && asked.axes.is_none()
            && let Some(first) = numbers.first()
        {
            asked.axes = Some((first.clone(), numbers.get(1).unwrap_or(first).clone()));
        }
    });
    if let Some((x, y)) = &mut asked.axes {
        for (id, label, axis) in [("info_chart_x", tl!("X field"), x), ("info_chart_y", tl!("Y field"), y)] {
            ui.horizontal_wrapped(|ui| {
                ui.label(label);
                egui::ComboBox::from_id_salt(id).selected_text(axis.as_str()).show_ui(ui, |ui| {
                    for n in &numbers {
                        ui.selectable_value(axis, n.clone(), n.as_str());
                    }
                });
            });
        }
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.label(tl!("Group by"));
            egui::ComboBox::from_id_salt("info_chart_group").selected_text(asked.group.as_str()).show_ui(ui, |ui| {
                for g in &groups {
                    ui.selectable_value(&mut asked.group, g.clone(), g.as_str());
                }
            });
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(tl!("Value"));
            let shown = crate::i18n::display(statistic_name(asked.statistic));
            egui::ComboBox::from_id_salt("info_chart_statistic").selected_text(shown).show_ui(ui, |ui| {
                for code in STATISTICS {
                    // Only a count reads no number.
                    ui.add_enabled_ui(code == "count" || !numbers.is_empty(), |ui| {
                        ui.selectable_value(&mut asked.statistic, code, crate::i18n::display(statistic_name(code)))
                            .on_disabled_hover_text(tl!("This layer has no numeric field"));
                    });
                }
            });
            if asked.statistic != "count" {
                ui.label(tl!("of"));
                egui::ComboBox::from_id_salt("info_chart_field").selected_text(asked.field.as_str()).show_ui(ui, |ui| {
                    for n in &numbers {
                        ui.selectable_value(&mut asked.field, n.clone(), n.as_str());
                    }
                });
            }
        });
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(tl!("Scope"));
        ui.selectable_value(&mut asked.in_view, false, tl!("Whole layer"));
        ui.selectable_value(&mut asked.in_view, true, tl!("In view"));
    });
    let editing = form.editing;
    let (mut done, mut cancel) = (false, false);
    ui.horizontal_wrapped(|ui| {
        cancel = ui.button(tl!("Cancel")).clicked();
        done = ui.button(if editing.is_some() { tl!("Save") } else { tl!("Add chart") }).clicked();
    });
    if cancel {
        app.ws.charts.form = None;
    } else if done && let Some(form) = app.ws.charts.form.take() {
        save(app, form);
    }
}

/// Saves `form`: a new chart, or the chart it edits, which is read again as it asks now.
fn save(app: &mut RustGisApp, form: Form) {
    let charts = &mut app.ws.charts;
    match form.editing.and_then(|id| charts.charts.iter_mut().find(|c| c.id == id)) {
        // Read again as changed: what it showed was of the request before, so it goes now, and
        // so does a read of that request still under way (as when the chart is closed), so it
        // doesn't hold back this chart's read and every other's until it lands.
        Some(chart) => {
            (chart.asked, chart.key, chart.shown) = (form.asked, None, None);
            if charts.reading.as_ref().is_some_and(|(reading, _)| *reading == chart.id) {
                charts.reading = None;
                #[cfg(not(target_arch = "wasm32"))]
                app.reads.cancel_info_chart(charts.generation);
            }
        }
        None => {
            charts.next += 1;
            charts.charts.push(Chart { id: charts.next, asked: form.asked, key: None, shown: None });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;

    type Window<'a> = egui_kittest::Harness<'a, RustGisApp>;

    /// The sample project's window with the Infographics pane open, its reads made where asked.
    fn window<'a>() -> Window<'a> {
        window_stepping(0.25)
    }

    /// [`window`], each frame `dt` seconds long.
    fn window_stepping<'a>(dt: f32) -> Window<'a> {
        let mut app = RustGisApp::with_sample();
        app.run("ui.pane.infographics", Value::Null).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).with_step_dt(dt).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(3);
        h
    }

    /// Clicks the first control labelled `label`, and draws what it changes.
    fn click(h: &mut Window, label: &str) {
        h.get_all_by_label(label).next().unwrap_or_else(|| panic!("no {label}")).click();
        h.run_steps(3);
    }

    /// The features the chart at `at` shows it read; none while it has no answer.
    fn features(h: &Window, at: usize) -> Option<u64> {
        h.state().ws.charts.charts[at].shown.as_ref()?.as_ref().ok()?["features"].as_u64()
    }

    fn zoom(h: &mut Window, extent: [f64; 4]) {
        h.state_mut().session.run("map.zoomToExtent", &json!({"extent": extent})).unwrap();
        h.run_steps(3);
    }

    #[test]
    fn adding_scatter_displays_the_completed_point_read() {
        let mut h = window();
        click(&mut h, "Chart this layer…");
        click(&mut h, "Scatter");
        click(&mut h, "Add chart");
        let answer = h.state().ws.charts.charts[0].shown.as_ref().expect("completed read").as_ref().unwrap();
        assert!(answer["points"].as_array().is_some_and(|p| !p.is_empty()));
        assert!(h.state().ws.charts.reading.is_none());
    }

    #[test]
    fn chart_this_layer_adds_a_chart_that_stays_when_the_view_moves() {
        let mut h = window();
        assert!(h.query_by_label("Charts").is_none(), "no Charts section before a chart is made");
        click(&mut h, "Chart this layer…");
        click(&mut h, "Add chart");
        assert_eq!(h.state().ws.charts.len(), 1);
        assert!(h.query_by_label("Charts").is_some());
        let whole = features(&h, 0).expect("read");
        assert!(h.query_by_label(&format!("Whole layer · {whole} features")).is_some());
        // The view moves: the overview is worked out again, the chart stays as it is.
        zoom(&mut h, [-10.0, 35.0, 30.0, 60.0]);
        assert_eq!((h.state().ws.charts.len(), features(&h, 0)), (1, Some(whole)));
    }

    #[test]
    fn a_chart_of_the_view_is_read_again_when_the_view_moves() {
        let mut h = window();
        click(&mut h, "Chart this layer…");
        click(&mut h, "In view");
        click(&mut h, "Add chart");
        let world = features(&h, 0).expect("read");
        zoom(&mut h, [-10.0, 35.0, 30.0, 60.0]);
        let europe = features(&h, 0).expect("read again");
        assert!(europe < world, "{europe} in view of {world}");
        assert!(h.query_by_label(&format!("In view · {europe} features")).is_some());
    }

    #[test]
    fn a_chart_with_nothing_in_view_says_so_and_stays() {
        let mut h = window();
        click(&mut h, "Chart this layer…");
        click(&mut h, "In view");
        click(&mut h, "Add chart");
        // The open Pacific: no feature of any sample layer.
        zoom(&mut h, [-140.0, -50.0, -139.0, -49.0]);
        assert_eq!((h.state().ws.charts.len(), features(&h, 0)), (1, Some(0)));
        assert!(h.query_by_label("No features in view.").is_some());
    }

    #[test]
    fn a_scatter_with_nothing_in_view_says_so() {
        let mut h = window();
        click(&mut h, "Chart this layer…");
        click(&mut h, "Scatter");
        click(&mut h, "In view");
        click(&mut h, "Add chart");
        zoom(&mut h, [-140.0, -50.0, -139.0, -49.0]);
        assert_eq!((h.state().ws.charts.len(), features(&h, 0)), (1, Some(0)));
        assert!(h.query_by_label("No features in view.").is_some());
        assert!(h.query_by_label("No numeric pairs to chart.").is_none());
    }

    #[test]
    fn editing_a_chart_changes_it_in_place_and_cancel_leaves_it() {
        let mut h = window();
        click(&mut h, "Chart this layer…");
        click(&mut h, "Add chart");
        let whole = features(&h, 0);
        click(&mut h, "Edit chart");
        click(&mut h, "In view");
        click(&mut h, "Cancel");
        assert!(!h.state().ws.charts.charts[0].asked.in_view, "Cancel keeps the chart as it was");
        zoom(&mut h, [-10.0, 35.0, 30.0, 60.0]);
        click(&mut h, "Edit chart");
        click(&mut h, "In view");
        click(&mut h, "Save");
        assert_eq!(h.state().ws.charts.len(), 1, "Save changes the chart, it doesn't add one");
        assert!(features(&h, 0).expect("read as saved") < whole.expect("read"));
    }

    #[test]
    fn its_close_button_removes_a_chart() {
        let mut h = window();
        click(&mut h, "Chart this layer…");
        click(&mut h, "Add chart");
        click(&mut h, "Remove this chart");
        assert_eq!(h.state().ws.charts.len(), 0);
        assert!(h.query_by_label("Charts").is_none());
    }

    #[test]
    fn a_chart_whose_layer_is_removed_says_so_until_the_layer_is_back() {
        let mut h = window();
        click(&mut h, "Chart this layer…");
        click(&mut h, "Add chart");
        let layer = h.state().ws.charts.charts[0].asked.layer;
        h.state_mut().session.run("layer.remove", &json!({"layer": layer})).unwrap();
        h.run_steps(3);
        assert_eq!(h.state().ws.charts.len(), 1);
        assert!(h.query_by_label_contains("This layer is no longer in the map.").is_some());
        h.state_mut().session.run("edit.undo", &Value::Null).unwrap();
        h.run_steps(3);
        assert!(h.query_by_label_contains("This layer is no longer in the map.").is_none());
    }

    /// Every command moves the session's revision, `info.chart` too: a chart that read its layer
    /// isn't read again until its layer or its view changes.
    #[test]
    fn a_chart_that_was_read_is_not_read_again_while_nothing_changes() {
        let mut h = window();
        click(&mut h, "Chart this layer…");
        click(&mut h, "In view");
        click(&mut h, "Add chart");
        assert!(features(&h, 0).is_some(), "read once");
        let revision = h.state().session.revision;
        h.run_steps(8);
        assert_eq!(h.state().session.revision, revision, "no command ran");
        assert!(h.state().ws.charts.reading.is_none());
    }

    /// Turning the map changes what is in view without moving its center or zoom.
    #[test]
    fn a_chart_of_the_view_is_read_again_when_the_map_turns() {
        let mut h = window();
        click(&mut h, "Chart this layer…");
        click(&mut h, "In view");
        click(&mut h, "Add chart");
        assert!(features(&h, 0).is_some(), "read once");
        h.state_mut().session.run("map.setBearing", &json!({"bearing": 45})).unwrap();
        let revision = h.state().session.revision;
        h.run_steps(8);
        assert!(h.state().session.revision > revision, "read again for the turned view");
        assert!(features(&h, 0).is_some());
    }

    #[test]
    fn a_chart_is_kept_for_its_map_while_another_map_is_shown() {
        let mut h = window();
        click(&mut h, "Chart this layer…");
        click(&mut h, "Add chart");
        let first = h.state().session.map().name.clone();
        h.state_mut().session.run("map.new", &json!({"name": "Second"})).unwrap();
        h.run_steps(3);
        assert!(h.query_by_label("Charts").is_none(), "the chart is of the other map");
        h.state_mut().session.run("map.activate", &json!({"name": first})).unwrap();
        h.run_steps(3);
        assert_eq!(h.state().ws.charts.len(), 1);
        assert!(h.query_by_label("Charts").is_some());
    }

    /// Two layers of one name each have a card: the button on a card charts that card's layer.
    #[test]
    fn chart_this_layer_charts_the_layer_of_its_card_among_layers_of_one_name() {
        let mut h = window();
        let ids: Vec<u32> = h.state().session.map().layers.iter().filter(|l| !l.is_raster() && !l.graphics).map(|l| l.id).collect();
        let (first, second) = (ids[0], ids[1]);
        let name = h.state().session.map().layer(first).unwrap().name.clone();
        h.state_mut().session.run("layer.rename", &json!({"layer": second, "name": name})).unwrap();
        h.run_steps(3);
        // The cards come in the layers' order: the second button is the second layer's.
        h.get_all_by_label("Chart this layer…").nth(1).unwrap().click();
        h.run_steps(3);
        click(&mut h, "Add chart");
        assert_eq!(h.state().ws.charts.charts[0].asked.layer, second);
    }

    #[test]
    fn a_chart_that_failed_offers_to_try_again() {
        let mut h = window();
        click(&mut h, "Chart this layer…");
        click(&mut h, "Add chart");
        h.state_mut().ws.charts.charts[0].shown = Some(Err("the chart was cancelled".into()));
        h.run_steps(3);
        assert!(h.query_by_label("the chart was cancelled").is_some());
        click(&mut h, "Try again");
        assert!(features(&h, 0).is_some());
    }

    /// The window with its reads made on a thread of their own, as the desktop app makes them.
    fn desktop_window<'a>() -> Window<'a> {
        let mut h = window();
        h.state_mut().reads_off_frame = true;
        h
    }

    /// Draws frames until no chart is being read, failing past a minute.
    fn landed_all(h: &mut Window) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        h.run_steps(2);
        while h.state().ws.charts.reading.is_some() || h.state().ws.charts.charts.iter().any(|c| c.shown.is_none()) {
            assert!(std::time::Instant::now() < end, "the chart never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the read thread's chart to land
            h.run_steps(1);
        }
    }

    #[test]
    fn a_chart_read_on_its_own_thread_lands_in_its_card() {
        let mut h = desktop_window();
        click(&mut h, "Chart this layer…");
        click(&mut h, "Add chart");
        landed_all(&mut h);
        let whole = features(&h, 0).expect("landed");
        assert!(h.query_by_label(&format!("Whole layer · {whole} features")).is_some());
        // Settled: no further read starts while nothing changes.
        h.run_steps(8);
        assert!(h.state().ws.charts.reading.is_none());
    }

    #[test]
    fn closing_a_chart_releases_its_read_and_late_answers_leave_the_next_chart_alone() {
        let mut h = window();
        click(&mut h, "Chart this layer…");
        click(&mut h, "Add chart");
        let app = h.state_mut();
        app.reads_off_frame = true;
        let charts = &mut app.ws.charts;
        let first = &mut charts.charts[0];
        let same_query = first.shown.take().unwrap().unwrap();
        first.key = None;
        let first_id = first.id;
        let mut second = first.clone();
        charts.next += 1;
        second.id = charts.next;
        charts.charts.push(second);

        // Run pane refreshes without pumping the desktop landing queue.
        egui::__run_test_ui(|ui| refresh(app, ui));
        let old = app.ws.charts.generation;
        assert_eq!(app.ws.charts.reading.as_ref().unwrap().0, first_id);
        close_chart(app, first_id);
        egui::__run_test_ui(|ui| refresh(app, ui));
        let current = app.ws.charts.generation;
        assert_ne!(current, old);
        for stale in [crate::Landed::NotRun("cancelled".into()), crate::Landed::Ran(Ok(same_query))] {
            landed(app, old, stale);
            assert_eq!(app.ws.charts.reading.as_ref().unwrap().0, app.ws.charts.next);
            assert!(app.ws.charts.charts[0].shown.is_none());
        }
        landed_all(&mut h);
        assert!(features(&h, 0).is_some());
    }

    #[test]
    fn saving_a_chart_while_it_is_read_releases_that_read_and_the_edited_chart_is_read() {
        let mut h = window();
        click(&mut h, "Chart this layer…");
        click(&mut h, "Add chart");
        let app = h.state_mut();
        app.reads_off_frame = true;
        let first = &mut app.ws.charts.charts[0];
        let same_query = first.shown.take().unwrap().unwrap();
        first.key = None;
        let id = first.id;
        let mut asked = first.asked.clone();

        // A read under way, not landed: the queue isn't pumped.
        egui::__run_test_ui(|ui| refresh(app, ui));
        let old = app.ws.charts.generation;
        assert_eq!(app.ws.charts.reading.as_ref().map(|r| r.0), Some(id));
        assert!(!asked.field.is_empty(), "the layer has a numeric field");
        asked.statistic = "sum";
        save(app, Form { asked: asked.clone(), editing: Some(id) });
        assert!(app.ws.charts.reading.is_none(), "the read of the request before is let go");
        // The edited chart is read at once, before the read before lands.
        egui::__run_test_ui(|ui| refresh(app, ui));
        assert_ne!(app.ws.charts.generation, old);
        assert_eq!(app.ws.charts.reading.as_ref().map(|r| (r.0, r.1.statistic)), Some((id, asked.statistic)));
        // Its late answer changes nothing.
        landed(app, old, crate::Landed::Ran(Ok(same_query)));
        assert_eq!(app.ws.charts.reading.as_ref().map(|r| r.0), Some(id));
        assert!(app.ws.charts.charts[0].shown.is_none());
        landed_all(&mut h);
        assert!(features(&h, 0).is_some());
    }

    /// A chart saved with another request while its read is under way drops that read's answer
    /// and is read again as it asks now; the charts go on being read after it.
    #[test]
    fn a_chart_edited_while_it_is_read_is_read_again_as_edited() {
        let mut h = desktop_window();
        click(&mut h, "Chart this layer…");
        click(&mut h, "Add chart");
        landed_all(&mut h);
        zoom(&mut h, [-10.0, 35.0, 30.0, 60.0]);
        let whole = features(&h, 0).expect("landed");
        // As Save leaves it, with a read of the request before still under way.
        let state = h.state_mut();
        let before = state.ws.charts.charts[0].asked.clone();
        state.ws.charts.reading = Some((state.ws.charts.charts[0].id, before.clone()));
        state.ws.charts.charts[0].asked.in_view = true;
        (state.ws.charts.charts[0].key, state.ws.charts.charts[0].shown) = (None, None);
        // What the read before answers, as `info.chart` words it for a count of the whole layer.
        let stale = json!({"layerId": before.layer, "group": before.group, "statistic": "count", "field": null,
            "scope": "layer", "features": whole, "bars": []});
        landed(state, state.ws.charts.generation, crate::Landed::Ran(Ok(stale)));
        assert!(h.state().ws.charts.reading.is_none(), "the read before is over");
        assert!(h.state().ws.charts.charts[0].shown.is_none(), "its answer isn't the edited chart's");
        landed_all(&mut h);
        assert!(features(&h, 0).expect("read again") < whole);
    }

    /// An answer that isn't to what the chart asked isn't shown as its own, and doesn't leave it
    /// reading for good: the chart says so and offers to try again, and the next chart is read.
    #[test]
    fn an_answer_to_another_request_ends_the_read_and_offers_to_try_again() {
        let mut h = window();
        click(&mut h, "Chart this layer…");
        click(&mut h, "Add chart");
        let state = h.state_mut();
        let asked = state.ws.charts.charts[0].asked.clone();
        state.ws.charts.reading = Some((state.ws.charts.charts[0].id, asked.clone()));
        // A second chart after it, not read yet.
        let mut second = state.ws.charts.charts[0].clone();
        (second.id, second.key, second.shown) = (second.id + 1, None, None);
        state.ws.charts.next = second.id;
        state.ws.charts.charts.push(second);
        let mut other = asked.clone();
        other.in_view = true;
        let answer = state.session.run("info.chart", &other.params()).unwrap();
        landed(state, state.ws.charts.generation, crate::Landed::Ran(Ok(answer)));
        assert!(h.state().ws.charts.reading.is_none(), "the read is over");
        assert!(matches!(h.state().ws.charts.charts[0].shown, Some(Err(_))), "not shown as the chart's");
        h.run_steps(3);
        assert!(features(&h, 1).is_some(), "the chart after it is read");
        click(&mut h, "Try again");
        assert!(features(&h, 0).is_some());
    }

    /// A layer with a number field `Region` before a text field `region`: `info.chart` reads the
    /// first of the two by either name.
    fn pads(h: &mut Window) -> u32 {
        use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Data};
        let fields = vec![Field::new("Region", FieldType::Double), Field::new("region", FieldType::Text)];
        let mut ds = Dataset::new("Pads", GeometryType::Point, fields);
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Data::Float(1.0), Data::Text("second".into())]);
        let id = h.state_mut().session.map_mut().add_dataset(ds);
        // The view moves, so the overview is worked out again, with a card for the layer.
        zoom(h, [-10.0, -10.0, 10.0, 10.0]);
        h.run_steps(8);
        id
    }

    /// The form starts on fields the chart reads: of two named alike but for case, the first.
    #[test]
    fn chart_this_layer_starts_on_the_field_read_of_two_whose_names_differ_only_by_case() {
        for desktop in [false, true] {
            let mut h = if desktop { desktop_window() } else { window() };
            let id = pads(&mut h);
            // Its card's button: the one whose form is of this layer.
            let cards = h.get_all_by_label("Chart this layer…").count();
            for at in 0..cards {
                h.get_all_by_label("Chart this layer…").nth(at).unwrap().click();
                h.run_steps(3);
                if h.state().ws.charts.form.as_ref().is_some_and(|f| f.asked.layer == id) {
                    break;
                }
                click(&mut h, "Cancel");
            }
            click(&mut h, "Add chart");
            landed_all(&mut h);
            assert_eq!(h.state().ws.charts.charts[0].asked.group, "Region");
            assert_eq!(features(&h, 0), Some(1), "read, not left reading");
        }
    }

    /// Define Projection says the same coordinates are somewhere else: what is in view changes
    /// though no row does.
    #[test]
    fn a_chart_of_the_view_is_read_again_when_its_layers_projection_is_defined() {
        let mut h = window();
        click(&mut h, "Chart this layer…");
        click(&mut h, "In view");
        click(&mut h, "Add chart");
        assert!(features(&h, 0).is_some(), "read once");
        let layer = h.state().ws.charts.charts[0].asked.layer;
        h.state_mut().session.run("layer.defineProjection", &json!({"layer": layer, "crs": "EPSG:3857"})).unwrap();
        let revision = h.state().session.revision;
        h.run_steps(8);
        assert!(h.state().session.revision > revision, "read again for where its features are now");
    }

    /// `info.chart` run by someone else (Command Search, the assistant) and refused is theirs: the
    /// chart being read isn't shown their refusal.
    #[test]
    fn another_requests_refusal_is_not_shown_on_the_chart_being_read() {
        let mut h = desktop_window();
        click(&mut h, "Chart this layer…");
        click(&mut h, "Add chart");
        landed_all(&mut h);
        let state = h.state_mut();
        state.ws.charts.reading = Some((state.ws.charts.charts[0].id, state.ws.charts.charts[0].asked.clone()));
        assert!(state.run("info.chart", json!({})).is_err());
        assert!(h.state().ws.charts.reading.is_some(), "still waiting for its own");
        assert!(features(&h, 0).is_some(), "what it showed stays");
    }

    /// A view that keeps moving isn't read at each step: its chart is read once it stands still.
    #[test]
    fn a_chart_of_the_view_waits_for_the_view_to_stand_still() {
        // Frames a twentieth of a second long: the view stands still after six of them.
        let mut h = window_stepping(0.05);
        click(&mut h, "Chart this layer…");
        click(&mut h, "In view");
        click(&mut h, "Add chart");
        h.run_steps(10);
        let world = features(&h, 0).expect("read");
        for east in [20.0, 22.0, 24.0] {
            h.state_mut().session.run("map.zoomToExtent", &json!({"extent": [-10.0, 35.0, east, 60.0]})).unwrap();
            h.run_steps(2);
            assert_eq!(features(&h, 0), Some(world), "not read while the view moves");
        }
        h.run_steps(10);
        assert!(features(&h, 0).expect("read once still") < world);
    }

    /// A chart of the view that waits doesn't hold back the charts after it.
    #[test]
    fn a_chart_of_the_whole_layer_is_read_while_a_chart_of_the_view_waits() {
        let mut h = window_stepping(0.05);
        click(&mut h, "Chart this layer…");
        click(&mut h, "In view");
        click(&mut h, "Add chart");
        // A second chart, of the whole layer, after it.
        let charts = &mut h.state_mut().ws.charts;
        let mut second = charts.charts[0].clone();
        (second.id, second.asked.in_view, second.key, second.shown) = (second.id + 1, false, None, None);
        charts.next = second.id;
        charts.charts.push(second);
        h.run_steps(10);
        let (world, whole) = (features(&h, 0).expect("read"), features(&h, 1).expect("read"));
        // The view moves and the whole-layer chart is out of date at once: only it is read.
        h.state_mut().session.run("map.zoomToExtent", &json!({"extent": [-10.0, 35.0, 30.0, 60.0]})).unwrap();
        h.state_mut().ws.charts.charts[1].key = None;
        h.state_mut().ws.charts.charts[1].shown = None;
        h.run_steps(2);
        assert_eq!((features(&h, 0), features(&h, 1)), (Some(world), Some(whole)), "the second is read while the first waits");
        h.run_steps(10);
        assert!(features(&h, 0).expect("read once still") < world);
    }

    #[test]
    fn another_project_starts_with_no_charts() {
        let mut h = window();
        click(&mut h, "Chart this layer…");
        click(&mut h, "Add chart");
        h.state_mut().session.run("project.sample", &Value::Null).unwrap();
        h.run_steps(3);
        assert_eq!(h.state().ws.charts.len(), 0);
    }
}
