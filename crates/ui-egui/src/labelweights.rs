//! The Label Weights window (#4562): every label and obstacle weight of the map in one place,
//! opened from the Labeling pane. Read from the map each frame and written with
//! `labels.placement`, as the pane's own boxes are, so it holds no state but being open.

use egui::RichText;
use serde_json::json;

use crate::RustGisApp;
use crate::labelpane::{Class, obstacle_help, shown, weight_box, weight_help};
use crate::theme::semibold;

pub fn show(app: &mut RustGisApp, ctx: &egui::Context) {
    if !app.ui.label_weights {
        return;
    }
    let mut open = true;
    egui::Window::new(tl!("Label Weights"))
        .id(egui::Id::unique("label_weights"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .auto_sized()
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.content_rect().center())
        .show(ctx, |ui| {
            // Sized to its rows, scrolling past most of the screen.
            let tall = ctx.content_rect().height() * 0.7;
            // Sideways too: a long layer name mustn't push its weight off a narrow screen.
            let wide = ctx.content_rect().width() * 0.9;
            egui::ScrollArea::both().max_height(tall).max_width(wide).show(ui, |ui| content(app, ui));
        });
    app.ui.label_weights &= open;
}

/// A layer's rows, read before any is written.
struct Row {
    id: u32,
    instance: u64,
    name: String,
    /// (Class name for the command, none for Default; as shown; weight), in the engine's order.
    classes: Vec<(Option<String>, String, u8)>,
    obstacle: Option<u8>,
}

/// The map's layers as the Layers pane lists them.
pub(crate) fn in_pane_order(map: &rustgis_engine::map::Map) -> Vec<&rustgis_engine::map::Layer> {
    // A service's layers together at its topmost one, by name.
    // Each child's topmost layer is found once here, not per layer: this runs every frame.
    let mut topmost = std::collections::HashMap::new();
    for g in &map.service_groups {
        if let Some(at) = map.layers.iter().position(|o| g.children.iter().any(|c| c.layer == o.id)) {
            for c in &g.children {
                topmost.entry(c.layer).or_insert(at);
            }
        }
    }
    let mut layers: Vec<_> = map.layers.iter().enumerate().collect();
    layers.sort_by_cached_key(|&(at, l)| match topmost.get(&l.id) {
        Some(&top) => (top, l.name.to_lowercase(), l.id),
        None => (at, String::new(), l.id),
    });
    layers.into_iter().map(|(_, l)| l).collect()
}

fn rows(app: &RustGisApp) -> Vec<Row> {
    in_pane_order(app.session.map())
        .into_iter()
        .map(|l| {
            let classes = l.labels.enabled && !l.is_raster();
            let classes = classes.then(|| l.labels.in_order()).into_iter().flatten().map(|it| {
                let name = (!std::ptr::eq(it, &l.labels.default)).then_some(it.name.as_str());
                (name.map(String::from), shown(&Class { it, name }), it.weight)
            });
            Row {
                id: l.id,
                instance: l.instance_id(),
                name: l.name.clone(),
                classes: classes.collect(),
                obstacle: l.takes_obstacle_weight().then_some(l.labels.obstacle_weight),
            }
        })
        .collect()
}

fn content(app: &mut RustGisApp, ui: &mut egui::Ui) {
    let rows = rows(app);
    // Every box that settled: assistive technology can set two in one frame.
    let mut sets = Vec::new();
    ui.label(RichText::new(tl!("Labels")).font(semibold(14.0)));
    if rows.iter().all(|r| r.classes.is_empty()) {
        ui.label(tl!("No layer has labels on."));
    } else {
        egui::Grid::new("label_weights_labels").num_columns(3).striped(true).show(ui, |ui| {
            for heading in [tl!("Layer"), tl!("Class"), tl!("Weight")] {
                ui.label(RichText::new(heading).weak());
            }
            ui.end_row();
            for r in &rows {
                for (class, shown, weight) in &r.classes {
                    let layer = ui.label(&r.name).id;
                    let name = ui.label(shown).id;
                    let key = egui::Id::unique(("label_weights_class", r.instance, r.id, class));
                    if let Some(w) = weight_box(ui, key, &[layer, name], *weight, weight_help()) {
                        let mut p = json!({"layer": r.id, "weight": w});
                        if let (Some(class), Some(o)) = (class, p.as_object_mut()) {
                            o.insert("class".into(), json!(class));
                        }
                        sets.push(p);
                    }
                    ui.end_row();
                }
            }
        });
    }
    ui.add_space(10.0);
    ui.label(RichText::new(tl!("Obstacles")).font(semibold(14.0)));
    if rows.iter().all(|r| r.obstacle.is_none()) {
        ui.label(tl!("No layer can be an obstacle."));
    } else {
        egui::Grid::new("label_weights_obstacles").num_columns(2).striped(true).show(ui, |ui| {
            for heading in [tl!("Layer"), tl!("Weight")] {
                ui.label(RichText::new(heading).weak());
            }
            ui.end_row();
            for r in &rows {
                let Some(weight) = r.obstacle else { continue };
                let layer = ui.label(&r.name).id;
                let key = egui::Id::unique(("label_weights_obstacle", r.instance, r.id));
                if let Some(w) = weight_box(ui, key, &[layer], weight, obstacle_help()) {
                    sets.push(json!({"layer": r.id, "obstacleWeight": w}));
                }
                ui.end_row();
            }
        });
    }
    for p in sets {
        if let Err(e) = app.run("labels.placement", p) {
            app.session.notify(e, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use egui::accesskit::{Action, ActionData, ActionRequest, Role};
    use egui_kittest::kittest::{NodeT, Queryable};
    use serde_json::{Value, json};

    use crate::RustGisApp;

    fn run(app: &mut RustGisApp, id: &str, params: Value) {
        app.session.run(id, &params).unwrap();
    }

    /// The sample map with Cities labelled in two classes, Rivers not labelled, and Countries the
    /// active layer: none of the rows edited here is the active layer's.
    fn app() -> RustGisApp {
        let mut app = RustGisApp::with_sample();
        run(&mut app, "labels.enable", json!({"layer": "Cities", "on": true}));
        run(&mut app, "labels.class.add", json!({"layer": "Cities", "name": "Big"}));
        run(&mut app, "labels.enable", json!({"layer": "Rivers", "on": false}));
        run(&mut app, "labels.enable", json!({"layer": "Countries", "on": true}));
        run(&mut app, "layer.select", json!({"layer": "Countries"}));
        app.ui.label_weights = true;
        app
    }

    fn harness(app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
        // The headings' semibold font is installed on the first frame, as the app does.
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(800.0, 700.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                super::show(app, ui.ctx());
            },
            app,
        );
        h.run();
        h
    }

    fn number(h: &egui_kittest::Harness<'_, RustGisApp>, name: &str) -> Option<f64> {
        h.query_by_role_and_label(Role::SpinButton, name).and_then(|n| n.accesskit_node().numeric_value())
    }

    fn type_in(h: &mut egui_kittest::Harness<'_, RustGisApp>, name: &str, text: &str) {
        h.get_by_role_and_label(Role::SpinButton, name).focus();
        h.run();
        h.get_by_role_and_label(Role::SpinButton, name).type_text(text);
        h.key_press(egui::Key::Enter);
        h.run();
    }

    #[test]
    fn a_row_for_every_class_labelled_and_every_layer_that_can_be_an_obstacle() {
        let mut app = app();
        run(&mut app, "labels.placement", json!({"layer": "Cities", "class": "Big", "weight": 8}));
        run(&mut app, "labels.placement", json!({"layer": "Rivers", "obstacleWeight": 3}));
        let mut h = harness(app);
        assert_eq!(number(&h, "Cities Big"), Some(8.0));
        assert_eq!(number(&h, "Cities Default"), Some(5.0));
        assert_eq!(number(&h, "Countries Default"), Some(5.0));
        assert_eq!(number(&h, "Rivers Default"), None, "labels off");
        assert_eq!(number(&h, "Rivers"), Some(3.0), "an obstacle with its labels off");
        assert_eq!(number(&h, "Cities"), Some(0.0));
        let y = |h: &egui_kittest::Harness<'_, RustGisApp>, n: &str| h.get_by_role_and_label(Role::SpinButton, n).rect().top();
        assert!(y(&h, "Cities Big") < y(&h, "Cities Default"), "Default last");
        assert!(y(&h, "Cities Default") < y(&h, "Countries Default"), "layers in the Layers pane's order");
        let order: Vec<String> = h.state().session.map().layers.iter().map(|l| l.name.clone()).collect();
        let mut shown = order.clone();
        shown.sort_by(|a, b| y(&h, a).total_cmp(&y(&h, b)));
        assert_eq!(shown, order, "as the Layers pane lists them");
        run(h.state_mut(), "layer.remove", json!({"layer": "Rivers"}));
        h.run();
        assert_eq!(number(&h, "Rivers"), None, "the window follows the map");
    }

    #[test]
    fn a_weight_typed_is_set_on_its_layer_in_one_step() {
        let mut h = harness(app());
        let active = h.state().session.active_layer;
        let steps = h.state().session.undo_depth();
        type_in(&mut h, "Cities Big", "9");
        type_in(&mut h, "Rivers", "7.6");
        let m = h.state().session.map();
        let cities = &m.layer_by_name("Cities").unwrap().labels;
        assert_eq!((cities.classes[0].weight, cities.default.weight), (9, 5));
        assert_eq!(m.layer_by_name("Rivers").unwrap().labels.obstacle_weight, 8);
        assert_eq!(h.state().session.undo_depth(), steps + 2);
        assert_eq!(h.state().session.active_layer, active, "the layer in hand stays");
        run(h.state_mut(), "edit.undo", json!({}));
        h.run();
        assert_eq!(number(&h, "Rivers"), Some(0.0), "undo shows in the window");
    }

    #[test]
    fn a_recorded_weight_names_its_layer_and_class() {
        let mut app = app();
        app.ws.recording = Some(Vec::new());
        let mut h = harness(app);
        type_in(&mut h, "Cities Big", "9");
        let steps = h.state().ws.recording.as_ref().unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].params, json!({"layer": "Cities", "class": "Big", "weight": 9}));
    }

    /// Two layers of one name: the step keeps the number, which is said, as for a relief preset.
    #[test]
    fn a_recorded_weight_of_a_shared_name_is_said() {
        let mut app = app();
        run(&mut app, "layer.rename", json!({"layer": "Rivers", "name": "Cities"}));
        let rivers = app.session.map().layers.iter().filter(|l| l.name == "Cities").nth(1).unwrap().id;
        app.ws.recording = Some(Vec::new());
        app.run("labels.placement", json!({"layer": rivers, "obstacleWeight": 4})).unwrap();
        assert_eq!(app.ws.recording.as_ref().unwrap()[0].params["layer"], json!(rivers));
        assert!(app.session.notices.iter().any(|n| n.text.starts_with("Two layers are named Cities")));
    }

    /// A service's layers list by name in the Layers pane, together at the topmost one.
    #[test]
    fn a_service_groups_layers_are_listed_as_in_the_layers_pane() {
        use rustgis_engine::map::{ServiceChild, ServiceGroup};

        let mut app = app();
        run(&mut app, "layer.rename", json!({"layer": "Countries", "name": "Borders"}));
        let children = ["Rivers", "Borders"].map(|name| ServiceChild {
            layer: app.session.map().layer_by_name(name).unwrap().id,
            collection: name.into(),
            source_url: String::new(),
        });
        let group = ServiceGroup {
            id: 0,
            name: "Service".into(),
            url: String::new(),
            kind: "wms".into(),
            anonymous: false,
            expanded: true,
            children: children.into(),
        };
        app.session.map_mut().add_service_group(group);
        let h = harness(app);
        let y = |n: &str| h.get_by_role_and_label(Role::SpinButton, n).rect().top();
        for pair in ["Cities", "Borders", "Rivers", "Lakes"].windows(2) {
            assert!(y(pair[0]) < y(pair[1]), "{pair:?}");
        }
        assert!(y("Cities Default") < y("Borders Default"));
    }

    /// Accessibility actions name their box, not the focused one: two can land in one frame.
    #[test]
    fn two_weights_set_in_one_frame_are_both_kept() {
        let mut h = harness(app());
        let steps = h.state().session.undo_depth();
        for (name, value) in [("Cities Big", 9.0), ("Rivers", 7.0)] {
            let (node, tree) = h.get_by_role_and_label(Role::SpinButton, name).accesskit_node().locate();
            // Into the next frame's input: `Harness::event` would give each request its own frame.
            h.input_mut().events.push(egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::SetValue,
                target_tree: tree,
                target_node: node,
                data: Some(ActionData::NumericValue(value)),
            }));
        }
        h.run();
        assert_eq!(number(&h, "Cities Big"), Some(9.0));
        assert_eq!(number(&h, "Rivers"), Some(7.0));
        assert_eq!(h.state().session.undo_depth(), steps + 2);
    }

    #[test]
    fn says_when_there_is_nothing_to_weigh() {
        let mut app = RustGisApp::with_sample();
        run(&mut app, "project.new", json!({}));
        app.ui.label_weights = true;
        let h = harness(app);
        assert!(h.query_by_label("No layer has labels on.").is_some());
        assert!(h.query_by_label("No layer can be an obstacle.").is_some());
    }
}
