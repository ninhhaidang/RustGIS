//! The Visibility Ranges window (#6287): the scales every layer of the map draws between, in one
//! table. What is typed, and what Suggest proposes (`map.suggestScaleRanges`), waits in the window
//! until Apply sets the ticked rows with one `map.setScaleRanges`, which is one undo step.

use std::collections::HashMap;

use rustgis_engine::map::{Layer, Map};
use serde_json::{Value, json};

use crate::theme::Tokens;
use crate::{Landed, RustGisApp, Slot};

/// The open window: what is typed in it and not applied yet, for one map of one open project.
#[derive(Default)]
pub struct Draft {
    /// The project and the map the rows are of: another one starts anew.
    of: (u64, u64),
    /// By the layer's instance, which no other layer takes.
    rows: HashMap<u64, Edit>,
    /// Suggest for layers that have a range too.
    replace: bool,
    asked: Option<Asked>,
    error: Option<String>,
}

/// A suggestion under way: where its answer comes, and the instance each layer id had.
struct Asked {
    answer: Slot<Landed>,
    layers: HashMap<u32, u64>,
}

#[derive(Default)]
struct Edit {
    min: Cell,
    max: Cell,
    /// Unticked: Apply leaves the row.
    skip: bool,
    /// What the suggestion says of the layer.
    reason: Option<String>,
    /// The range the layer had for the suggestion in its box.
    of: (Option<f64>, Option<f64>),
}

/// A scale box: what is in it in place of the layer's own scale, if anything.
#[derive(Default)]
struct Cell {
    text: Option<String>,
    /// Typed here, so a suggestion doesn't write over it.
    typed: bool,
}

/// The scale as its box shows it: nothing for no limit.
fn shown(scale: Option<f64>) -> String {
    scale.map(|s| crate::ribbon::scale_label(Some(s))).unwrap_or_default()
}

impl Cell {
    /// The scale to set, `now` being the layer's: none where the box says what the layer has.
    fn change(&self, now: Option<f64>) -> Result<Option<Option<f64>>, ()> {
        let Some(text) = self.text.as_deref().map(str::trim).filter(|t| *t != shown(now)) else { return Ok(None) };
        let to = if text.is_empty() { None } else { Some(crate::chrome::parse_scale(text).ok_or(())?) };
        Ok((to != now).then_some(to))
    }
}

/// What Apply does with a row.
enum Ready {
    Same,
    Set(Value),
    Wrong(String),
}

impl Edit {
    /// A suggestion waiting in the box isn't for a range set since, by another command or Undo.
    fn drop_stale(&mut self, l: &Row) {
        if !self.min.typed && self.min.text.is_some() && self.of != (l.min, l.max) {
            self.min = Cell::default();
            self.reason = Some(tl!("Its range changed after it was suggested one.").to_string());
        }
    }

    fn ready(&self, l: &Row) -> Ready {
        let (Ok(min), Ok(max)) = (self.min.change(l.min), self.max.change(l.max)) else {
            return Ready::Wrong(tl!("A scale is written as 1:50,000, 50000 or 50k. Leave it empty for no limit.").to_string());
        };
        if min.is_none() && max.is_none() {
            return Ready::Same;
        }
        if let (Some(far), Some(near)) = (min.unwrap_or(l.min), max.unwrap_or(l.max))
            && near > far
        {
            return Ready::Wrong(tl!("It would never be drawn: In Beyond is a smaller scale than Out Beyond.").to_string());
        }
        // A bound that stays isn't named, so the step doesn't hold the layer to today's.
        let mut set = json!({"layer": l.named});
        if let Some(o) = set.as_object_mut() {
            o.extend([("min", min), ("max", max)].into_iter().filter_map(|(key, to)| Some((key.to_string(), json!(to?)))));
        }
        Ready::Set(set)
    }
}

/// A layer as the window lists it.
struct Row {
    instance: u64,
    name: String,
    /// The layer for the command: its name, or its id where another layer shares the name.
    named: Value,
    min: Option<f64>,
    max: Option<f64>,
}

fn rows(map: &Map) -> Vec<Row> {
    let mut shared: HashMap<String, usize> = HashMap::new();
    for l in &map.layers {
        *shared.entry(l.name.to_ascii_lowercase()).or_default() += 1;
    }
    let named = |l: &Layer| match shared.get(&l.name.to_ascii_lowercase()) {
        Some(1) => json!(l.name),
        _ => json!(l.id),
    };
    let row = |l: &Layer| Row { instance: l.instance_id(), name: l.name.clone(), named: named(l), min: l.min_scale, max: l.max_scale };
    crate::labelweights::in_pane_order(map).into_iter().map(row).collect()
}

pub fn open(app: &mut RustGisApp) {
    app.ui.scale_ranges.get_or_insert_default();
}

pub fn show(app: &mut RustGisApp, ctx: &egui::Context) {
    // Taken out while it is drawn: its buttons run commands on the app.
    let Some(mut draft) = app.ui.scale_ranges.take() else { return };
    let of = (app.session.opened, app.session.map().instance_id());
    if draft.of != of {
        draft = Draft { of, replace: draft.replace, ..Draft::default() };
    }
    draft.land(app.session.map());
    let mut open = true;
    egui::Window::new(tl!("Visibility Ranges"))
        .id(egui::Id::unique("scale_ranges"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .auto_sized()
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.content_rect().center())
        .show(ctx, |ui| content(app, &mut draft, ui));
    if open {
        app.ui.scale_ranges = Some(draft);
    }
}

impl Draft {
    /// Takes the suggestion's answer once it is there. A row left unticked stays so.
    fn land(&mut self, map: &Map) {
        let Some(landed) = self.asked.as_ref().and_then(|a| a.answer.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take())
        else {
            return;
        };
        let layers = self.asked.take().map(|a| a.layers).unwrap_or_default();
        let answer = match landed {
            Landed::Ran(Ok(answer)) => answer,
            Landed::Ran(Err(why)) | Landed::NotRun(why) => {
                self.error = Some(why);
                return;
            }
        };
        for r in answer.get("layers").and_then(Value::as_array).into_iter().flatten() {
            let id = r.get("layerId").and_then(Value::as_u64).and_then(|id| u32::try_from(id).ok());
            let Some(instance) = id.and_then(|id| layers.get(&id)) else { continue };
            let Some(l) = map.layers.iter().find(|l| l.instance_id() == *instance) else { continue };
            let edit = self.rows.entry(*instance).or_default();
            // The answer is of the range the layer had when Suggest was pressed.
            let was = |key: &str| r.get(key).and_then(Value::as_f64);
            if (was("min"), was("max")) != (l.min_scale, l.max_scale) {
                edit.reason = Some(tl!("Its range changed while the layers were measured.").to_string());
                // Nor does what an earlier suggestion left in the box go over the new range.
                if !edit.min.typed {
                    edit.min = Cell::default();
                }
                continue;
            }
            edit.reason = r.get("reason").and_then(Value::as_str).map(String::from);
            if !edit.min.typed {
                edit.min.text = was("suggested").map(|s| shown(Some(s)));
                edit.of = (l.min_scale, l.max_scale);
            }
        }
    }

    fn suggest(&mut self, app: &mut RustGisApp) {
        self.error = None;
        let answer: Slot<Landed> = Slot::default();
        let layers = app.session.map().layers.iter().map(|l| (l.id, l.instance_id())).collect();
        let p = json!({"replace": self.replace});
        #[cfg(not(target_arch = "wasm32"))]
        let ran = crate::readjob::run_with_reply(app, "map.suggestScaleRanges", p, answer.clone());
        // The browser build has no thread to measure on: the page waits here, as for its other
        // commands.
        #[cfg(target_arch = "wasm32")]
        let ran = {
            let ran = app.run("map.suggestScaleRanges", p);
            *answer.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Landed::Ran(ran.clone()));
            ran
        };
        match ran {
            Ok(_) => self.asked = Some(Asked { answer, layers }),
            Err(why) => self.error = Some(why),
        }
    }

    fn apply(&mut self, app: &mut RustGisApp, set: Vec<(u64, Value)>) {
        let (done, ranges): (Vec<u64>, Vec<Value>) = set.into_iter().unzip();
        let count = done.len().to_string();
        match app.run("map.setScaleRanges", json!({"ranges": ranges})) {
            Ok(_) => {
                self.error = None;
                say_shared_names(app, &ranges);
                // The rows left unticked keep what is typed in them.
                for instance in &done {
                    if let Some(edit) = self.rows.get_mut(instance) {
                        (edit.min, edit.max) = Default::default();
                    }
                }
                app.session.notify(crate::i18n::fmt("Visibility ranges set: {n}", &[("n", &count)]), false);
            }
            Err(why) => self.error = Some(why),
        }
    }
}

/// A step being recorded names a layer by its id where another layer shares its name: said, once a
/// recording for each name, as for the other commands that do.
fn say_shared_names(app: &mut RustGisApp, ranges: &[Value]) {
    if app.ws.recording.is_none() {
        return;
    }
    for range in ranges {
        // None where the range gives its layer by name: no other layer shares it.
        if let Some((name, true)) = RustGisApp::layer_named_in(app.session.map(), range) {
            app.say_shared_name(name);
        }
    }
}

/// How wide a scale box is, in points: 1:100,000,000 fits. Given as its least width too, as a grid
/// cell only has the width it had a frame ago.
const WIDE: f32 = 112.0;

fn content(app: &mut RustGisApp, draft: &mut Draft, ui: &mut egui::Ui) {
    let t = Tokens::get(ui.ctx());
    let rows = rows(app.session.map());
    if rows.is_empty() {
        ui.label(tl!("The map has no layers."));
        return;
    }
    let screen = ui.ctx().content_rect();
    let wide = (screen.width() * 0.9).min(760.0);
    ui.set_max_width(wide);
    ui.label(tl!("A layer isn't drawn when zoomed out past Out Beyond, or in past In Beyond. Empty: no limit."));
    ui.add_space(6.0);
    let (mut set, mut wrong) = (Vec::new(), false);
    // Sized to its rows, scrolling past most of the screen; sideways too, on a narrow one.
    egui::ScrollArea::both().max_height(screen.height() * 0.55).max_width(wide).show(ui, |ui| {
        egui::Grid::new("scale_ranges_rows").num_columns(4).striped(true).show(ui, |ui| {
            let mut heads = Vec::new();
            for heading in [tl!("Layer"), tl!("Out Beyond"), tl!("In Beyond"), tl!("Suggestion")] {
                heads.push(ui.label(egui::RichText::new(heading).weak()).id);
            }
            ui.end_row();
            for r in &rows {
                let edit = draft.rows.entry(r.instance).or_default();
                edit.drop_stale(r);
                let mut ready = edit.ready(r);
                // Ticked where Apply would change the layer.
                let changes = !matches!(ready, Ready::Same);
                let mut on = changes && !edit.skip;
                let tick = ui.add_enabled(changes, egui::Checkbox::new(&mut on, &r.name));
                if tick.changed() {
                    edit.skip = !on;
                }
                let mut typed = false;
                for (cell, now, head, key) in [(&mut edit.min, r.min, 1, "min"), (&mut edit.max, r.max, 2, "max")] {
                    let mut text = cell.text.clone().unwrap_or_else(|| shown(now));
                    let id = egui::Id::unique(("scale_range", r.instance, key));
                    let mut field = ui.add(
                        egui::TextEdit::singleline(&mut text)
                            .id(id)
                            .desired_width(WIDE)
                            .min_size(egui::vec2(WIDE, 0.0))
                            .hint_text(tl!("<None>")),
                    );
                    for name in [Some(&tick.id), heads.get(head)].into_iter().flatten() {
                        field = field.labelled_by(*name);
                    }
                    if field.changed() {
                        // Back at the layer's own scale, it follows the layer again.
                        let own = text.trim() == shown(now);
                        *cell = if own { Cell::default() } else { Cell { text: Some(text), typed: true } };
                        edit.skip = false;
                        typed = true;
                    }
                    // Or at it in another spelling (`50k`), told once the box is left: while it is
                    // typed, 500000 passes through 50000.
                    if field.lost_focus() && cell.change(now) == Ok(None) {
                        *cell = Cell::default();
                    }
                }
                // Apply, pressed in this same frame, sets what the boxes now show.
                if typed {
                    ready = edit.ready(r);
                    on = !matches!(ready, Ready::Same);
                }
                let said = match &ready {
                    Ready::Wrong(why) => egui::RichText::new(why).color(t.red),
                    _ => egui::RichText::new(edit.reason.as_deref().unwrap_or_default()).color(t.text_dim),
                };
                ui.scope(|ui| {
                    ui.set_width(330.0);
                    ui.add(egui::Label::new(said).wrap());
                });
                ui.end_row();
                match ready {
                    Ready::Set(p) if on => set.push((r.instance, p)),
                    Ready::Wrong(_) if on => wrong = true,
                    _ => {}
                }
            }
        });
    });
    ui.add_space(6.0);
    if let Some(why) = &draft.error {
        ui.add(egui::Label::new(egui::RichText::new(why).color(t.red)).wrap());
    }
    ui.horizontal_wrapped(|ui| {
        let waiting = draft.asked.is_some();
        let help = tl!("Works out from its features the scale each layer can be read from. Nothing changes until Apply.");
        if ui.add_enabled(!waiting, egui::Button::new(tl!("Suggest"))).on_hover_text(help).clicked() {
            draft.suggest(app);
        }
        ui.checkbox(&mut draft.replace, tl!("Also for layers that have a range"));
        if waiting {
            ui.spinner();
            ui.label(tl!("Measuring the layers…"));
        }
        if ui
            .add_enabled(!wrong && !set.is_empty(), egui::Button::new(tl!("Apply")))
            .on_hover_text(tl!("Sets the ticked rows, as one undo step."))
            .clicked()
        {
            draft.apply(app, set);
        }
    });
}

#[cfg(test)]
mod tests {
    use egui::{Key, Modifiers, accesskit::Role, accesskit::Toggled, vec2};
    use egui_kittest::kittest::{NodeT, Queryable};
    use rustgis_engine::data::{Dataset, Geometry, GeometryType};
    use rustgis_engine::geom::Coord;
    use serde_json::{Value, json};

    use crate::RustGisApp;

    type Harness = egui_kittest::Harness<'static, RustGisApp>;

    /// The app's own frame with the window open.
    fn harness(mut app: RustGisApp) -> Harness {
        app.run("ui.scaleRanges", json!({})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1300.0, 1000.0)).with_max_steps(64).build_ui_state(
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

    /// 900 buildings of 13 m, 40 m apart: too small to see with the sample's whole world in the window.
    fn town() -> Dataset {
        const METRE: f64 = 1.0 / 111_195.0;
        let mut ds = Dataset::new("Town", GeometryType::Polygon, Vec::new());
        for i in 0..900 {
            let (x, y) = (f64::from(i % 30) * 40.0 * METRE, f64::from(i / 30) * 40.0 * METRE);
            let corners = [(0.0, 0.0), (13.0, 0.0), (13.0, 13.0), (0.0, 13.0), (0.0, 0.0)];
            let ring = corners.iter().map(|(a, b)| Coord::new(x + a * METRE, y + b * METRE)).collect();
            ds.push(Some(Geometry::Polygon(vec![vec![ring]])), Vec::new());
        }
        ds
    }

    fn range(h: &Harness, layer: &str) -> (Option<f64>, Option<f64>) {
        let l = h.state().session.map().layer_by_name(layer).unwrap();
        (l.min_scale, l.max_scale)
    }

    fn text(h: &Harness, name: &str) -> String {
        h.get_by_role_and_label(Role::TextInput, name).value().unwrap_or_default()
    }

    fn write(h: &mut Harness, name: &str, text: &str) {
        h.get_by_role_and_label(Role::TextInput, name).focus();
        h.run_steps(2);
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.key_press(Key::Delete);
        h.run_steps(1);
        if !text.is_empty() {
            h.get_by_role_and_label(Role::TextInput, name).type_text(text);
        }
        h.run_steps(2);
    }

    fn click(h: &mut Harness, role: Role, name: &str) {
        h.get_by_role_and_label(role, name).click();
        h.run_steps(3);
    }

    /// Whether the row's box can be ticked, and is.
    fn tick(h: &Harness, layer: &str) -> (bool, bool) {
        let node = h.get_by_role_and_label(Role::CheckBox, layer);
        let node = node.accesskit_node();
        (!node.is_disabled(), node.toggled() == Some(Toggled::True))
    }

    /// Presses Suggest, which measures on the app's worker thread: nothing has landed yet.
    fn suggest(h: &mut Harness) {
        h.get_by_role_and_label(Role::Button, "Suggest").click();
        for _ in 0..8 {
            if measuring(h) {
                return;
            }
            h.run_steps(1);
        }
        panic!("Suggest started nothing");
    }

    fn measuring(h: &Harness) -> bool {
        h.state().ui.scale_ranges.as_ref().is_some_and(|d| d.asked.is_some())
    }

    fn until_suggested(h: &mut Harness) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while measuring(h) {
            assert!(std::time::Instant::now() < until, "no answer");
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: polling for the suggestion's answer to land
            h.run_steps(1);
        }
        h.run_steps(3);
    }

    /// The sample with layers of small buildings, measured off the frame as the desktop app does.
    fn towns(names: &[&str]) -> RustGisApp {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        for name in names {
            let id = app.session.map_mut().add_dataset(town());
            app.run("layer.rename", json!({"layer": id, "name": name})).unwrap();
        }
        app
    }

    fn can_apply(h: &Harness) -> bool {
        !h.get_by_role_and_label(Role::Button, "Apply").accesskit_node().is_disabled()
    }

    #[test]
    fn the_ticked_rows_are_set_in_one_undo_step() {
        let mut h = harness(RustGisApp::with_sample());
        let steps = h.state().session.undo_depth();
        assert_eq!((tick(&h, "Cities"), can_apply(&h)), ((false, false), false), "nothing to apply yet");
        write(&mut h, "Cities Out Beyond", "25k");
        write(&mut h, "Cities In Beyond", "1:1,000");
        write(&mut h, "Rivers Out Beyond", "1:5,000,000");
        write(&mut h, "Lakes Out Beyond", "1:5,000,000");
        assert_eq!((range(&h, "Cities"), h.state().session.undo_depth()), ((None, None), steps), "typing changes nothing");
        assert_eq!((tick(&h, "Cities"), tick(&h, "Lakes"), tick(&h, "Countries")), ((true, true), (true, true), (false, false)));
        click(&mut h, Role::CheckBox, "Lakes");
        click(&mut h, Role::Button, "Apply");
        assert_eq!(range(&h, "Cities"), (Some(25_000.0), Some(1_000.0)));
        assert_eq!((range(&h, "Rivers"), range(&h, "Lakes")), ((Some(5e6), None), (None, None)));
        assert_eq!(h.state().session.undo_depth(), steps + 1);
        assert_eq!((text(&h, "Cities Out Beyond").as_str(), tick(&h, "Cities")), ("1:25,000", (false, false)));
        assert_eq!((text(&h, "Lakes Out Beyond").as_str(), tick(&h, "Lakes")), ("1:5,000,000", (true, false)), "left as typed");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.run_steps(3);
        assert_eq!((range(&h, "Cities"), range(&h, "Rivers")), ((None, None), (None, None)));
        assert_eq!(text(&h, "Cities Out Beyond"), "", "undo shows in the window");
    }

    #[test]
    fn a_limit_is_taken_off_by_an_empty_box_and_a_wrong_one_is_said() {
        let mut app = RustGisApp::with_sample();
        app.run("layer.scaleRange", json!({"layer": "Cities", "min": 50000, "max": 1000})).unwrap();
        let mut h = harness(app);
        assert_eq!((text(&h, "Cities Out Beyond").as_str(), text(&h, "Cities In Beyond").as_str()), ("1:50,000", "1:1,000"));
        let wrong = "A scale is written as 1:50,000, 50000 or 50k. Leave it empty for no limit.";
        write(&mut h, "Cities Out Beyond", "near");
        h.get_by_label(wrong);
        assert!(!can_apply(&h));
        write(&mut h, "Cities Out Beyond", "500");
        h.get_by_label("It would never be drawn: In Beyond is a smaller scale than Out Beyond.");
        assert!(!can_apply(&h));
        write(&mut h, "Cities Out Beyond", "");
        assert!(h.query_by_label(wrong).is_none());
        click(&mut h, Role::Button, "Apply");
        assert_eq!(range(&h, "Cities"), (None, Some(1_000.0)));
    }

    /// Suggest measures on the app's worker thread and fills the boxes: nothing in the project changes
    /// until Apply, a range set by hand stays, and so does what is typed.
    #[test]
    fn suggested_ranges_wait_in_the_window_until_applied() {
        let mut app = towns(&["Town", "Kept", "Typed"]);
        app.run("layer.scaleRange", json!({"layer": "Kept", "min": 5000})).unwrap();
        let mut h = harness(app);
        let steps = h.state().session.undo_depth();
        write(&mut h, "Typed Out Beyond", "1:2,000");
        suggest(&mut h);
        until_suggested(&mut h);
        assert_eq!((text(&h, "Town Out Beyond").as_str(), tick(&h, "Town")), ("1:10,000", (true, true)));
        assert!(h.query_all_by_label_contains("13 m across").next().is_some(), "the reason");
        assert_eq!((text(&h, "Kept Out Beyond").as_str(), tick(&h, "Kept")), ("1:5,000", (false, false)));
        h.get_by_label("it has a range already");
        assert_eq!((text(&h, "Countries Out Beyond").as_str(), tick(&h, "Countries")), ("", (false, false)));
        assert_eq!(text(&h, "Typed Out Beyond"), "1:2,000");
        assert_eq!((range(&h, "Town"), h.state().session.undo_depth()), ((None, None), steps));
        click(&mut h, Role::CheckBox, "Also for layers that have a range");
        suggest(&mut h);
        until_suggested(&mut h);
        assert_eq!((text(&h, "Kept Out Beyond").as_str(), tick(&h, "Kept")), ("1:10,000", (true, true)));
        click(&mut h, Role::Button, "Apply");
        let set = ["Town", "Kept", "Typed", "Countries"].map(|l| range(&h, l).0);
        assert_eq!(set, [Some(10_000.0), Some(10_000.0), Some(2_000.0), None]);
        assert_eq!(h.state().session.undo_depth(), steps + 1);
    }

    /// A range set while the layers were being measured isn't the one the answer is of: it stays.
    #[test]
    fn a_suggestion_leaves_a_range_set_meanwhile_and_an_unticked_row() {
        let mut h = harness(towns(&["Town", "Meanwhile"]));
        write(&mut h, "Town In Beyond", "1:500");
        click(&mut h, Role::CheckBox, "Town");
        let suggested = |h: &mut Harness| {
            suggest(h);
            until_suggested(h);
            assert_eq!((text(h, "Meanwhile Out Beyond").as_str(), tick(h, "Meanwhile")), ("1:10,000", (true, true)));
        };
        // Set by another command while the suggestion waits for Apply.
        suggested(&mut h);
        h.state_mut().run("layer.scaleRange", json!({"layer": "Meanwhile", "min": 5000})).unwrap();
        h.run_steps(2);
        assert_eq!((text(&h, "Meanwhile Out Beyond").as_str(), tick(&h, "Meanwhile")), ("1:5,000", (false, false)));
        h.get_by_label("Its range changed after it was suggested one.");
        h.state_mut().run("layer.scaleRange", json!({"layer": "Meanwhile", "min": null})).unwrap();
        // The second time over what the first one left in the box, waiting for Apply.
        suggested(&mut h);
        suggest(&mut h);
        h.state_mut().run("map.setScaleRanges", json!({"ranges": [{"layer": "Meanwhile", "min": 2000}]})).unwrap();
        until_suggested(&mut h);
        assert_eq!((text(&h, "Meanwhile Out Beyond").as_str(), tick(&h, "Meanwhile")), ("1:2,000", (false, false)));
        h.get_by_label("Its range changed while the layers were measured.");
        assert_eq!((text(&h, "Town Out Beyond").as_str(), tick(&h, "Town")), ("1:10,000", (true, false)), "still unticked");
    }

    /// A key and a press of Apply can come in one frame, where the frame before took long.
    #[test]
    fn apply_sets_what_was_typed_in_the_same_frame() {
        use egui::accesskit::{Action, ActionRequest};
        let mut h = harness(RustGisApp::with_sample());
        write(&mut h, "Rivers Out Beyond", "5000");
        let (target_node, target_tree) = h.get_by_role_and_label(Role::Button, "Apply").accesskit_node().locate();
        let press = ActionRequest { action: Action::Click, target_tree, target_node, data: None };
        h.input_mut().events.extend([egui::Event::Text("00".into()), egui::Event::AccessKitActionRequest(press)]);
        h.run_steps(3);
        assert_eq!(range(&h, "Rivers"), (Some(500_000.0), None));
    }

    /// What was typed and taken back isn't a change waiting for Apply: the box follows the layer again.
    #[test]
    fn a_box_put_back_follows_the_layer() {
        let mut app = towns(&["Town"]);
        app.run("layer.scaleRange", json!({"layer": "Cities", "min": 50_000})).unwrap();
        let mut h = harness(app);
        // In another spelling too, told once the box is left.
        write(&mut h, "Cities Out Beyond", "25k");
        write(&mut h, "Cities Out Beyond", "50k");
        for layer in ["Town Out Beyond", "Countries Out Beyond"] {
            write(&mut h, layer, "1:9,000");
            write(&mut h, layer, "");
        }
        h.state_mut().run("layer.scaleRange", json!({"layer": "Countries", "min": 50_000_000})).unwrap();
        h.run_steps(2);
        assert_eq!((text(&h, "Countries Out Beyond").as_str(), tick(&h, "Countries")), ("1:50,000,000", (false, false)));
        h.state_mut().run("layer.scaleRange", json!({"layer": "Cities", "min": 75_000})).unwrap();
        h.run_steps(2);
        assert_eq!((text(&h, "Cities Out Beyond").as_str(), tick(&h, "Cities")), ("1:75,000", (false, false)));
        // The box shows the whole number, so a rounder one typed is a change.
        h.state_mut().run("layer.scaleRange", json!({"layer": "Cities", "min": 12_345})).unwrap();
        h.run_steps(2);
        assert_eq!(text(&h, "Cities Out Beyond"), "1:12,345");
        write(&mut h, "Cities Out Beyond", "1:12,300");
        assert_eq!(tick(&h, "Cities"), (true, true));
        suggest(&mut h);
        until_suggested(&mut h);
        assert_eq!((text(&h, "Town Out Beyond").as_str(), tick(&h, "Town")), ("1:10,000", (true, true)));
    }

    /// The step names a layer by its name, so it replays on another map; by its number only where
    /// another layer shares the name. What is typed isn't kept for another map.
    #[test]
    fn a_recorded_step_names_the_layers_and_another_map_starts_anew() {
        let mut app = RustGisApp::with_sample();
        app.run("layer.rename", json!({"layer": "Rivers", "name": "Water"})).unwrap();
        app.run("layer.rename", json!({"layer": "Lakes", "name": "water"})).unwrap();
        let water = app.session.map().layers.iter().find(|l| l.name == "water").unwrap().id;
        app.ws.recording = Some(Vec::new());
        let mut h = harness(app);
        write(&mut h, "Cities Out Beyond", "50k");
        write(&mut h, "water Out Beyond", "1:500,000");
        click(&mut h, Role::Button, "Apply");
        let recorded = h.state().ws.recording.as_ref().unwrap();
        let ranges = recorded.iter().find(|s| s.command == "map.setScaleRanges").map(|s| &s.params["ranges"]);
        let mut ranges: Vec<Value> = ranges.and_then(Value::as_array).unwrap().clone();
        ranges.sort_by_key(|r| r["layer"].is_number());
        assert_eq!(ranges, [json!({"layer": "Cities", "min": 50000.0}), json!({"layer": water, "min": 500000.0})]);
        assert!(h.state().session.notices.iter().any(|n| n.text.starts_with("Two layers are named water")));
        write(&mut h, "Cities Out Beyond", "1:7,000");
        h.state_mut().run("project.new", json!({})).unwrap();
        h.run_steps(3);
        h.get_by_label("The map has no layers.");
        assert!(h.state().ui.scale_ranges.as_ref().unwrap().rows.is_empty());
    }
}
