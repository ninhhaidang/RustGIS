//! The Labeling pane (#617): every label setting of the selected feature layer in one place, opened
//! from a layer's right-click menu (Labeling Properties…) or View › Windows › Labeling. The ribbon
//! keeps its label groups; both run the same `labels.*` commands, so the pane holds no state of its
//! own (it reads the layer each frame, as the Symbology pane does) and every change undoes. It
//! edits one label class at a time, the one chosen in its header (#722), in a tab per topic; the
//! ribbon's label groups edit and choose the same one (#858). The map-wide settings (Lock, Pause,
//! View Unplaced) are on the ribbon only, and Convert on the ribbon and the layer's menu.

use crate::points::Unit;
use egui::{CornerRadius, RichText, Ui, vec2};
use rustgis_engine::map::symbology::{
    DEFAULT_LABEL_CLASS, HALO_WIDTH, LABEL_SIZE, LabelClass, Labeling, MAX_LABEL_CLASSES, label_class_name,
};
use rustgis_engine::map::{LabelPlacement, Layer, Rgba};
use rustgis_engine::render::families;
use serde_json::{Value, json};

use crate::RustGisApp;
use crate::textform::LABEL_W;
use crate::theme::{Tokens, c32, rgba, semibold};

/// The placements as they sit around a feature, row by row; Automatic sits apart, above them.
const GRID: [[LabelPlacement; 3]; 3] = [
    [LabelPlacement::AboveLeft, LabelPlacement::Above, LabelPlacement::AboveRight],
    [LabelPlacement::Left, LabelPlacement::Center, LabelPlacement::Right],
    [LabelPlacement::BelowLeft, LabelPlacement::Below, LabelPlacement::BelowRight],
];

/// The viewer distances the Closest and Farthest limits offer, in metres (as the ribbon's).
const DISTANCES: [f64; 5] = [1_000.0, 10_000.0, 100_000.0, 1_000_000.0, 10_000_000.0];

pub fn show(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    let Some(l) = app.session.active_layer.and_then(|id| app.session.map().layer(id)).cloned() else {
        ui.label(RichText::new(tl!("Select a layer in the Layers pane.")).color(t.text_dim));
        return;
    };
    ui.label(RichText::new(crate::i18n::shaped(&l.name)).font(semibold(14.0)));
    if l.is_raster() {
        ui.add_space(6.0);
        ui.label(RichText::new(tl!("Labels are drawn for feature layers, not rasters.")).color(t.text_dim));
        return;
    }
    ui.add_space(6.0);
    let mut on = l.labels.enabled;
    if ui.checkbox(&mut on, tl!("Label features in this layer")).changed() {
        run(app, "labels.enable", json!({"on": on}));
    }
    let c = chosen(ui, app, &l);
    // The class in a card of its own, the tabs right under it: they are the parts of the class
    // chosen in it, not of the layer.
    ui.add_space(4.0);
    let card = egui::Frame::NONE.fill(t.pane_header).corner_radius(CornerRadius::same(8));
    card.inner_margin(egui::Margin::same(10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        classes(app, ui, &l, &c, t);
    });
    ui.add_space(8.0);
    match topic(ui, t) {
        Topic::Content => content(app, ui, &l, &c, t),
        Topic::Symbol => text_symbol(app, ui, &l, &c),
        Topic::Position => position(app, ui, &l, &c),
        Topic::Range => visibility(app, ui, &c),
    }
}

/// The pane's tabs under its header, one per topic (#858), as ArcGIS Pro's: each short, so the
/// pane doesn't grow downwards with every setting.
#[derive(Clone, Copy, PartialEq)]
enum Topic {
    Content,
    Symbol,
    Position,
    Range,
}

/// The tab row, and the tab chosen in it. It is the pane's, not a layer's or a class's: choosing
/// another keeps the topic in view. The tabs are drawn as the ribbon's, the chosen one open onto
/// the pane below with its accent bar, so they don't read as buttons; each has the icon of its
/// ribbon control. A pane too narrow for icons and names shows the names alone, and one too
/// narrow for those the icons alone, named on hover.
fn topic(ui: &mut Ui, t: &Tokens) -> Topic {
    let key = egui::Id::unique("label_pane_topic");
    let mut tab = ui.data(|d| d.get_temp::<Topic>(key)).unwrap_or(Topic::Content);
    crate::widgets::tabs(
        ui,
        t,
        key,
        &mut tab,
        &[
            crate::widgets::Tab { label: "Content", icon: "unique", hover: None, value: Topic::Content },
            crate::widgets::Tab { label: "Symbol", icon: "g_text", hover: None, value: Topic::Symbol },
            crate::widgets::Tab { label: "Position", icon: "placement", hover: None, value: Topic::Position },
            crate::widgets::Tab { label: "Range", icon: "scale_label", hover: None, value: Topic::Range },
        ],
    );
    ui.data_mut(|d| d.insert_temp(key, tab));
    ui.add_space(4.0);
    tab
}

/// The label class the pane's sections and the ribbon's label groups show and edit (#722).
pub(crate) struct Class<'a> {
    pub(crate) it: &'a LabelClass,
    /// `None` for Default: the commands change it when they get no class, so a step recorded on
    /// it stays as it was before classes could be chosen.
    pub(crate) name: Option<&'a str>,
}

impl Class<'_> {
    /// A command's parameters for this class.
    pub(crate) fn params(&self, p: Value) -> Value {
        named(p, "class", self.name)
    }
}

/// `p` with `name` as its `key`, or as it is without one.
pub(crate) fn named(mut p: Value, key: &str, name: Option<&str>) -> Value {
    if let (Some(n), Some(o)) = (name, p.as_object_mut()) {
        o.insert(key.into(), json!(n));
    }
    p
}

/// The class `name` names on `labels` to change: Default when none.
pub(crate) fn class_mut<'a>(labels: &'a mut Labeling, name: Option<&str>) -> Option<&'a mut LabelClass> {
    match name {
        None => Some(&mut labels.default),
        Some(n) => labels.class_mut(n),
    }
}

/// The classes listed before Default, as many as count.
fn extras(l: &Layer) -> impl Iterator<Item = &LabelClass> {
    l.labels.classes.iter().take(MAX_LABEL_CLASSES)
}

/// A class's name as the pane shows it: Default's own once renamed, else "Default" translated.
pub(crate) fn shown(c: &Class) -> String {
    match c.name {
        None if c.it.name == DEFAULT_LABEL_CLASS => tl!("Default").to_string(),
        _ => crate::i18n::shaped(&c.it.name),
    }
}

/// `l` as a layer of this map of this project: another map, or another project, may reuse its id.
/// A map goes by what it is (`Map::instance_id`) and its name, as Define Projection's does: moving
/// it keeps its typed text, a map deleted before it doesn't hand its state to the next one, and a
/// copy keeps its layer ids and is another map. Renaming the map starts its layers' state afresh,
/// as it always did.
pub(crate) fn layer_key(app: &RustGisApp, l: &Layer) -> egui::Id {
    let map = app.session.map();
    egui::Id::unique((app.session.opened, map.instance_id(), map.name.as_str(), l.id))
}

/// Where the class chosen on a layer is kept.
fn chosen_key(app: &RustGisApp, l: &Layer) -> egui::Id {
    egui::Id::unique(("label_pane_class", layer_key(app, l)))
}

/// The class chosen on `l`, by the name it has now; Default when none is, or when the one chosen
/// went away (an undo, a script, the Assistant).
pub(crate) fn chosen<'a>(ui: &Ui, app: &RustGisApp, l: &'a Layer) -> Class<'a> {
    let name = ui.data(|d| d.get_temp::<String>(chosen_key(app, l)));
    match name.and_then(|n| extras(l).find(|c| c.name.eq_ignore_ascii_case(&n))) {
        Some(it) => Class { it, name: Some(&it.name) },
        None => Class { it: &l.labels.default, name: None },
    }
}

/// The class chooser, the pane's and the ribbon's: a class chosen in either is chosen in both. Its
/// id is made within the parent `Ui`, so the two don't clash.
pub(crate) fn class_combo(app: &RustGisApp, ui: &mut Ui, l: &Layer, c: &Class, width: f32) -> egui::Response {
    egui::ComboBox::from_id_salt("label_pane_class")
        .selected_text(shown(c))
        .width(width)
        .show_ui(ui, |ui| {
            for k in extras(l) {
                if ui.selectable_label(c.name == Some(k.name.as_str()), crate::i18n::shaped(&k.name)).clicked() {
                    choose(ui, app, l, Some(&k.name));
                }
            }
            let default = Class { it: &l.labels.default, name: None };
            if ui.selectable_label(c.name.is_none(), shown(&default)).clicked() {
                choose(ui, app, l, None);
            }
        })
        .response
}

fn choose(ui: &Ui, app: &RustGisApp, l: &Layer, name: Option<&str>) {
    let key = chosen_key(app, l);
    ui.data_mut(|d| match name {
        Some(n) => {
            d.insert_temp(key, n.to_string());
        }
        None => d.remove::<String>(key),
    });
}

/// Runs a label command from the pane on the active layer, the one it shows; a refusal shows as a
/// notice. The commands don't name the layer, as the ribbon's don't: a step recorded from them
/// (Record Task) then names it, so it replays on that layer by name (`RustGisApp::record_step`).
fn run(app: &mut RustGisApp, id: &str, params: Value) -> Option<Value> {
    app.run(id, params).map_err(|e| app.session.notify(e, true)).ok()
}

fn grid(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui)) {
    egui::Grid::new(("label_pane", id)).num_columns(2).min_col_width(LABEL_W).spacing(vec2(8.0, 6.0)).show(ui, add);
}

/// The chosen class's field and SQL clause (#618) on one page, as ArcGIS Pro's Class tab shows the
/// fields above the expression: what the label shows, then the features it labels. Named Content,
/// not Class, as the class itself is the one chosen in the card above the tabs.
fn content(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class, t: &Tokens) {
    field(app, ui, l, c);
    ui.add_space(4.0);
    // Closed until the class has an expression.
    let owner = egui::Id::unique((layer_key(app, l), c.name));
    egui::CollapsingHeader::new(RichText::new(tl!("By Expression")).font(semibold(12.5)))
        .id_salt(owner.with("label_by_open"))
        .default_open(!c.it.by.is_empty())
        .show(ui, |ui| by_expression(app, ui, l, c, t));
    ui.add_space(4.0);
    heading(ui, "SQL Query");
    sql(app, ui, l, c, t);
}

/// The class's text, size, colour and angle per feature from expressions (`labels.by`); each
/// empty takes the field, or the class's own setting.
fn by_expression(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class, t: &Tokens) {
    ui.label(
        RichText::new(tl!(
            "Text, e.g. \"name\" || ' (' || round(\"pop\" / 1e6, 1) || ' M)', in place of the field; size in points, color as '#RRGGBB', angle in degrees clockwise. Empty: the field's or the class's own."
        ))
        .small()
        .color(t.text_dim),
    );
    let by = &c.it.by;
    let mut rows = vec![("text", tl!("Text"), &by.text), ("size", tl!("Size"), &by.size), ("color", tl!("Color"), &by.color)];
    // Labels along lines keep the line's angle (one set by command still shows, to clear it).
    if !(l.geometry_type() == rustgis_engine::data::GeometryType::Polyline && c.it.placement.along_line()) || by.angle.is_some() {
        rows.push(("angle", tl!("Angle"), &by.angle));
    }
    let owner = egui::Id::unique((layer_key(app, l), c.name));
    for (key, label, cur) in rows {
        if let Some(text) = crate::panes::expression_box(ui, owner.with(("label_by", key)), label, cur.as_deref(), &l.dataset, t) {
            run(app, "labels.by", c.params(json!({ key: text })));
        }
    }
}

fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(tl!(text)).font(semibold(12.5)));
    ui.add_space(2.0);
}

/// A class being renamed: the name typed so far, for the class it was started on.
#[derive(Clone)]
struct Renaming {
    /// The project, map, layer and class it was started on.
    owner: egui::Id,
    text: String,
    focused: bool,
    /// The pass it was last shown on: one the pane skipped (closed, or behind another tab) ends it.
    pass: u64,
}

/// The pane's header for the chosen class (#858): its chooser, a row with New, Rename, Move Up,
/// Move Down and Remove for it (#722), and Visible. Default, last in the list, can be renamed or
/// hidden, but not removed or moved.
fn classes(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class, t: &Tokens) {
    let rename_key = egui::Id::unique("label_pane_rename");
    let owner = egui::Id::unique((layer_key(app, l), c.name));
    // A rename started on another class or layer (chosen since, or by an undo), or left when the
    // pane was last hidden, is dropped.
    let pass = ui.ctx().cumulative_pass_nr();
    let renaming = ui.data(|d| d.get_temp::<Renaming>(rename_key)).filter(|r| r.owner == owner && r.pass + 1 >= pass);
    ui.data_mut(|d| d.remove::<Renaming>(rename_key));
    let editing = renaming.is_some();
    grid(ui, "class_pick", |ui| {
        let input_label = ui.label(tl!("Class"));
        match renaming {
            Some(r) => rename_box(app, ui, l, c, rename_key, input_label.id, r),
            None => {
                class_combo(app, ui, l, c, 180.0).labelled_by(input_label.id);
            }
        }
        ui.end_row();
    });
    // Off while the class is renamed: a click on them ends the rename (the box loses focus), so
    // they would act on the class by the name it had before.
    ui.add_enabled_ui(!editing, |ui| {
        let count = extras(l).count();
        let at = c.name.and_then(|n| extras(l).position(|k| k.name == n));
        ui.horizontal_wrapped(|ui| {
            let full = l.labels.classes.len() >= MAX_LABEL_CLASSES;
            let max = MAX_LABEL_CLASSES.to_string();
            let new = ui
                .add_enabled(!full, egui::Button::new(tl!("New")))
                .on_hover_text(tl!("Add a class with this one's field, text symbol, placement and range."))
                .on_disabled_hover_text(crate::i18n::fmt("A layer keeps at most {max} label classes besides Default.", &[("max", &max)]));
            if new.clicked() {
                let p = named(json!({"name": new_name(&l.labels)}), "from", c.name);
                if let Some(added) = run(app, "labels.class.add", p) {
                    choose(ui, app, l, added.get("class").and_then(Value::as_str));
                }
            }
            if ui.button(tl!("Rename")).clicked() {
                let r = Renaming { owner, text: c.it.name.clone(), focused: false, pass };
                ui.data_mut(|d| d.insert_temp(rename_key, r));
            }
            let up = at.filter(|i| *i > 0).map(|i| i - 1);
            let down = at.filter(|i| i + 1 < count).map(|i| i + 1);
            let moves = [
                ("up", "Move Up", "Move up: labels of the classes listed first are placed first when they compete for room.", up),
                ("down", "Move Down", "Move down: labels of the classes listed first are placed first when they compete for room.", down),
            ];
            for (icon, label, tip, to) in moves {
                let moved = ui
                    .add_enabled_ui(to.is_some(), |ui| {
                        // Named for screen readers (and tests) by its label, as the Bookmarks
                        // pane's icons; its one tooltip says why the order matters.
                        let enabled = ui.is_enabled();
                        let r = crate::widgets::icon_button(ui, icon, tl!(tip));
                        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tl!(label)));
                        r
                    })
                    .inner;
                if moved.clicked() {
                    run(app, "labels.class.move", c.params(json!({"to": to})));
                }
            }
            // At the far end and in red: it is the one that deletes, and its name is close to
            // Rename's. On a row of its own where the pane is too narrow for it beside the rest.
            let font = egui::TextStyle::Button.resolve(ui.style());
            if ui.available_size_before_wrap().x < crate::widgets::text_w(ui, tl!("Remove"), font) + 2.0 * ui.spacing().button_padding.x {
                ui.end_row();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let remove = ui
                    .add_enabled(at.is_some(), egui::Button::new(RichText::new(tl!("Remove")).color(t.red)))
                    .on_disabled_hover_text(tl!("Default can't be removed. You can rename or hide it."));
                if remove.clicked() {
                    // Default chosen outright: a class added later by the removed one's name (an
                    // undo, a script) isn't chosen again by the name left behind.
                    if run(app, "labels.class.remove", c.params(json!({}))).is_some() {
                        choose(ui, app, l, None);
                    }
                }
            });
        });
        let mut visible = c.it.visible;
        if ui.checkbox(&mut visible, tl!("Visible")).on_hover_text(tl!("A hidden class leaves its features unlabelled.")).changed() {
            run(app, "labels.class.update", c.params(json!({"visible": visible})));
        }
    });
}

/// The box the chosen class is renamed in: Enter (or clicking away) renames it, Escape leaves it as
/// it was. A name refused (empty, or another class's) keeps the box open, with the notice saying why.
fn rename_box(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class, key: egui::Id, label: egui::Id, mut r: Renaming) {
    let keys = egui::EventFilter { escape: true, ..Default::default() };
    let edit = ui.add(egui::TextEdit::singleline(&mut r.text).desired_width(180.0).event_filter(keys)).labelled_by(label);
    if !r.focused {
        edit.request_focus();
        r.focused = true;
    }
    if edit.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        return;
    }
    if edit.lost_focus() {
        // Left alone only when unchanged as typed. A name past the limit is sent as typed even when
        // its cut is the class's own name: the command cuts it and says so (#2122).
        let name = label_class_name(&r.text);
        if r.text.trim() == c.it.name {
            return;
        }
        if run(app, "labels.class.rename", json!({"class": c.it.name, "name": r.text})).is_some() {
            // Default stays chosen by no name; another class goes by its new one.
            if c.name.is_some() {
                choose(ui, app, l, Some(&name));
            }
            return;
        }
        r.focused = false;
    }
    r.pass = ui.ctx().cumulative_pass_nr();
    ui.data_mut(|d| d.insert_temp(key, r));
}

/// The first "Class N" no class on `labels` goes by.
fn new_name(labels: &Labeling) -> String {
    (1..=MAX_LABEL_CLASSES + 2)
        .map(|n| crate::i18n::fmt("Class {n}", &[("n", &n.to_string())]))
        .find(|n| labels.class(n).is_none())
        .unwrap_or_default()
}

/// How a list with a search box closes: on a click outside it or a pick ([`end_search`]), not on
/// any click (egui's default), which would close it on clicking its search box.
pub(crate) const SEARCHED_LIST_CLOSES: egui::PopupCloseBehavior = egui::PopupCloseBehavior::CloseOnClickOutside;

/// A list's search box, as its first row: the text kept for `id` while the list is reopened,
/// lowercased to match names by. The Field and Font boxes share it, so they search alike.
pub(crate) fn list_search(ui: &mut Ui, id: egui::Id, hint: &str) -> String {
    let mut text = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_default();
    if ui.add(egui::TextEdit::singleline(&mut text).hint_text(hint)).changed() {
        ui.data_mut(|d| d.insert_temp(id, text.clone()));
    }
    text.to_lowercase()
}

/// A pick ends the search and closes the list (a searched list stays open on other clicks, its
/// search box's: `SEARCHED_LIST_CLOSES`): the list opens whole next time.
pub(crate) fn end_search(ui: &Ui, id: egui::Id) {
    ui.data_mut(|d| d.remove::<String>(id));
    ui.close();
}

/// The field the class labels with, chosen as the font is: the box shows it (or says it is gone,
/// as a style or a service can leave it), and the list has a search for a layer with many.
fn field(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class) {
    let fields = &l.dataset.fields;
    let cur = &c.it.field;
    // A layer without fields leaves its classes on none.
    let shown = match l.dataset.field_index(cur) {
        Some(_) => cur.clone(),
        None if cur.is_empty() => tl!("<None>").to_string(),
        None => crate::i18n::fmt("{name} (not in the layer)", &[("name", cur)]),
    };
    let search_id = layer_key(app, l).with("label_pane_field_search");
    grid(ui, "field", |ui| {
        let input_label = ui.label(tl!("Field"));
        egui::ComboBox::from_id_salt("label_pane_field")
            .selected_text(shown)
            .width(180.0)
            .height(320.0)
            .close_behavior(SEARCHED_LIST_CLOSES)
            .show_ui(ui, |ui| {
                let search = list_search(ui, search_id, tl!("Search fields"));
                let mut matching = fields.iter().filter(|f| f.name.to_lowercase().contains(&search)).peekable();
                if fields.is_empty() {
                    ui.weak(tl!("This layer has no fields."));
                } else if matching.peek().is_none() {
                    ui.weak(tl!("No fields match"));
                }
                for f in matching {
                    let on = f.name.eq_ignore_ascii_case(cur);
                    // Any pick ends the search, the chosen field's too: the box closes on it.
                    if ui.selectable_label(on, &f.name).clicked() {
                        if !on {
                            run(app, "labels.field", c.params(json!({"field": f.name})));
                        }
                        end_search(ui, search_id);
                    }
                }
            })
            .response
            .labelled_by(input_label.id);
        ui.end_row();
    });
}

/// The class's SQL clause: its labels, and their style, go only to the features that match it;
/// none takes every feature.
fn sql(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class, t: &Tokens) {
    let labels = &l.labels;
    // One note, about what decides the labels first: labels off, then a hidden class, then
    // other visible classes (those the map draws, Default included). Each is a whole sentence,
    // as joined ones would read in the wrong order right to left.
    if !labels.enabled {
        ui.label(RichText::new(tl!("Labels are off for this layer: the clause applies once they are on.")).small().color(t.text_dim));
    } else if !c.it.visible {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(tl!("This class is hidden, so it labels nothing.")).small().color(t.text_dim));
            if ui.small_button(tl!("Show labels")).clicked() {
                run(app, "labels.class.update", c.params(json!({"visible": true})));
            }
        });
    } else if labels.in_order().filter(|k| k.visible).count() > 1 {
        let said = tl!("Each class labels the features its own clause matches, so a feature can get a label from more than one.");
        ui.label(RichText::new(said).small().color(t.text_dim));
    }
    // Counted among the features the layer draws at the map's scale, as its labels are.
    let scale = app.session.map().scale();
    let count = |w: &str| -> Result<(usize, usize), String> {
        let e = rustgis_engine::data::query::parse_with_diagnostics(w, &l.dataset)?;
        let rows = l.drawn_rows(scale);
        let of = rows.iter().filter(|r| **r).count();
        let n = rows.iter().enumerate().filter(|(i, r)| **r && rustgis_engine::data::query::eval(&e, &l.dataset, *i)).count();
        Ok((n, of))
    };
    // A draft belongs to this class of this layer.
    let owner = egui::Id::unique((layer_key(app, l), c.name));
    // A count holds for this project state at this scale (display filters follow the scale).
    let version = egui::Id::unique((app.session.revision, scale.to_bits())).value();
    let applied = match crate::sqlbox::show(ui, ("label_sql", owner), owner, version, c.it.where_.as_deref(), &l.dataset, count) {
        Some(crate::sqlbox::Apply::Clause(w)) => json!({"where": w}),
        Some(crate::sqlbox::Apply::Clear) => json!({"where": null}),
        None => return,
    };
    run(app, "labels.class.update", c.params(applied));
}

fn text_symbol(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class) {
    grid(ui, "symbol", |ui| {
        font(app, ui, l, c);
        ui.end_row();
        let input_label = ui.label(tl!("Size"));
        // The whole range `labels.style` accepts (#457); the map follows a drag and letting
        // go runs the command once, so a drag is one undo step.
        let mut size = f64::from(c.it.size);
        let r = ui
            .add(egui::DragValue::new(&mut size).update_while_editing(false).range(LABEL_SIZE).speed(0.1).suffix(Unit::TextPt.suffix()))
            .labelled_by(input_label.id);
        let id = l.id;
        crate::ribbon::live_drag(
            app,
            ui,
            &r,
            f64::from(c.it.size),
            size,
            |app, x| {
                if let Some(k) = app.session.map_mut().layer_mut(id).and_then(|l| class_mut(&mut l.labels, c.name)) {
                    k.size = x.clamp(*LABEL_SIZE.start(), *LABEL_SIZE.end()) as f32;
                }
            },
            |app, x| {
                run(app, "labels.style", c.params(json!({"size": x})));
            },
        );
        ui.end_row();
        ui.label(tl!("Color"));
        let mut color = c32(c.it.color);
        if crate::widgets::color_button(ui, &mut color).changed() {
            color_drag(app, ui, l, c.name, rgba(color));
        }
        ui.end_row();
        ui.label("");
        ui.horizontal(|ui| {
            let mut bold = c.it.bold;
            if ui.checkbox(&mut bold, tl!("Bold")).changed() {
                run(app, "labels.style", c.params(json!({"bold": bold})));
            }
            let mut italic = c.it.italic;
            if ui.checkbox(&mut italic, tl!("Italic")).changed() {
                run(app, "labels.style", c.params(json!({"italic": italic})));
            }
            let mut halo = c.it.halo;
            if ui.checkbox(&mut halo, tl!("Halo")).changed() {
                run(app, "labels.style", c.params(json!({"halo": halo})));
            }
        });
        ui.end_row();
        letter_spacing(app, ui, l, c);
        ui.end_row();
        wrapping(app, ui, l, c);
        if c.it.halo {
            halo_style(app, ui, l, c);
        }
        background(app, ui, l, c);
    });
}

/// A rectangle behind the text: its fill and outline (each may be none), the outline's width, how
/// far it reaches past the text, and its corners' radius.
fn background(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class) {
    ui.label("");
    let mut on = c.it.background.is_some();
    if ui.checkbox(&mut on, tl!("Background")).on_hover_text(tl!("A rectangle behind the text.")).changed() {
        run(app, "labels.style", c.params(json!({"background": on})));
    }
    ui.end_row();
    let Some(b) = c.it.background.clone() else { return };
    for (label, part, cur) in [("Fill", Part::Fill, b.fill), ("Outline", Part::Outline, b.stroke)] {
        ui.label(tl!(label));
        ui.horizontal(|ui| {
            let mut none = cur.is_none();
            if ui.checkbox(&mut none, tl!("None")).changed() {
                // Back on in the default's colour (and an outline as wide, if it had none).
                let d = rustgis_engine::map::LabelBackground::default();
                let change = match (part, none) {
                    (Part::Fill, true) => json!({"fill": ""}),
                    (Part::Fill, false) => json!({"fill": d.fill.map(|f| f.hex())}),
                    (_, true) => json!({"stroke": ""}),
                    (_, false) => json!({"stroke": d.stroke.map(|f| f.hex()), "strokeWidth": b.stroke_width.max(d.stroke_width)}),
                };
                run(app, "labels.style", c.params(json!({"background": change})));
            }
            if let Some(cur) = cur {
                let mut color = c32(cur);
                if crate::widgets::color_button(ui, &mut color).changed() {
                    pick_drag(app, ui, l, c.name, part, rgba(color));
                }
            }
        });
        ui.end_row();
    }
    let id = l.id;
    // A number of the background's, dragged live and set by `labels.style` once let go.
    let number = |app: &mut RustGisApp, ui: &mut Ui, label: &str, cur: f32, range: std::ops::RangeInclusive<f64>, key: &'static str| {
        let input_label = ui.label(tl!(label));
        let mut v = f64::from(cur);
        let r = ui
            .add(egui::DragValue::new(&mut v).update_while_editing(false).range(range.clone()).speed(0.05).suffix(Unit::TextPt.suffix()))
            .labelled_by(input_label.id);
        crate::ribbon::live_drag(
            app,
            ui,
            &r,
            f64::from(cur),
            v,
            |app, x| {
                let x = x.clamp(*range.start(), *range.end()) as f32;
                if let Some(b) =
                    app.session.map_mut().layer_mut(id).and_then(|l| class_mut(&mut l.labels, c.name)).and_then(|k| k.background.as_mut())
                {
                    match key {
                        "strokeWidth" => b.stroke_width = x,
                        "radius" => b.radius = x,
                        "across" => b.padding[0] = x,
                        _ => b.padding[1] = x,
                    }
                }
            },
            |app, x| {
                let change = match key {
                    "across" => json!({"padding": [x, b.padding[1]]}),
                    "upDown" => json!({"padding": [b.padding[0], x]}),
                    other => json!({other: x}),
                };
                run(app, "labels.style", c.params(json!({"background": change})));
            },
        );
        ui.end_row();
    };
    use rustgis_engine::map::symbology::{BACKGROUND_PADDING, BACKGROUND_STROKE};
    if b.stroke.is_some() {
        number(app, ui, "Outline width", b.stroke_width, BACKGROUND_STROKE, "strokeWidth");
    }
    number(app, ui, "Padding across", b.padding[0], BACKGROUND_PADDING, "across");
    number(app, ui, "Padding up and down", b.padding[1], BACKGROUND_PADDING, "upDown");
    number(app, ui, "Corner radius", b.radius, BACKGROUND_PADDING, "radius");
}

/// Wrapping: a character the text breaks at (typed, set once the field is left), a longest line
/// in characters (0: none), and how the lines line up.
fn wrapping(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class) {
    use rustgis_engine::map::layout::TextAlign;
    use rustgis_engine::map::symbology::MAX_WRAP_LENGTH;
    let input_label = ui.label(tl!("Wrap at"));
    let key = layer_key(app, l).with(("label_pane_wrap_char", c.name));
    let current = c.it.wrap_char.clone().unwrap_or_default();
    let mut buf = ui.data(|d| d.get_temp::<String>(key)).unwrap_or_else(|| current.clone());
    let r = ui
        .add(egui::TextEdit::singleline(&mut buf).char_limit(rustgis_engine::map::symbology::MAX_WRAP_CHAR).desired_width(60.0))
        .labelled_by(input_label.id)
        .on_hover_text(tl!("A line break wherever this occurs, left out (a space puts each word on its own line)."));
    if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(key, buf));
    } else {
        ui.data_mut(|d| d.remove::<String>(key));
        if r.lost_focus() && buf != current {
            run(app, "labels.style", c.params(json!({"wrapChar": buf})));
        }
    }
    ui.end_row();
    let input_label = ui.label(tl!("Wrap length"));
    let mut n = f64::from(c.it.wrap_length);
    let r = ui
        .add(
            egui::DragValue::new(&mut n)
                .update_while_editing(false)
                .range(0..=MAX_WRAP_LENGTH)
                .speed(0.2)
                .max_decimals(0)
                .custom_formatter(|v, _| {
                    if v <= 0.0 { tl!("Off").to_string() } else { crate::i18n::fmt("{n} characters", &[("n", &v.to_string())]) }
                }),
        )
        .labelled_by(input_label.id)
        .on_hover_text(tl!("Lines longer than this are broken between their words."));
    let id = l.id;
    crate::ribbon::live_drag(
        app,
        ui,
        &r,
        f64::from(c.it.wrap_length),
        n,
        |app, x| {
            if let Some(k) = app.session.map_mut().layer_mut(id).and_then(|l| class_mut(&mut l.labels, c.name)) {
                k.wrap_length = x.clamp(0.0, f64::from(MAX_WRAP_LENGTH)) as u32;
            }
        },
        |app, x| {
            run(app, "labels.style", c.params(json!({"wrapLength": x.round()})));
        },
    );
    ui.end_row();
    ui.label(tl!("Line alignment"));
    ui.horizontal(|ui| {
        for a in TextAlign::ALL {
            if ui.selectable_label(c.it.line_align == a, tl!(a.label())).clicked() && c.it.line_align != a {
                run(app, "labels.style", c.params(json!({"lineAlign": a.code()})));
            }
        }
    });
    ui.end_row();
}

/// The space between the letters, in points (negative: tighter).
fn letter_spacing(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class) {
    let input_label = ui.label(tl!("Letter spacing"));
    let (lo, hi) = (rustgis_engine::map::layout::MIN_LETTER_SPACING, rustgis_engine::map::layout::MAX_LETTER_SPACING);
    let mut spacing = f64::from(c.it.spacing);
    let r = ui
        .add(egui::DragValue::new(&mut spacing).update_while_editing(false).range(lo..=hi).speed(0.05).suffix(Unit::TextPt.suffix()))
        .labelled_by(input_label.id);
    let id = l.id;
    crate::ribbon::live_drag(
        app,
        ui,
        &r,
        f64::from(c.it.spacing),
        spacing,
        |app, x| {
            if let Some(k) = app.session.map_mut().layer_mut(id).and_then(|l| class_mut(&mut l.labels, c.name)) {
                k.spacing = x.clamp(lo, hi) as f32;
            }
        },
        |app, x| {
            run(app, "labels.style", c.params(json!({"spacing": x})));
        },
    );
}

/// The halo's colour (automatic: white or dark, whichever stands out from the text) and width:
/// the thin halo, or one of its own width in points.
fn halo_style(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class) {
    ui.label(tl!("Halo color"));
    ui.horizontal(|ui| {
        let mut auto = c.it.halo_color.is_none();
        if ui.checkbox(&mut auto, tl!("Automatic")).on_hover_text(tl!("White behind dark text, dark behind light.")).changed() {
            let v = if auto { json!("") } else { json!(c.it.halo_color_for(c.it.color).hex()) };
            run(app, "labels.style", c.params(json!({"haloColor": v})));
        }
        if !auto {
            let mut color = c32(c.it.halo_color_for(c.it.color));
            if crate::widgets::color_button(ui, &mut color).changed() {
                pick_drag(app, ui, l, c.name, Part::Halo, rgba(color));
            }
        }
    });
    ui.end_row();
    let input_label = ui.label(tl!("Halo width"));
    ui.horizontal(|ui| {
        let mut thin = c.it.halo_width.is_none();
        if ui.checkbox(&mut thin, tl!("Thin")).changed() {
            let v = if thin { json!(null) } else { json!(1.0) };
            run(app, "labels.style", c.params(json!({"haloWidth": v})));
        }
        let Some(width) = c.it.halo_width else { return };
        let mut w = f64::from(width);
        let r = ui
            .add(egui::DragValue::new(&mut w).update_while_editing(false).range(HALO_WIDTH).speed(0.05).suffix(Unit::TextPt.suffix()))
            .labelled_by(input_label.id);
        let id = l.id;
        crate::ribbon::live_drag(
            app,
            ui,
            &r,
            f64::from(width),
            w,
            |app, x| {
                if let Some(k) = app.session.map_mut().layer_mut(id).and_then(|l| class_mut(&mut l.labels, c.name)) {
                    k.halo_width = Some(x.clamp(*HALO_WIDTH.start(), *HALO_WIDTH.end()) as f32);
                }
            },
            |app, x| {
                run(app, "labels.style", c.params(json!({"haloWidth": x})));
            },
        );
    });
    ui.end_row();
}

/// The most installed families the font list shows at once (a machine can have thousands); the
/// rest are found by typing part of a name.
const MAX_FONTS_SHOWN: usize = 200;

/// The installed family the labels are drawn in: the label font, or one picked from the
/// installed families (found by typing part of the name). A family this machine lacks, from a
/// project made on another, is shown as missing and drawn in the label font.
fn font(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class) {
    let input_label = ui.label(tl!("Font"));
    let search_id = layer_key(app, l).with("label_pane_font_search");
    let picked = family_picker(ui, "label_pane_font", search_id, c.it.font.as_deref());
    picked.response.labelled_by(input_label.id);
    if let Some(name) = picked.chosen {
        run(app, "labels.style", c.params(json!({"font": name.unwrap_or_default()})));
    }
}

/// What [`family_picker`] showed, and what was picked: `Some(None)` the label font, `Some(Some(name))`
/// an installed family.
pub(crate) struct Picked {
    pub response: egui::Response,
    pub chosen: Option<Option<String>>,
}

/// A list of the installed families to pick from (found by typing part of the name, kept under
/// `search_id`), the label font first; `cur` the one in use (none: the label font). A family this
/// machine lacks, from a project made on another, is shown as missing. Until the installed fonts
/// are indexed (on a thread of their own), a disabled button says so.
pub(crate) fn family_picker(ui: &mut Ui, salt: impl std::hash::Hash + std::fmt::Debug, search_id: egui::Id, cur: Option<&str>) -> Picked {
    let Some(installed) = families::installed_now() else {
        families::warm_up();
        let response = ui.add_enabled(false, egui::Button::new(tl!("Reading the installed fonts…")));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        return Picked { response, chosen: None };
    };
    let shown = match cur {
        None => tl!("Label font").to_string(),
        Some(name) if families::find(name).is_some() => name.to_string(),
        Some(name) => crate::i18n::fmt("{name} (not installed)", &[("name", name)]),
    };
    let mut chosen = None;
    let response = egui::ComboBox::from_id_salt(salt)
        .selected_text(shown)
        .width(180.0)
        .height(320.0)
        .close_behavior(SEARCHED_LIST_CLOSES)
        .show_ui(ui, |ui| {
            let search = list_search(ui, search_id, tl!("Search fonts"));
            if ui.selectable_label(cur.is_none(), tl!("Label font")).clicked() {
                if cur.is_some() {
                    chosen = Some(None);
                }
                end_search(ui, search_id);
            }
            let mut matching = installed.iter().filter(|f| f.listed && (search.is_empty() || f.name.to_lowercase().contains(&search)));
            for f in matching.by_ref().take(MAX_FONTS_SHOWN) {
                let on = cur.is_some_and(|c| c.eq_ignore_ascii_case(&f.name));
                if ui.selectable_label(on, &f.name).clicked() {
                    if !on {
                        chosen = Some(Some(f.name.clone()));
                    }
                    end_search(ui, search_id);
                }
            }
            let more = matching.count();
            if more > 0 {
                ui.weak(crate::i18n::fmt("{count} more: type part of a name", &[("count", &more.to_string())]));
            }
        })
        .response;
    Picked { response, chosen }
}

/// The heading over what a point's or a polygon's label may do for want of room.
fn fitting_heading(ui: &mut Ui) {
    ui.add_space(4.0);
    ui.label(RichText::new(tl!("When a label doesn't fit")).size(11.5));
}

/// The box that lets a point's or a polygon's label go on two lines where it doesn't fit on one.
fn stack_box(app: &mut RustGisApp, ui: &mut Ui, c: &Class, help: &str) {
    let mut on = c.it.stack;
    if ui.checkbox(&mut on, tl!("Stack the text on two lines when it doesn't fit")).on_hover_text(help).changed() {
        run(app, "labels.placement", c.params(json!({"stack": on})));
    }
}

/// The row that lets a point's or a polygon's label that fits nowhere try smaller sizes, down to a
/// minimum (#3898): a box, then, while it is on, the smallest size.
fn shrink_row(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class, help: &str) {
    use rustgis_engine::map::symbology::{DEFAULT_LABEL_MIN_SIZE, label_min_size};
    // The size on a line of its own, under the box: the box's text takes the pane's width.
    ui.vertical(|ui| {
        let label = tl!("Make the label smaller when it doesn't fit");
        let mut on = c.it.min_size.is_some();
        let boxed = ui.checkbox(&mut on, label).on_hover_text(help);
        let toggled = boxed.changed();
        if toggled {
            let least = if on { json!(DEFAULT_LABEL_MIN_SIZE) } else { Value::Null };
            run(app, "labels.placement", c.params(json!({"minSize": least})));
        }
        // Not in the frame the box changes: `c` is from before the command, and an edit that ends in
        // that frame yields to the box (as the duplicates' distance, #2847). Scoped to its layer and
        // class, written when let go.
        let Some(least) = c.it.min_size.filter(|_| !toggled) else { return };
        ui.horizontal(|ui| {
            ui.add_space(ui.spacing().icon_width + ui.spacing().item_spacing.x);
            ui.push_id(("label_min_size", l.instance_id(), c.name), |ui| {
                let mut v = f64::from(least);
                let drag = crate::widgets::Dragged::lend(ui, egui::Id::unique(("label_min_size_drag", l.instance_id(), c.name)), &mut v);
                let r = ui
                    .add(
                        egui::DragValue::new(&mut v)
                            .update_while_editing(false)
                            .range(LABEL_SIZE)
                            .speed(0.1)
                            .max_decimals(1)
                            .prefix(format!("{} ", tl!("down to")))
                            .suffix(Unit::TextPt.suffix()),
                    )
                    .labelled_by(boxed.id)
                    .on_hover_text(tl!("The smallest size the label shrinks to."));
                // A size `label_min_size` refuses (not a number) leaves the minimum as it is: null
                // would turn it off.
                if drag.settled(ui, &r, &mut v)
                    && let Some(size) = label_min_size(v).filter(|&n| n != least)
                {
                    run(app, "labels.placement", c.params(json!({"minSize": size})));
                }
            });
        });
    });
}

/// Edits this label class's placement, including overlap and callout options, through commands.
fn position(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class) {
    let cur = c.it.placement;
    let pick = |app: &mut RustGisApp, ui: &mut Ui, pl: LabelPlacement| {
        if ui.add_sized(vec2(92.0, 22.0), egui::Button::selectable(cur == pl, tl!(pl.label())).truncate()).clicked() && cur != pl {
            run(app, "labels.placement", c.params(json!({"position": pl.code()})));
        }
    };
    ui.horizontal(|ui| pick(app, ui, LabelPlacement::Auto));
    ui.add_space(2.0);
    egui::Grid::new(("label_pane", "position")).spacing(vec2(4.0, 4.0)).show(ui, |ui| {
        for row in GRID {
            for pl in row {
                pick(app, ui, pl);
            }
            ui.end_row();
        }
    });
    // Points: the other places round the point, tried when the label's own is taken (#1011).
    if l.geometry_type() == rustgis_engine::data::GeometryType::Point {
        fitting_heading(ui);
        let mut on = c.it.other_positions;
        let help = tl!("When its place is taken, the label tries the other places round the point, corners first.");
        if ui.checkbox(&mut on, tl!("Try other places round the point")).on_hover_text(help).changed() {
            run(app, "labels.placement", c.params(json!({"otherPositions": on})));
        }
        let help = tl!(
            "When the label fits nowhere on one line, it tries the same places with its text on two, broken at a space. Not for one word, text already on lines, a label moved by hand, or a class showing all labels; nor for a label square to a line or along a guide where it finds one."
        );
        stack_box(app, ui, c, help);
        let help = tl!(
            "When the label fits nowhere at its size, it tries every place again at up to three smaller sizes, down to this one. Not for a label moved by hand or a class showing all labels; nor for a label square to a line or along a guide where it finds one."
        );
        shrink_row(app, ui, l, c, help);
        repel_row(app, ui, l, c);
        square_to(app, ui, l, c);
    }
    // Polygons: where the text fits best inside, tried before the label's own place (#3268), then
    // further inside (#3500) or round a polygon its name doesn't fit (#3484). Not for a label curved
    // or along a guide, whose course is its place.
    if l.geometry_type() == rustgis_engine::data::GeometryType::Polygon && c.it.places_inside_polygons() {
        // Above the heading, as it moves a name that fits too.
        ui.add_space(4.0);
        let mut on = c.it.other_positions;
        let help = tl!(
            "The label goes where it fits best inside the polygon; if that is taken, where it goes without this, then elsewhere inside, or round a polygon its text doesn't fit."
        );
        if ui.checkbox(&mut on, tl!("Try other places inside and around the polygon")).on_hover_text(help).changed() {
            run(app, "labels.placement", c.params(json!({"otherPositions": on})));
        }
    }
    // A polygon's label on two lines (#3849), curved or along a guide too: it stacks where it finds
    // no course.
    if l.geometry_type() == rustgis_engine::data::GeometryType::Polygon {
        fitting_heading(ui);
        let help = tl!(
            "When the label is whole inside its polygon only on two lines, or fits nowhere on one, its text goes on two, broken at a space. Not for one word, text already on lines, a label moved by hand or turned by its angle expression, or a class showing all labels; nor for a label along a curve or a guide where it finds one."
        );
        stack_box(app, ui, c, help);
        let help = tl!(
            "When the label fits nowhere at its size, it tries every place again at up to three smaller sizes, down to this one. Not for a label moved by hand or turned by its angle expression, or a class showing all labels; nor for a label along a curve or a guide where it finds one."
        );
        shrink_row(app, ui, l, c, help);
        repel_row(app, ui, l, c);
    }
    // Lines: the text along them, straight or bending with them.
    if l.geometry_type() == rustgis_engine::data::GeometryType::Polyline {
        ui.add_space(4.0);
        ui.label(RichText::new(tl!("Along lines")).size(11.5));
        ui.horizontal(|ui| {
            pick(app, ui, LabelPlacement::Parallel);
            pick(app, ui, LabelPlacement::Curved);
        });
        if cur.along_line() {
            ui.add_space(4.0);
            let mut on = c.it.slide;
            let help = tl!(
                "A label dragged with Move Label slides along its line, and goes back onto it if it was off. Hold Alt to move it anywhere. Labels stay where they are until dragged."
            );
            if ui.checkbox(&mut on, tl!("Slide along the line when moved")).on_hover_text(help).changed() {
                run(app, "labels.class.update", c.params(json!({"slide": on})));
            }
            repeat(app, ui, l, c);
            line_offset(app, ui, l, c);
            overrun_row(app, ui, l, c);
            // One label a line: other places along it, tried when its own won't do (#1187). Each
            // repeat is already a place of its own.
            if c.it.repeat.is_none() {
                ui.add_space(4.0);
                let mut on = c.it.other_positions;
                let help = tl!("If its place is taken or (curved) the line bends too much, the label tries other places along the line.");
                if ui.checkbox(&mut on, tl!("Try other places along the line")).on_hover_text(help).changed() {
                    run(app, "labels.placement", c.params(json!({"otherPositions": on})));
                }
            }
        }
    }
    ui.add_space(6.0);
    offset(app, ui, l, c);
    ui.add_space(6.0);
    crowding(app, ui, l, c);
}

/// Points: the label square to the nearest line of another layer (#2263), as a river's or a
/// road's crossing is named: the Perpendicular choice, then the layer its lines come from. It
/// needs a line or polygon layer, so it starts on the first one the map has.
fn square_to(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class) {
    use rustgis_engine::data::GeometryType;
    let lines: Vec<String> = app
        .session
        .map()
        .layers
        .iter()
        // As `labels.placement` takes them: a layer with any line or polygon.
        .filter(|o| o.id != l.id && (o.has_geometry(GeometryType::Polyline) || o.has_geometry(GeometryType::Polygon)))
        .map(|o| o.name.clone())
        .collect();
    let on = c.it.placement == LabelPlacement::Perpendicular;
    let to = c.it.square_to.as_ref();
    ui.add_space(4.0);
    ui.label(RichText::new(tl!("Square to a line")).size(11.5));
    // The layer kept from before when it can still be one (with its distance), else the first.
    let kept = to.filter(|t| lines.iter().any(|n| n.eq_ignore_ascii_case(&t.layer)));
    let first = kept.map(|t| t.layer.clone()).or_else(|| lines.first().cloned());
    let button = egui::Button::selectable(on, tl!(LabelPlacement::Perpendicular.label())).truncate();
    let clicked = ui
        .add_enabled_ui(first.is_some(), |ui| ui.add_sized(vec2(124.0, 22.0), button))
        .inner
        .on_hover_text(tl!("The label starts at the point and runs square to the nearest line of the layer chosen below."))
        .on_disabled_hover_text(tl!("The map has no line or polygon layer to be square to."))
        .clicked();
    if clicked
        && !on
        && let Some(layer) = first
    {
        let within = kept.map(|t| t.within);
        run(app, "labels.placement", c.params(json!({"position": "perpendicular", "to": {"layer": layer, "within": within}})));
    }
    if !on {
        return;
    }
    let cur = to.map(|t| t.layer.clone()).unwrap_or_default();
    grid(ui, "square_to", |ui| {
        let input_label = ui.label(tl!("Line layer"));
        egui::ComboBox::from_id_salt("label_pane_square_to")
            .selected_text(crate::i18n::shaped(&cur))
            .width(180.0)
            .show_ui(ui, |ui| {
                for name in &lines {
                    if ui.selectable_label(*name == cur, crate::i18n::shaped(name)).clicked() && *name != cur {
                        let within = to.map(|t| t.within);
                        run(app, "labels.placement", c.params(json!({"to": {"layer": name, "within": within}})));
                    }
                }
            })
            .response
            .labelled_by(input_label.id);
        ui.end_row();
    });
}

/// A weight's box (0 to 10), the pane's and the Label Weights window's (#4562): the new weight once
/// let go or typed. `key` names the number it edits, so another shown mid-drag drops the drag and
/// nothing is written until it is let go (#2803). `names` are the widgets that label it.
pub(crate) fn weight_box(ui: &mut Ui, key: egui::Id, names: &[egui::Id], saved: u8, help: &str) -> Option<u8> {
    use rustgis_engine::map::symbology::{LABEL_WEIGHT, label_weight};
    ui.push_id(key, |ui| {
        let mut v = f64::from(saved);
        let drag = crate::widgets::Dragged::lend(ui, key.with("drag"), &mut v);
        let mut r = ui.add(egui::DragValue::new(&mut v).update_while_editing(false).range(LABEL_WEIGHT).speed(0.05).max_decimals(0));
        for name in names {
            r = r.labelled_by(*name);
        }
        let r = r.on_hover_text(help);
        (drag.settled(ui, &r, &mut v) && label_weight(v) != saved).then(|| label_weight(v))
    })
    .inner
}

pub(crate) fn weight_help() -> &'static str {
    tl!("Where labels compete for a place, the heavier class's label wins, whatever its layer's place.")
}

pub(crate) fn obstacle_help() -> &'static str {
    tl!(
        "A label whose class's weight isn't above this isn't placed over one of this layer's points, lines or polygons, their outlines and drawn fills (an extruded roof counts until it is raised further than its edge reaches), except its own feature's. 0: they are no obstacle."
    )
}

/// The rows for what ranks the class's own labels (#4826): the numeric field whose higher value wins
/// where they compete, or the expression a command set, and whether the lower wins instead.
fn priority(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class) {
    use rustgis_engine::data::query::{Expr, parse_fields};
    let ds = &l.dataset;
    let cur = c.it.priority.as_deref();
    let read = cur.map(|t| parse_fields(t, ds));
    let on = match &read {
        Some(Ok(Expr::Field(i))) => ds.fields.get(*i).map(|f| f.name.as_str()),
        _ => None,
    };
    let shown = match (cur, &read) {
        (Some(t), Some(Err(_))) => crate::i18n::fmt("{name} (not in the layer)", &[("name", t)]),
        (Some(t), _) => on.unwrap_or(t).to_string(),
        (None, _) => tl!("<None>").to_string(),
    };
    let search_id = layer_key(app, l).with("label_pane_priority_search");
    let input_label = ui.label(tl!("Priority field"));
    egui::ComboBox::from_id_salt("label_pane_priority")
        .selected_text(shown)
        .width(180.0)
        .truncate()
        .height(320.0)
        .close_behavior(SEARCHED_LIST_CLOSES)
        .show_ui(ui, |ui| {
            let search = list_search(ui, search_id, tl!("Search fields"));
            if ui.selectable_label(cur.is_none(), tl!("<None>")).clicked() {
                if cur.is_some() {
                    run(app, "labels.placement", c.params(json!({"priorityField": null})));
                }
                end_search(ui, search_id);
            }
            let mut matching = ds.fields.iter().filter(|f| f.ty.is_numeric() && f.name.to_lowercase().contains(&search)).peekable();
            if !ds.fields.iter().any(|f| f.ty.is_numeric()) {
                ui.weak(tl!("This layer has no numeric field"));
            } else if matching.peek().is_none() {
                ui.weak(tl!("No fields match"));
            }
            for f in matching {
                if ui.selectable_label(on == Some(f.name.as_str()), &f.name).clicked() {
                    if on != Some(f.name.as_str()) {
                        run(app, "labels.placement", c.params(json!({"priorityField": f.name})));
                    }
                    end_search(ui, search_id);
                }
            }
        })
        .response
        .labelled_by(input_label.id)
        .on_hover_text(tl!(
            "Where labels of this class compete, the feature with the higher value wins; one without a number comes last. It leaves no label out."
        ));
    ui.end_row();
    if cur.is_some() {
        let input_label = ui.label(tl!("Lowest value first"));
        let mut lowest = c.it.priority_reversed;
        let help = tl!("The lower value wins instead, as for a road class where 1 is the main road.");
        if ui.checkbox(&mut lowest, "").labelled_by(input_label.id).on_hover_text(help).changed() {
            run(app, "labels.placement", c.params(json!({"priorityReversed": lowest})));
        }
        ui.end_row();
    }
}

/// Where labels crowd: every one shown, over the others, rather than some left out; the class's
/// weight, the heavier winning where labels compete, and what ranks its own labels; its clearance,
/// the room its labels keep free of others; whether it removes duplicates, one label of a text
/// where its features lie closer than so far (#2847); callouts, which move a crowded label to a
/// free spot nearby with a line back to its feature, no longer than so far; and, for a layer with
/// points, lines or polygons, the weight of those as obstacles for labels: the layer's, whichever
/// class is shown (#3526).
fn crowding(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class) {
    use rustgis_engine::map::symbology::{
        CALLOUT_REACH, CalloutStyle, DEFAULT_LABEL_DUPLICATES, LABEL_CLEARANCE, LABEL_DUPLICATES, callout_reach, label_clearance,
        label_duplicates,
    };
    let id = l.id;
    grid(ui, "crowding", |ui| {
        let input_label = ui.label(tl!("Show all labels"));
        let mut all = c.it.show_all;
        if ui
            .checkbox(&mut all, "")
            .labelled_by(input_label.id)
            .on_hover_text(tl!("Draw every label, over the others where they crowd, rather than leaving some out."))
            .changed()
        {
            run(app, "labels.placement", c.params(json!({"showAll": all})));
        }
        ui.end_row();
        let input_label = ui.label(tl!("Weight"));
        let key = egui::Id::unique(("label_weight", l.instance_id(), c.name));
        if let Some(w) = weight_box(ui, key, &[input_label.id], c.it.weight, weight_help()) {
            run(app, "labels.placement", c.params(json!({"weight": w})));
        }
        ui.end_row();
        priority(app, ui, l, c);
        // The layer's features as obstacles (#3526, #3613, #3675), for the layers the engine takes it for, whatever
        // the class shown; 0 is none.
        if l.takes_obstacle_weight() {
            let input_label = ui.label(tl!("Labels keep off this layer: weight"));
            let key = egui::Id::unique(("label_obstacle_weight", l.instance_id()));
            if let Some(w) = weight_box(ui, key, &[input_label.id], l.labels.obstacle_weight, obstacle_help()) {
                run(app, "labels.placement", c.params(json!({"obstacleWeight": w})));
            }
            ui.end_row();
        }
        ui.label("");
        if ui.button(tl!("All weights…")).on_hover_text(tl!("Every label and obstacle weight of the map, in one window.")).clicked() {
            run(app, "ui.labelWeights", json!({}));
        }
        ui.end_row();
        let input_label = ui.label(tl!("Clearance"));
        // As the weight: scoped to its layer and class, written when let go (#2828).
        ui.push_id(("label_clearance", l.instance_id(), c.name), |ui| {
            let mut v = f64::from(c.it.clearance);
            let drag = crate::widgets::Dragged::lend(ui, egui::Id::unique(("label_clearance_drag", l.instance_id(), c.name)), &mut v);
            let r = ui
                .add(
                    egui::DragValue::new(&mut v)
                        .update_while_editing(false)
                        .range(LABEL_CLEARANCE)
                        .speed(0.1)
                        .max_decimals(1)
                        .suffix(Unit::SymbolPt.suffix()),
                )
                .labelled_by(input_label.id);
            let r = Unit::SymbolPt.hint_with(r, tl!("The room this class's labels keep free of other labels."));
            if drag.settled(ui, &r, &mut v) && label_clearance(v) != c.it.clearance {
                run(app, "labels.placement", c.params(json!({"clearance": label_clearance(v)})));
            }
        });
        ui.end_row();
        let input_label = ui.label(tl!("Remove duplicates"));
        ui.horizontal(|ui| {
            let mut on = c.it.remove_duplicates.is_some();
            let toggled = ui
                .checkbox(&mut on, "")
                .labelled_by(input_label.id)
                .on_hover_text(tl!("Draw one label of a text where features of this class with the same text lie closer than this."))
                .changed();
            if toggled {
                let within = if on { json!(DEFAULT_LABEL_DUPLICATES) } else { json!(false) };
                run(app, "labels.placement", c.params(json!({"removeDuplicates": within})));
            }
            let Some(within) = c.it.remove_duplicates else { return };
            // As the clearance: scoped to its layer and class, written when let go (#2847).
            ui.push_id(("label_duplicates", l.instance_id(), c.name), |ui| {
                let mut v = f64::from(within);
                let drag = crate::widgets::Dragged::lend(ui, egui::Id::unique(("label_duplicates_drag", l.instance_id(), c.name)), &mut v);
                let r = ui
                    .add(
                        egui::DragValue::new(&mut v)
                            .update_while_editing(false)
                            .range(LABEL_DUPLICATES)
                            .speed(1.0)
                            .max_decimals(0)
                            .prefix(format!("{} ", tl!("within")))
                            .suffix(Unit::SymbolPt.suffix()),
                    )
                    .labelled_by(input_label.id);
                let r =
                    Unit::SymbolPt.hint_with(r, tl!("How close two labels of one text may be before the one placed later is left out."));
                // An edit that ends in the frame the box changes yields to the box (#2847).
                if drag.settled(ui, &r, &mut v) && !toggled && label_duplicates(v) != within {
                    run(app, "labels.placement", c.params(json!({"removeDuplicates": label_duplicates(v)})));
                }
            });
        });
        ui.end_row();
        let input_label = ui.label(tl!("Callouts"));
        ui.horizontal(|ui| {
            let mut on = c.it.callout.is_some();
            if ui
                .checkbox(&mut on, "")
                .labelled_by(input_label.id)
                .on_hover_text(tl!(
                    "Move a label crowded off its spot to a free one nearby, with a line back to its feature. Labels along lines stay."
                ))
                .changed()
            {
                run(app, "labels.placement", c.params(json!({"callout": on})));
            }
            let Some(reach) = c.it.callout else { return };
            let mut v = f64::from(reach);
            let r = ui
                .add(
                    egui::DragValue::new(&mut v)
                        .update_while_editing(false)
                        .range(CALLOUT_REACH)
                        .speed(1.0)
                        .max_decimals(0)
                        .prefix(format!("{} ", tl!("at most")))
                        .suffix(Unit::SymbolPt.suffix()),
                )
                .labelled_by(input_label.id);
            let r = Unit::SymbolPt.hint_with(r, tl!("The longest a callout's line may be."));
            crate::ribbon::live_drag(
                app,
                ui,
                &r,
                f64::from(reach),
                v,
                |app, x| {
                    if let Some(k) = app.session.map_mut().layer_mut(id).and_then(|l| class_mut(&mut l.labels, c.name)) {
                        k.callout = callout_reach(x);
                    }
                },
                |app, x| {
                    run(app, "labels.placement", c.params(json!({"callout": x})));
                },
            );
        });
        ui.end_row();
        // How the line of a label either moves meets its name (#4825).
        let input_label = ui.label(tl!("Callout line")).id;
        let named = |s: CalloutStyle| match s {
            CalloutStyle::Simple => tl!("Simple"),
            CalloutStyle::Underline => tl!("Underline"),
        };
        ui.add_enabled_ui(c.it.callout.is_some() || c.it.repel.is_some(), |ui| {
            egui::ComboBox::from_id_salt("label_pane_line_style")
                .selected_text(named(c.it.line_style))
                .width(110.0)
                .show_ui(ui, |ui| {
                    for s in [CalloutStyle::Simple, CalloutStyle::Underline] {
                        if ui.selectable_label(s == c.it.line_style, named(s)).clicked() && s != c.it.line_style {
                            run(app, "labels.placement", c.params(json!({"lineStyle": s})));
                        }
                    }
                })
                .response
                .labelled_by(input_label)
                .on_hover_text(tl!(
                    "Simple: the line back to the feature ends by the name's letters. Underline: the name is underlined and the line ends at the underline; a name whose feature is above it keeps the simple line."
                ))
                .on_disabled_hover_text(tl!("Turn on Callouts or Move crowded labels apart first."));
        });
        ui.end_row();
    });
}

fn repel_help() -> &'static str {
    tl!(
        "Labels left out or put elsewhere for want of room are moved apart together, with those round them of classes that do the same, where that shows more of them; a line joins one moved far to its feature. It can be used with trying other places, stacking and callouts, but a label stacked or made smaller to fit stays where it is. Not for a label turned, curved or moved by hand, nor for a class that shows all labels or removes duplicates. Turning it off sets its settings back to the usual ones."
    )
}

/// The row that moves a point's or a polygon's crowded labels apart (#4528): a box, then, while it is
/// on, which way they move, the lines a name may break into and when a line joins one to its
/// feature. Its other settings, for a finer tuning, are set by command only; each change here sends
/// its own key alone, so they stay as they are.
fn repel_row(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class) {
    use rustgis_engine::map::symbology::{REPEL_BREAKS, REPEL_SEGMENT, RepelDirection};
    let mut on = c.it.repel.is_some();
    let toggled = ui.checkbox(&mut on, tl!("Move crowded labels apart")).on_hover_text(repel_help()).changed();
    if toggled {
        run(app, "labels.placement", c.params(json!({"repel": on})));
    }
    // As the smallest size's: not in the frame the box changes, when `c` is from before the command
    // and an edit that ends then yields to the box (#2847).
    let Some(r) = c.it.repel.filter(|_| !toggled) else { return };
    // Set in under the box, as the smallest size is, the settings one under another.
    ui.horizontal(|ui| {
        ui.add_space(ui.spacing().icon_width + ui.spacing().item_spacing.x);
        ui.vertical(|ui| {
            grid(ui, "repel", |ui| {
                let input_label = ui.label(tl!("Direction")).id;
                let way = |d: RepelDirection| match d {
                    RepelDirection::Both => tl!("Both ways"),
                    RepelDirection::X => tl!("Across"),
                    RepelDirection::Y => tl!("Up and down"),
                };
                egui::ComboBox::from_id_salt("label_pane_repel_direction")
                    .selected_text(way(r.direction))
                    .width(110.0)
                    .show_ui(ui, |ui| {
                        for d in [RepelDirection::Both, RepelDirection::X, RepelDirection::Y] {
                            if ui.selectable_label(d == r.direction, way(d)).clicked() && d != r.direction {
                                run(app, "labels.placement", c.params(json!({"repel": {"direction": d}})));
                            }
                        }
                    })
                    .response
                    .labelled_by(input_label);
                ui.end_row();
                let input_label = ui.label(tl!("Most lines")).id;
                let help = tl!("The most lines a crowded name may be broken into, at its spaces. 1: none is broken.");
                egui::ComboBox::from_id_salt("label_pane_repel_breaks")
                    .selected_text(r.breaks.to_string())
                    .width(110.0)
                    .show_ui(ui, |ui| {
                        let (least, most) = (*REPEL_BREAKS.start() as u8, *REPEL_BREAKS.end() as u8);
                        for n in least..=most {
                            if ui.selectable_label(n == r.breaks, n.to_string()).clicked() && n != r.breaks {
                                run(app, "labels.placement", c.params(json!({"repel": {"breaks": n}})));
                            }
                        }
                    })
                    .response
                    .labelled_by(input_label)
                    .on_hover_text(help);
                ui.end_row();
                let input_label = ui.label(tl!("Line from")).id;
                let help = tl!(
                    "A line joins a moved label to its point (a polygon's label point) when it ends farther from it than this. With Callouts on, the line is drawn from 1 point away."
                );
                // As the clearance: scoped to its layer and class, written when let go (#2828).
                let id = ("label_repel_segment", l.instance_id(), c.name);
                ui.push_id(id, |ui| {
                    let mut v = f64::from(r.min_segment);
                    let drag = crate::widgets::Dragged::lend(ui, egui::Id::unique(id).with("drag"), &mut v);
                    let number = egui::DragValue::new(&mut v).update_while_editing(false).range(REPEL_SEGMENT).speed(0.5);
                    // Shown with every decimal it has: leaving the box reads the number back as it shows it.
                    let number = number.custom_formatter(|v, _| format!("{:?}", v as f32));
                    let shown = ui.add(number.suffix(Unit::SymbolPt.suffix())).labelled_by(input_label);
                    let shown = Unit::SymbolPt.hint_with(shown, help);
                    if drag.settled(ui, &shown, &mut v) && v.is_finite() && v as f32 != r.min_segment {
                        run(app, "labels.placement", c.params(json!({"repel": {"minSegment": v}})));
                    }
                });
                ui.end_row();
            });
        });
    });
}

/// Along a line, a label every so many points, spaced out from the one at its middle; off, the one
/// at its middle.
fn repeat(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class) {
    use rustgis_engine::map::symbology::LABEL_REPEAT;
    let id = l.id;
    grid(ui, "repeat", |ui| {
        let input_label = ui.label(tl!("Repeat"));
        ui.horizontal(|ui| {
            let mut on = c.it.repeat.is_some();
            if ui.checkbox(&mut on, "").labelled_by(input_label.id).on_hover_text(tl!("A label every so far along the line.")).changed() {
                // On, every 2 inches of paper (144 points) to start with.
                let v = if on { json!(144.0) } else { json!(null) };
                run(app, "labels.placement", c.params(json!({"repeat": v})));
            }
            let Some(every) = c.it.repeat else { return };
            let mut v = f64::from(every);
            let r = ui
                .add(
                    egui::DragValue::new(&mut v)
                        .update_while_editing(false)
                        .range(LABEL_REPEAT)
                        .speed(1.0)
                        .max_decimals(1)
                        // The space stays out of the key: the whitespace hook strips it from catalog lines.
                        .prefix(format!("{} ", tl!("every")))
                        .suffix(Unit::TextPt.suffix()),
                )
                .labelled_by(input_label.id);
            crate::ribbon::live_drag(
                app,
                ui,
                &r,
                f64::from(every),
                v,
                |app, x| {
                    if let Some(k) = app.session.map_mut().layer_mut(id).and_then(|l| class_mut(&mut l.labels, c.name)) {
                        k.repeat = rustgis_engine::map::symbology::label_repeat(x);
                    }
                },
                |app, x| {
                    run(app, "labels.placement", c.params(json!({"repeat": x})));
                },
            );
        });
        ui.end_row();
    });
}

/// Along a line, how far the label sits from it (points, to the text's nearest edge), above it as
/// the text reads or below it (#1187); at 0, on the line, and which side waits for a distance.
fn line_offset(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class) {
    use rustgis_engine::map::symbology::{LABEL_OFFSET, label_line_offset};
    let id = l.id;
    let cur = c.it.line_offset;
    // The side is kept apart from the distance, so passing through 0 (dragged or typed) doesn't
    // turn a label below its line into one above it.
    let side_key = ui.make_persistent_id(("line_offset_below", id, c.name));
    if cur != 0.0 {
        ui.data_mut(|d| d.insert_temp(side_key, cur < 0.0));
    }
    let below = ui.data(|d| d.get_temp(side_key)).unwrap_or(false);
    let side = |below: bool| if below { -1.0 } else { 1.0 };
    grid(ui, "line_offset", |ui| {
        let input_label = ui.label(tl!("Distance"));
        ui.horizontal(|ui| {
            let mut v = f64::from(cur.abs());
            let r = ui
                .add(
                    egui::DragValue::new(&mut v)
                        .update_while_editing(false)
                        .range(0.0..=*LABEL_OFFSET.end())
                        .speed(0.1)
                        .suffix(Unit::TextPt.suffix()),
                )
                .labelled_by(input_label.id)
                .on_hover_text(tl!("How far the label sits from the line, to the text's nearest edge; 0 is on the line."));
            crate::ribbon::live_drag(
                app,
                ui,
                &r,
                f64::from(cur.abs()),
                v,
                |app, x| {
                    if let Some(k) = app.session.map_mut().layer_mut(id).and_then(|l| class_mut(&mut l.labels, c.name)) {
                        k.line_offset = label_line_offset(x * side(below));
                    }
                },
                |app, x| {
                    run(app, "labels.placement", c.params(json!({"lineOffset": x * side(below)})));
                },
            );
            // Which side, once it is off the line.
            ui.add_enabled_ui(cur != 0.0, |ui| {
                let mut pick = below;
                ui.radio_value(&mut pick, false, tl!("Above"));
                ui.radio_value(&mut pick, true, tl!("Below"));
                if pick != below {
                    run(app, "labels.placement", c.params(json!({"lineOffset": -cur})));
                }
            });
        });
        ui.end_row();
    });
}

/// Along a line, how far the text may run past its ends (points); off, three quarters of its text size,
/// which is what ticking the box starts from.
fn overrun_row(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class) {
    use rustgis_engine::map::symbology::{LABEL_OVERRUN, label_overrun};
    ui.vertical(|ui| {
        let mut on = c.it.overrun.is_some();
        let help = tl!("How far the text may run past each end of its line. Off: about three quarters of the text size.");
        let boxed = ui.checkbox(&mut on, tl!("Set how far past the line's ends")).on_hover_text(help);
        let toggled = boxed.changed();
        if toggled {
            let value = if on { json!(label_overrun(f64::from(c.it.size) / 1.33)) } else { Value::Null };
            run(app, "labels.placement", c.params(json!({"overrun": value})));
        }
        // As the minimum size's row: not in the frame the box changes, written when let go.
        let Some(cur) = c.it.overrun.filter(|_| !toggled) else { return };
        ui.horizontal(|ui| {
            ui.add_space(ui.spacing().icon_width + ui.spacing().item_spacing.x);
            ui.push_id(("label_overrun", l.instance_id(), c.name), |ui| {
                let mut v = f64::from(cur);
                let drag = crate::widgets::Dragged::lend(ui, egui::Id::unique(("label_overrun_drag", l.instance_id(), c.name)), &mut v);
                let r = ui
                    .add(
                        egui::DragValue::new(&mut v)
                            .update_while_editing(false)
                            .range(LABEL_OVERRUN)
                            .speed(0.5)
                            .max_decimals(1)
                            .suffix(Unit::TextPt.suffix()),
                    )
                    .labelled_by(boxed.id);
                if drag.settled(ui, &r, &mut v)
                    && let Some(o) = label_overrun(v).filter(|&o| o != cur)
                {
                    run(app, "labels.placement", c.params(json!({"overrun": o})));
                }
            });
        });
    });
}

/// How far the label moves from where its placement puts it, right and down, in points.
fn offset(app: &mut RustGisApp, ui: &mut Ui, l: &Layer, c: &Class) {
    use rustgis_engine::map::symbology::LABEL_OFFSET;
    let id = l.id;
    let cur = c.it.offset;
    grid(ui, "offset", |ui| {
        for (i, label) in [(0, "Offset right"), (1, "Offset down")] {
            let input_label = ui.label(tl!(label));
            let mut v = f64::from(cur.get(i).copied().unwrap_or(0.0));
            let r = ui
                .add(egui::DragValue::new(&mut v).update_while_editing(false).range(LABEL_OFFSET).speed(0.1).suffix(Unit::TextPt.suffix()))
                .labelled_by(input_label.id)
                .on_hover_text(tl!("A label along a line isn't moved."));
            crate::ribbon::live_drag(
                app,
                ui,
                &r,
                f64::from(cur.get(i).copied().unwrap_or(0.0)),
                v,
                |app, x| {
                    if let Some(k) = app.session.map_mut().layer_mut(id).and_then(|l| class_mut(&mut l.labels, c.name))
                        && let Some(o) = k.offset.get_mut(i)
                    {
                        *o = x.clamp(*LABEL_OFFSET.start(), *LABEL_OFFSET.end()) as f32;
                    }
                },
                |app, x| {
                    let mut o = cur.map(f64::from);
                    if let Some(slot) = o.get_mut(i) {
                        *slot = x;
                    }
                    run(app, "labels.placement", c.params(json!({"offset": o})));
                },
            );
            ui.end_row();
        }
    });
}

fn visibility(app: &mut RustGisApp, ui: &mut Ui, c: &Class) {
    grid(ui, "range", |ui| {
        for (label, cur, key) in [("Out Beyond", c.it.min_scale, "min"), ("In Beyond", c.it.max_scale, "max")] {
            let input_label = ui.label(tl!(label));
            egui::ComboBox::from_id_salt(("label_pane_scale", key))
                .selected_text(crate::ribbon::scale_label(cur))
                .width(140.0)
                .show_ui(ui, |ui| {
                    for s in std::iter::once(None).chain(crate::ribbon::SCALES.iter().map(|s| Some(*s))) {
                        if ui.selectable_label(s == cur, crate::ribbon::scale_label(s)).clicked() {
                            run(app, "labels.scaleRange", c.params(json!({key: s})));
                        }
                    }
                })
                .response
                .labelled_by(input_label.id);
            ui.end_row();
        }
        for (label, cur, key) in [("Closest", c.it.closest, "closest"), ("Farthest", c.it.farthest, "farthest")] {
            let input_label = ui.label(tl!(label));
            let imperial = app.ui.measurement_imperial;
            let text = |d: Option<f64>| d.map(|d| crate::measure_units::distance(d, imperial)).unwrap_or_else(|| tl!("<None>").to_string());
            egui::ComboBox::from_id_salt(("label_pane_distance", key))
                .selected_text(text(cur))
                .width(140.0)
                .show_ui(ui, |ui| {
                    for d in std::iter::once(None).chain(DISTANCES.iter().map(|d| Some(*d))) {
                        if ui.selectable_label(d == cur, text(d)).clicked() {
                            run(app, "labels.distanceRange", c.params(json!({key: d})));
                        }
                    }
                })
                .response
                .labelled_by(input_label.id);
            ui.end_row();
        }
    });
    let limited = [c.it.min_scale, c.it.max_scale, c.it.closest, c.it.farthest].iter().any(Option::is_some);
    if ui
        .add_enabled(limited, egui::Button::new(tl!("Clear Limits")))
        .on_hover_text(tl!("Draw labels at every scale and distance."))
        .clicked()
    {
        run(app, "labels.scaleRange", c.params(json!({"clear": true})));
    }
}

/// A label colour being dragged: it previews in the project, and when the pointer is let go
/// `finish_color_drag` puts `before` back and runs labels.style once, so a pick is one undo step
/// holding the pre-drag colour (as the Symbology pane's class colours do, #314). It is kept in
/// `RustGisApp::label_color_drag`, so other commands, autosave and a map switch treat it as they do
/// a class colour drag (#4241).
#[derive(Clone)]
pub(crate) struct ColorDrag {
    /// Project open counter (`Session::opened`), so opening another project retires the drag.
    opened: u64,
    /// Originating map (`Map::instance_id`), the one the preview is in and the one it is applied
    /// to when let go.
    map: u64,
    layer: u32,
    /// The class picked on: `None` for Default.
    class: Option<String>,
    /// Which of its colours.
    part: Part,
    /// (A halo's `None` is its automatic colour; a background's, none.)
    before: Option<Rgba>,
    color: Rgba,
    /// The window the pick is in, whose input says when it is let go (#4084).
    viewport: egui::ViewportId,
}

impl ColorDrag {
    /// Sets `to` on the class picked in the originating map of `project`.
    fn set_in(&self, project: &mut rustgis_engine::Project, to: Option<Rgba>) -> bool {
        let Some(k) = project
            .maps
            .iter_mut()
            .find(|m| m.instance_id() == self.map)
            .and_then(|m| m.layer_mut(self.layer))
            .and_then(|l| class_mut(&mut l.labels, self.class.as_deref()))
        else {
            return false;
        };
        set_picked(k, self.part, to);
        true
    }

    fn is_for(&self, app: &RustGisApp, layer: u32, class: Option<&str>, part: Part) -> bool {
        self.opened == app.session.opened
            && self.map == app.session.map().instance_id()
            && self.layer == layer
            && self.class.as_deref() == class
            && self.part == part
    }
}

impl crate::panes::LabelDrag for ColorDrag {
    fn opened(&self) -> u64 {
        self.opened
    }

    fn map(&self) -> u64 {
        self.map
    }

    fn restore(&self, project: &mut rustgis_engine::Project) -> bool {
        self.set_in(project, self.before)
    }

    fn preview(&self, project: &mut rustgis_engine::Project) -> bool {
        self.set_in(project, Some(self.color))
    }

    fn baseline_kept(&self, session: &rustgis_engine::Session) -> bool {
        let class = self.class.as_deref();
        session
            .map()
            .layer(self.layer)
            .and_then(|l| class.map_or(Some(&l.labels.default), |n| l.labels.class(n)))
            .map(|k| picked(k, self.part))
            == Some(self.before)
    }
}

/// Which of a label class's colours a pick changes.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Text,
    Halo,
    /// Its background's fill and outline.
    Fill,
    Outline,
}

/// The colour a pick changes on a class: the text's, the halo's own (`None`: automatic), or its
/// background's (`None`: none, or no background).
fn picked(k: &LabelClass, part: Part) -> Option<Rgba> {
    match part {
        Part::Text => Some(k.color),
        Part::Halo => k.halo_color,
        Part::Fill => k.background.as_ref().and_then(|b| b.fill),
        Part::Outline => k.background.as_ref().and_then(|b| b.stroke),
    }
}

fn set_picked(k: &mut LabelClass, part: Part, c: Option<Rgba>) {
    match (part, c) {
        (Part::Text, Some(c)) => k.color = c,
        (Part::Text, None) => {}
        (Part::Halo, c) => k.halo_color = c,
        (Part::Fill, c) => {
            if let Some(b) = &mut k.background {
                b.fill = c;
            }
        }
        (Part::Outline, c) => {
            if let Some(b) = &mut k.background {
                b.stroke = c;
            }
        }
    }
}

/// Previews a colour pick on its layer's class (`None`: Default) until `finish_color_drag` commits
/// the completed gesture.
pub(crate) fn color_drag(app: &mut RustGisApp, ui: &Ui, l: &Layer, class: Option<&str>, color: Rgba) {
    pick_drag(app, ui, l, class, Part::Text, color);
}

fn pick_drag(app: &mut RustGisApp, ui: &Ui, l: &Layer, class: Option<&str>, part: Part, color: Rgba) {
    let mut pending = app.label_color_drag.take();
    // One left pending on another map, layer, class or colour (the selection changed mid-pick, from
    // the Assistant or a shortcut) is finished first rather than dropped with its preview in place.
    if let Some(other) = pending.take_if(|d| !d.is_for(app, l.id, class, part)) {
        apply_color_drag(app, other);
    }
    let Some(now) = class.map_or(Some(&l.labels.default), |n| l.labels.class(n)).map(|k| picked(k, part)) else {
        app.label_color_drag = pending;
        return;
    };
    // The colour before the first frame of this pick, kept while it goes on.
    let before = pending.map_or(now, |d| d.before);
    let drag = ColorDrag {
        opened: app.session.opened,
        map: app.session.map().instance_id(),
        layer: l.id,
        class: class.map(String::from),
        part,
        before,
        color,
        viewport: ui.ctx().viewport_id(),
    };
    if let Some(k) = app.session.map_mut().layer_mut(l.id).and_then(|l| class_mut(&mut l.labels, class)) {
        set_picked(k, part, Some(color));
    }
    app.label_color_drag = Some(drag);
    app.session.revision = app.session.revision.wrapping_add(1);
}

/// Ends a colour pick once the pointer is let go. Called after the panes (from `panes::finish_drags`,
/// in the main window and in a pane's system window), so it still ends if the pane closes
/// meanwhile. A change made with no pointer down (typed in the
/// picker's hex field, or with the keyboard) ends on the frame it is made: each is its own undo
/// step, and none is lost, as in the Symbology pane's class colours.
pub(crate) fn finish_color_drag(app: &mut RustGisApp, ui: &Ui) {
    let Some(viewport) = app.label_color_drag.as_ref().map(|d| d.viewport) else { return };
    if crate::widgets::drag_held(app, ui.ctx(), viewport) {
        return;
    }
    let Some(drag) = app.label_color_drag.take() else {
        return;
    };
    apply_color_drag(app, drag);
}

/// Puts the pre-pick colour back in the map the pick began in and, if that project and map are
/// still the active ones, runs the pick's labels.style: one undo step. Otherwise the preview is
/// only retired there, and the map now active is left alone.
fn apply_color_drag(app: &mut RustGisApp, drag: ColorDrag) {
    let still_active = app.session.opened == drag.opened && app.session.map().instance_id() == drag.map;
    let found = crate::panes::restore_label_drag(&mut app.session, &drag);
    if !still_active {
        app.session.revision = app.session.revision.wrapping_add(1);
        return;
    }
    // A layer or class removed mid-pick took its preview with it: there is nothing to restore or
    // style.
    if !found {
        return;
    }
    if drag.before != Some(drag.color) {
        // On the layer the pick was made on, as the active one: the command reaches it by id
        // (a name two layers share would reach the first), and a recorded step names it, as
        // for the pane's other commands. The selection, if it moved mid-pick, is put back (as
        // `Session::run` does to check a named layer's conditions).
        let selected = app.session.active_layer.replace(drag.layer);
        let hex = drag.color.hex();
        let change = match drag.part {
            Part::Text => json!({"color": hex}),
            Part::Halo => json!({"haloColor": hex}),
            Part::Fill => json!({"background": {"fill": hex}}),
            Part::Outline => json!({"background": {"stroke": hex}}),
        };
        run(app, "labels.style", named(change, "class", drag.class.as_deref()));
        app.session.active_layer = selected;
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::{NodeT, Queryable};
    use rustgis_engine::map::{LabelRepel, Rgba};
    use serde_json::json;

    use crate::{RightPane, RustGisApp};

    fn layer_id(app: &RustGisApp, name: &str) -> u32 {
        app.session.map().layers.iter().find(|l| l.name == name).unwrap().id
    }

    /// What the pane and the Unique Values box keep for a layer (the class chosen, a search, the
    /// typed expression) is found again when its map moves among the maps; another map's layer of the
    /// same id is another key (#2959).
    #[test]
    fn a_layers_state_follows_its_map_when_the_map_moves() {
        let mut app = with_cities();
        let id = layer_id(&app, "Cities");
        let first = app.session.map().name.clone();
        let key = |app: &RustGisApp| super::layer_key(app, app.session.map().layer(id).unwrap());
        let before = key(&app);
        app.run("map.new", json!({"name": "Second"})).unwrap();
        app.run("map.activate", json!({"name": first})).unwrap();
        app.run("map.move", json!({"name": first, "to": 1})).unwrap();
        assert_eq!(app.session.project.active_map, 1, "the map in view moved to the end");
        assert_eq!(key(&app), before, "the same map, moved");
        let original = app.session.map().instance_id();
        app.run("map.duplicate", json!({"name": first})).unwrap();
        // The copy is named "<map> copy", which the key tells apart anyway: it is the identity that
        // `map.duplicate` renews, and the key is built from it.
        assert_ne!(app.session.map().instance_id(), original, "a copy keeps the layer ids and is another map");
    }

    fn with_cities() -> RustGisApp {
        // Keep the font picker ready before the harness checks its role or settles the layout.
        super::families::installed();
        let mut app = RustGisApp::with_sample();
        let id = layer_id(&app, "Cities");
        app.session.run("layer.select", &json!({"layer": id})).unwrap();
        app
    }

    fn harness(app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
        // The pane's fonts (its semibold heading) are installed on the first frame, as the app does.
        let mut fonts = false;
        egui_kittest::Harness::builder().with_size(egui::vec2(360.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                super::show(app, ui, &crate::theme::Tokens::light());
                super::finish_color_drag(app, ui);
            },
            app,
        )
    }

    /// Opens the pane's tab for `topic` (#858).
    fn open_tab(h: &mut egui_kittest::Harness<'static, RustGisApp>, topic: &str) {
        h.get_by_role_and_label(egui::accesskit::Role::Button, topic).click();
        h.run();
    }

    /// Inputs remain reachable by their purpose, independently of the selected value (#790), each
    /// in its topic's tab (#858).
    #[test]
    fn inputs_are_reachable_by_their_row_labels() {
        use egui::accesskit::Role;
        let mut h = harness(with_cities());
        h.run();
        for (tab, inputs) in [
            ("Content", &["Class", "Field"][..]),
            ("Symbol", &["Font", "Class"]),
            ("Range", &["Out Beyond", "In Beyond", "Closest", "Farthest"]),
        ] {
            open_tab(&mut h, tab);
            for label in inputs {
                assert!(h.query_by_role_and_label(Role::ComboBox, label).is_some(), "missing input: {label}");
            }
        }
        assert!(h.query_by_role_and_label(Role::ComboBox, "Font").is_none(), "one tab at a time");
        open_tab(&mut h, "Symbol");
        assert!(h.query_by_role_and_label(Role::SpinButton, "Size").is_some());
        open_tab(&mut h, "Content");
        h.get_by_role_and_label(Role::ComboBox, "Field").click();
        h.run();
        h.get_by_label("pop_max").click();
        h.run();
        assert_eq!(h.state().session.map().layer_by_name("Cities").unwrap().labels.default.field, "pop_max");
        assert!(h.query_by_label("+ New expression").is_some(), "the SQL query is beside the field");
    }

    #[test]
    fn the_halos_colour_and_width_and_the_letter_spacing_are_set_in_the_pane() {
        use egui::accesskit::Role;
        let mut h = harness(with_cities());
        h.run();
        open_tab(&mut h, "Symbol");
        assert!(h.query_by_role_and_label(Role::SpinButton, "Letter spacing").is_some());
        assert!(h.query_by_role_and_label(Role::SpinButton, "Halo width").is_none(), "thin: no width to set");
        let class = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            let c = &h.state().session.map().layer_by_name("Cities").unwrap().labels.default;
            (c.halo_color, c.halo_width)
        };
        assert_eq!(class(&h), (None, None));
        // Off Automatic: the colour it had, now its own; off Thin: a width of its own.
        h.get_by_label("Automatic").click();
        h.run();
        h.get_by_label("Thin").click();
        h.run();
        assert_eq!(class(&h), (Some(Rgba::new(255, 255, 255, 225)), Some(1.0)));
        assert!(h.query_by_role_and_label(Role::SpinButton, "Halo width").is_some());
        h.get_by_label("Thin").click();
        h.run();
        assert_eq!(class(&h).1, None);
        // Without a halo, neither row.
        h.get_by_label("Halo").click();
        h.run();
        assert!(h.query_by_label("Automatic").is_none() && h.query_by_label("Thin").is_none());
    }

    /// Wrapping in the Symbol tab (the character typed and set once the field is left, a length,
    /// the lines' alignment), and in the Position tab a line's repeat, shown for a placement along
    /// lines only.
    #[test]
    fn wrapping_and_the_repeat_along_lines_are_set_in_the_pane() {
        use egui::accesskit::Role;
        use rustgis_engine::map::layout::TextAlign;
        super::families::installed();
        let mut app = RustGisApp::with_sample();
        let id = layer_id(&app, "Rivers");
        app.session.run("layer.select", &json!({"layer": id})).unwrap();
        let mut h = harness(app);
        h.run();
        let class = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer(id).unwrap().labels.default.clone();
        open_tab(&mut h, "Symbol");
        assert!(h.query_by_role_and_label(Role::SpinButton, "Wrap length").is_some());
        h.get_by_role_and_label(Role::TextInput, "Wrap at").focus();
        h.run();
        h.get_by_role_and_label(Role::TextInput, "Wrap at").type_text("/");
        h.run();
        assert_eq!(class(&h).wrap_char, None, "not while typing");
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(class(&h).wrap_char.as_deref(), Some("/"));
        h.get_by_label("Center").click();
        h.run();
        assert_eq!(class(&h).line_align, TextAlign::Center);
        // Repeat: only for a placement along lines.
        open_tab(&mut h, "Position");
        h.state_mut().session.run("labels.placement", &json!({"layer": id, "position": "above"})).unwrap();
        h.run();
        assert!(h.query_by_label("Repeat").is_none(), "not off the line");
        h.state_mut().session.run("labels.placement", &json!({"layer": id, "position": "parallel"})).unwrap();
        h.run();
        h.get_by_role_and_label(Role::CheckBox, "Repeat").click();
        h.run();
        assert_eq!(class(&h).repeat, Some(144.0));
        assert!(h.query_by_role_and_label(Role::SpinButton, "Repeat").is_some(), "its distance to set");
        h.get_by_role_and_label(Role::CheckBox, "Repeat").click();
        h.run();
        assert_eq!(class(&h).repeat, None);
    }

    /// A point layer's labels can try the other places round their points (#1011); a line or
    /// polygon layer's have no such box.
    #[test]
    fn other_positions_are_set_in_the_pane_for_points() {
        use egui::accesskit::Role;
        const BOX: &str = "Try other places round the point";
        let mut h = harness(with_cities());
        h.run();
        open_tab(&mut h, "Position");
        let on = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.state().session.map().layer_by_name("Cities").unwrap().labels.default.other_positions
        };
        assert!(!on(&h));
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        assert!(on(&h));
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        assert!(!on(&h));
        let rivers = layer_id(h.state(), "Rivers");
        h.state_mut().session.run("layer.select", &json!({"layer": rivers})).unwrap();
        h.run();
        assert!(h.query_by_role_and_label(Role::CheckBox, BOX).is_none(), "not for lines");
        let countries = layer_id(h.state(), "Countries");
        h.state_mut().session.run("layer.select", &json!({"layer": countries})).unwrap();
        h.run();
        assert!(h.query_by_role_and_label(Role::CheckBox, BOX).is_none(), "not for polygons");
    }

    /// A point or polygon layer's labels can go on two lines where they don't fit on one (#3779,
    /// #3849): one undo step, for the class chosen, kept and said while it shows all labels, and no
    /// such box for lines.
    #[test]
    fn stack_is_set_in_the_pane_for_points_and_polygons() {
        use egui::accesskit::{Role, Toggled};
        const BOX: &str = "Stack the text on two lines when it doesn't fit";
        let mut app = with_cities();
        app.run("labels.class.add", json!({"name": "Named"})).unwrap();
        let mut h = harness(app);
        h.run();
        open_tab(&mut h, "Position");
        let on = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer_by_name("Cities").unwrap().labels.default.stack;
        let ticked = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.get_by_role_and_label(Role::CheckBox, BOX).accesskit_node().toggled() == Some(Toggled::True)
        };
        assert!(!on(&h) && !ticked(&h));
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        assert!(on(&h) && ticked(&h));
        h.state_mut().session.run("edit.undo", &json!({})).unwrap();
        h.run();
        assert!(!on(&h) && !ticked(&h));
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        assert!(!on(&h));
        let cities = layer_id(h.state(), "Cities");
        // Square to a line or along a guide, a label that finds none still stacks: the box stays.
        for change in
            [json!({"position": "perpendicular", "to": {"layer": "Rivers"}}), json!({"position": "auto", "guide": {"layer": "Rivers"}})]
        {
            let mut p = change.clone();
            p["layer"] = json!(cities);
            h.state_mut().session.run("labels.placement", &p).unwrap();
            h.run();
            h.get_by_role_and_label(Role::CheckBox, BOX).click();
            h.run();
            assert!(on(&h), "{change}");
            h.get_by_role_and_label(Role::CheckBox, BOX).click();
            h.run();
            assert!(!on(&h), "{change}");
        }
        h.state_mut().session.run("labels.placement", &json!({"layer": cities, "guide": null})).unwrap();
        // Showing all labels, it does nothing, and is kept for when they aren't.
        h.state_mut().session.run("labels.placement", &json!({"layer": cities, "showAll": true})).unwrap();
        h.run();
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        assert!(on(&h));
        assert!(h.state().session.notices.iter().any(|n| n.text.contains("stacking is set, but it does nothing")));
        // The class chosen, not the Default.
        pick_class(&mut h, "Default", "Named");
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        assert!(labels(h.state()).class("Named").unwrap().stack);
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        assert!(!labels(h.state()).class("Named").unwrap().stack);
        assert!(on(&h), "the Default's is its own");
        let rivers = layer_id(h.state(), "Rivers");
        h.state_mut().session.run("layer.select", &json!({"layer": rivers})).unwrap();
        h.run();
        assert!(h.query_by_role_and_label(Role::CheckBox, BOX).is_none(), "not for lines");
        let countries = layer_id(h.state(), "Countries");
        h.state_mut().session.run("layer.select", &json!({"layer": countries})).unwrap();
        h.run();
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        assert!(h.state().session.map().layer_by_name("Countries").unwrap().labels.default.stack);
        h.state_mut().session.run("labels.placement", &json!({"layer": countries, "position": "curved"})).unwrap();
        h.run();
        assert!(ticked(&h), "curved, it stacks where its course doesn't fit");
    }

    /// A point's or a polygon's label can shrink where it fits nowhere (#3898): a box that sets the
    /// class's minimum at 6 pt, a size beside it while it is on, per class, not for lines.
    #[test]
    fn min_size_is_set_in_the_pane_for_points_and_polygons() {
        use egui::accesskit::Role;
        const BOX: &str = "Make the label smaller when it doesn't fit";
        let mut app = with_cities();
        app.run("labels.class.add", json!({"name": "Named"})).unwrap();
        let mut h = harness(app);
        h.run();
        open_tab(&mut h, "Position");
        let least =
            |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer_by_name("Cities").unwrap().labels.default.min_size;
        assert_eq!(least(&h), None);
        assert!(h.query_by_role_and_label(Role::SpinButton, BOX).is_none(), "no size while off");
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        assert_eq!(least(&h), Some(6.0));
        h.get_by_role_and_label(Role::SpinButton, BOX).focus();
        h.run();
        h.get_by_role_and_label(Role::SpinButton, BOX).type_text("8");
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(least(&h), Some(8.0));
        h.state_mut().session.run("edit.undo", &json!({})).unwrap();
        h.run();
        assert_eq!(least(&h), Some(6.0));
        // Dragged right over several frames, then let go: more, in one step.
        let steps = h.state().session.undo_depth();
        let at = h.get_by_role_and_label(Role::SpinButton, BOX).rect().center();
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        h.event(egui::Event::PointerMoved(at));
        h.step();
        h.event(button(at, true));
        h.step();
        for i in 1..=10 {
            h.event(egui::Event::PointerMoved(at + egui::vec2(4.0 * i as f32, 0.0)));
            h.step();
        }
        h.event(button(at + egui::vec2(40.0, 0.0), false));
        h.step();
        h.run();
        assert!(least(&h).is_some_and(|s| s > 6.0), "dragged further: {:?}", least(&h));
        assert_eq!(h.state().session.undo_depth(), steps + 1, "a drag is one step");
        h.state_mut().session.run("edit.undo", &json!({})).unwrap();
        h.run();
        assert_eq!(least(&h), Some(6.0));
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        assert_eq!(least(&h), None, "unticked: off");
        assert!(h.query_by_role_and_label(Role::SpinButton, BOX).is_none());
        // Showing all labels, it does nothing, and is kept for when they aren't.
        let cities = layer_id(h.state(), "Cities");
        h.state_mut().session.run("labels.placement", &json!({"layer": cities, "showAll": true})).unwrap();
        h.run();
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        assert_eq!(least(&h), Some(6.0));
        assert!(h.state().session.notices.iter().any(|n| n.text.contains("minSize kept, but it does nothing")));
        h.state_mut().session.run("labels.placement", &json!({"layer": cities, "showAll": false})).unwrap();
        h.run();
        assert_eq!(least(&h), Some(6.0), "kept for when the class stops showing all");
        // The class chosen, not the Default.
        pick_class(&mut h, "Default", "Named");
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        assert_eq!(labels(h.state()).class("Named").unwrap().min_size, Some(6.0));
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        assert_eq!(labels(h.state()).class("Named").unwrap().min_size, None);
        assert_eq!(least(&h), Some(6.0), "the Default's is its own");
        let rivers = layer_id(h.state(), "Rivers");
        h.state_mut().session.run("layer.select", &json!({"layer": rivers})).unwrap();
        h.run();
        assert!(h.query_by_role_and_label(Role::CheckBox, BOX).is_none(), "not for lines");
        let countries = layer_id(h.state(), "Countries");
        h.state_mut().session.run("layer.select", &json!({"layer": countries})).unwrap();
        h.run();
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        assert_eq!(h.state().session.map().layer_by_name("Countries").unwrap().labels.default.min_size, Some(6.0));
        h.state_mut().session.run("labels.placement", &json!({"layer": countries, "position": "curved"})).unwrap();
        h.run();
        assert!(h.query_by_role_and_label(Role::CheckBox, BOX).is_some(), "curved, the row stays");
    }

    /// Unticked while a typed size is still being edited (#3898): the click that ends the edit leaves
    /// the minimum off, not back on at the typed size.
    #[test]
    fn unticking_min_size_mid_edit_leaves_it_off() {
        use egui::accesskit::Role;
        const BOX: &str = "Make the label smaller when it doesn't fit";
        let mut h = harness(with_cities());
        h.run();
        let cities = layer_id(h.state(), "Cities");
        h.state_mut().session.run("layer.select", &json!({"layer": cities})).unwrap();
        h.state_mut().session.run("labels.placement", &json!({"layer": cities, "minSize": 6})).unwrap();
        h.run();
        open_tab(&mut h, "Position");
        h.get_by_role_and_label(Role::SpinButton, BOX).focus();
        h.run();
        h.get_by_role_and_label(Role::SpinButton, BOX).type_text("9");
        h.run();
        // The box pressed and let go in one frame: the edit ends in the frame the box changes.
        let at = h.get_by_role_and_label(Role::CheckBox, BOX).rect().center();
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        h.event(egui::Event::PointerMoved(at));
        h.step();
        h.event(button(true));
        h.event(button(false));
        h.step();
        h.run();
        let least = h.state().session.map().layer_by_name("Cities").unwrap().labels.default.min_size;
        assert_eq!(least, None, "unticked: off");
    }

    /// A polygon layer's labels can try other places inside their polygons (#3268): the box is
    /// there but for a curved label or one along a guide, it undoes, and hiding it keeps what it was
    /// set to.
    #[test]
    fn other_positions_are_set_in_the_pane_for_polygons() {
        use egui::accesskit::Role;
        const BOX: &str = "Try other places inside and around the polygon";
        let mut h = harness(with_cities());
        h.run();
        let countries = layer_id(h.state(), "Countries");
        h.state_mut().session.run("layer.select", &json!({"layer": countries})).unwrap();
        h.run();
        open_tab(&mut h, "Position");
        let on = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.state().session.map().layer_by_name("Countries").unwrap().labels.default.other_positions
        };
        assert!(!on(&h));
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        assert!(on(&h));
        h.state_mut().session.run("edit.undo", &json!({})).unwrap();
        h.run();
        assert!(!on(&h));
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        for change in [json!({"position": "curved"}), json!({"position": "auto", "guide": {"layer": "Rivers"}})] {
            let mut p = change.clone();
            p["layer"] = json!(countries);
            h.state_mut().session.run("labels.placement", &p).unwrap();
            h.run();
            assert!(h.query_by_role_and_label(Role::CheckBox, BOX).is_none(), "{change}");
            assert!(on(&h), "hidden, it's kept");
        }
        h.state_mut().session.run("labels.placement", &json!({"layer": countries, "guide": null})).unwrap();
        h.run();
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        assert!(!on(&h));
        let cities = layer_id(h.state(), "Cities");
        h.state_mut().session.run("layer.select", &json!({"layer": cities})).unwrap();
        h.run();
        assert!(h.query_by_role_and_label(Role::CheckBox, BOX).is_none(), "not for points");
    }

    /// A point's label placed square to a line (#2263) is chosen in the pane, starting on a line
    /// layer of the map, and shows as chosen however it was set.
    #[test]
    fn perpendicular_placement_is_chosen_and_shown_in_the_pane() {
        use egui::accesskit::{Role, Toggled};
        use rustgis_engine::map::LabelPlacement;
        let mut h = harness(with_cities());
        h.run();
        open_tab(&mut h, "Position");
        let chosen = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.get_by_role_and_label(Role::Button, "Perpendicular").accesskit_node().toggled() == Some(Toggled::True)
        };
        assert!(!chosen(&h));
        assert!(h.query_by_role_and_label(Role::ComboBox, "Line layer").is_none(), "no layer to choose before it is chosen");
        h.get_by_role_and_label(Role::Button, "Perpendicular").click();
        h.run();
        let labels =
            |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer_by_name("Cities").unwrap().labels.default.clone();
        assert_eq!(labels(&h).placement, LabelPlacement::Perpendicular);
        assert!(labels(&h).square_to.is_some());
        assert!(chosen(&h));
        // Set by a command, as a project or the Assistant sets it: shown chosen, with its layer.
        h.state_mut().session.run("labels.placement", &json!({"position": "auto"})).unwrap();
        h.run();
        assert!(!chosen(&h));
        h.state_mut().session.run("labels.placement", &json!({"position": "perpendicular", "to": {"layer": "Rivers"}})).unwrap();
        h.run();
        assert!(chosen(&h));
        assert!(h.query_by_role_and_label(Role::ComboBox, "Line layer").is_some());
    }

    /// A line layer's labels sit a distance from the line (#1187): the row is there for a placement
    /// along the line, the side waits for a distance, and Below puts the label under the line.
    #[test]
    fn a_distance_from_the_line_is_set_in_the_pane() {
        use egui::accesskit::Role;
        let mut h = harness(with_cities());
        h.run();
        let rivers = layer_id(h.state(), "Rivers");
        h.state_mut().session.run("layer.select", &json!({"layer": rivers})).unwrap();
        h.state_mut().session.run("labels.placement", &json!({"layer": rivers, "position": "center"})).unwrap();
        h.run();
        open_tab(&mut h, "Position");
        let offset =
            |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer_by_name("Rivers").unwrap().labels.default.line_offset;
        assert!(h.query_by_role_and_label(Role::SpinButton, "Distance").is_none(), "not off the line");
        h.state_mut().session.run("labels.placement", &json!({"layer": rivers, "position": "parallel"})).unwrap();
        h.run();
        assert!(h.query_by_role_and_label(Role::SpinButton, "Distance").is_some());
        assert!(h.get_by_role_and_label(Role::RadioButton, "Below").accesskit_node().is_disabled(), "on the line, no side");
        h.state_mut().session.run("labels.placement", &json!({"layer": rivers, "lineOffset": 3})).unwrap();
        h.run();
        h.get_by_role_and_label(Role::RadioButton, "Below").click();
        h.run();
        assert_eq!(offset(&h), -3.0);
        h.get_by_role_and_label(Role::RadioButton, "Above").click();
        h.run();
        assert_eq!(offset(&h), 3.0);
        // Below, back on the line, then off it again: still below.
        h.get_by_role_and_label(Role::RadioButton, "Below").click();
        h.run();
        h.state_mut().session.run("labels.placement", &json!({"layer": rivers, "lineOffset": 0})).unwrap();
        h.run();
        assert!(h.get_by_role_and_label(Role::RadioButton, "Below").accesskit_node().is_disabled(), "on the line");
        h.get_by_role_and_label(Role::SpinButton, "Distance").focus();
        h.run();
        h.get_by_role_and_label(Role::SpinButton, "Distance").type_text("2");
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(offset(&h), -2.0, "the side waits for a distance");
    }

    /// The overrun's box sets the class's text size, and takes it away again.
    #[test]
    fn a_line_label_overrun_is_set_in_position() {
        use egui::accesskit::Role;
        let mut h = harness(with_cities());
        h.run();
        let rivers = layer_id(h.state(), "Rivers");
        h.state_mut().session.run("layer.select", &json!({"layer": rivers})).unwrap();
        h.state_mut().session.run("labels.placement", &json!({"layer": rivers, "position": "parallel"})).unwrap();
        h.run();
        open_tab(&mut h, "Position");
        let class = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            let c = &h.state().session.map().layer_by_name("Rivers").unwrap().labels.default;
            (c.overrun, c.size)
        };
        h.get_by_role_and_label(Role::CheckBox, "Set how far past the line's ends").click();
        h.run();
        let (overrun, size) = class(&h);
        // Drawn as unset is: the text's size in pixels, without the points' 1.33.
        assert_eq!(overrun, Some((f64::from(size) / 1.33) as f32));
        h.get_by_role_and_label(Role::CheckBox, "Set how far past the line's ends").click();
        h.run();
        assert_eq!(class(&h).0, None);
    }

    /// A label class's priority field (#4826) is chosen in Position from the numeric fields, with the
    /// order's check box once there is one; one a command set by an expression, or on a field since
    /// gone, shows as it is.
    #[test]
    fn a_label_priority_is_set_in_the_pane() {
        use egui::accesskit::Role;
        let mut h = harness(with_cities());
        h.run();
        open_tab(&mut h, "Position");
        let class = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            let c = &h.state().session.map().layer_by_name("Cities").unwrap().labels.default;
            (c.priority.clone(), c.priority_reversed)
        };
        let shown = |h: &egui_kittest::Harness<'_, RustGisApp>| h.get_by_role_and_label(Role::ComboBox, "Priority field").value();
        assert_eq!(shown(&h).as_deref(), Some("<None>"));
        assert!(h.query_by_label("Lowest value first").is_none(), "nothing to turn round");
        h.get_by_role_and_label(Role::ComboBox, "Priority field").click();
        h.run();
        assert!(h.query_by_label("adm0name").is_none(), "a text field isn't offered");
        h.get_by_label("pop_max").click();
        h.run();
        assert_eq!(class(&h), (Some("\"pop_max\"".into()), false));
        assert_eq!(shown(&h).as_deref(), Some("pop_max"));
        h.get_by_role_and_label(Role::CheckBox, "Lowest value first").click();
        h.run();
        assert_eq!(class(&h), (Some("\"pop_max\"".into()), true));
        let id = layer_id(h.state(), "Cities");
        h.state_mut().session.run("labels.placement", &json!({"layer": id, "priorityField": "pop_max / 2"})).unwrap();
        h.run();
        assert_eq!(shown(&h).as_deref(), Some("pop_max / 2"));
        h.state_mut().session.map_mut().layer_mut(id).unwrap().labels.default.priority = Some("\"gone\"".into());
        h.run();
        assert_eq!(shown(&h).as_deref(), Some("\"gone\" (not in the layer)"));
        h.get_by_role_and_label(Role::ComboBox, "Priority field").click();
        h.run();
        h.get_by_label("<None>").click();
        h.run();
        assert_eq!(class(&h), (None, false));
    }

    /// A label class's weight (#2803) is shown and set in Position, beside Show all labels.
    #[test]
    fn a_label_weight_is_set_in_the_pane() {
        use egui::accesskit::Role;
        let mut h = harness(with_cities());
        h.run();
        let cities = layer_id(h.state(), "Cities");
        h.state_mut().session.run("layer.select", &json!({"layer": cities})).unwrap();
        h.state_mut().session.run("labels.placement", &json!({"layer": cities, "weight": 7})).unwrap();
        h.run();
        open_tab(&mut h, "Position");
        let weight =
            |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer_by_name("Cities").unwrap().labels.default.weight;
        let shown = h.get_by_role_and_label(Role::SpinButton, "Weight").accesskit_node().numeric_value();
        assert_eq!(shown, Some(7.0), "the class's weight");
        h.get_by_role_and_label(Role::SpinButton, "Weight").focus();
        h.run();
        h.get_by_role_and_label(Role::SpinButton, "Weight").type_text("9");
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(weight(&h), 9);
        // Dragged slowly left over several frames, then let go: two less, in one step.
        h.state_mut().session.run("labels.placement", &json!({"layer": cities, "weight": 5})).unwrap();
        h.run();
        let steps = h.state().session.undo_depth();
        let at = h.get_by_role_and_label(Role::SpinButton, "Weight").rect().center();
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        h.event(egui::Event::PointerMoved(at));
        h.step();
        h.event(button(at, true));
        h.step();
        for i in 1..=10 {
            h.event(egui::Event::PointerMoved(at - egui::vec2(4.0 * i as f32, 0.0)));
            h.step();
        }
        h.event(button(at - egui::vec2(40.0, 0.0), false));
        h.step();
        h.run();
        assert_eq!(weight(&h), 3, "each frame's part of the drag counts");
        assert_eq!(h.state().session.undo_depth(), steps + 1, "a drag is one step");
        // Another layer chosen mid-drag: the drag is dropped, neither layer's weight changed and
        // nothing to undo.
        let rivers = layer_id(h.state(), "Rivers");
        let weights = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            let m = h.state().session.map();
            (m.layer(cities).unwrap().labels.default.weight, m.layer(rivers).unwrap().labels.default.weight)
        };
        let steps = h.state().session.undo_depth();
        h.event(egui::Event::PointerMoved(at));
        h.step();
        h.event(button(at, true));
        h.step();
        for i in 1..=5 {
            h.event(egui::Event::PointerMoved(at + egui::vec2(8.0 * i as f32, 0.0)));
            h.step();
        }
        h.state_mut().session.run("layer.select", &json!({"layer": rivers})).unwrap();
        for i in 6..=10 {
            h.event(egui::Event::PointerMoved(at + egui::vec2(8.0 * i as f32, 0.0)));
            h.step();
        }
        h.event(button(at + egui::vec2(80.0, 0.0), false));
        h.step();
        h.run();
        assert_eq!(weights(&h), (3, 5), "nothing moved on either layer");
        assert_eq!(h.state().session.undo_depth(), steps, "nothing to undo");
    }

    #[test]
    fn all_weights_opens_the_label_weights_window() {
        let mut h = harness(with_cities());
        h.run();
        open_tab(&mut h, "Position");
        assert!(!h.state().ui.label_weights);
        h.get_by_label("All weights…").click();
        h.run();
        assert!(h.state().ui.label_weights);
    }

    /// A layer's obstacle weight (#3526, #3613, #3675) is shown and set in Position, under
    /// Weight: typed, a fraction rounded.
    #[test]
    fn an_obstacle_weight_is_set_in_the_pane() {
        use egui::accesskit::Role;
        const LABEL: &str = "Labels keep off this layer: weight";
        let mut h = harness(with_cities());
        h.run();
        let cities = layer_id(h.state(), "Cities");
        h.state_mut().session.run("layer.select", &json!({"layer": cities})).unwrap();
        h.state_mut().session.run("labels.placement", &json!({"layer": cities, "obstacleWeight": 4})).unwrap();
        h.run();
        open_tab(&mut h, "Position");
        let weight =
            |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer_by_name("Cities").unwrap().labels.obstacle_weight;
        assert_eq!(h.get_by_role_and_label(Role::SpinButton, LABEL).accesskit_node().numeric_value(), Some(4.0), "the layer's weight");
        let steps = h.state().session.undo_depth();
        h.get_by_role_and_label(Role::SpinButton, LABEL).focus();
        h.run();
        h.get_by_role_and_label(Role::SpinButton, LABEL).type_text("7.6");
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(weight(&h), 8, "a fraction rounded");
        assert_eq!(h.state().session.undo_depth(), steps + 1, "one step");
        // The class's own weight is left alone.
        let class_weight = h.state().session.map().layer_by_name("Cities").unwrap().labels.default.weight;
        assert_eq!(class_weight, rustgis_engine::map::symbology::DEFAULT_LABEL_WEIGHT);
        // A layer of lines takes it too.
        let rivers = layer_id(h.state(), "Rivers");
        h.state_mut().session.run("layer.select", &json!({"layer": rivers})).unwrap();
        h.run();
        assert!(h.query_by_role_and_label(Role::SpinButton, LABEL).is_some(), "a row for lines");
        // And a layer of polygons.
        let countries = layer_id(h.state(), "Countries");
        h.state_mut().session.run("layer.select", &json!({"layer": countries})).unwrap();
        h.run();
        assert!(h.query_by_role_and_label(Role::SpinButton, LABEL).is_some(), "a row for polygons");
        // Not for a graphics layer, or a cluster or heat map layer: the engine takes the weight of
        // neither.
        h.state_mut().session.run("layer.select", &json!({"layer": cities})).unwrap();
        h.state_mut().session.map_mut().layer_mut(cities).unwrap().aggregation =
            Some(rustgis_engine::map::effects::Aggregation::bins(true, 20.0));
        h.run();
        assert!(h.query_by_role_and_label(Role::SpinButton, LABEL).is_none(), "no row for a cluster layer");
        h.state_mut().session.map_mut().layer_mut(cities).unwrap().aggregation = None;
        h.state_mut().session.map_mut().layer_mut(cities).unwrap().graphics = true;
        h.run();
        assert!(h.query_by_role_and_label(Role::SpinButton, LABEL).is_none(), "no row for a graphics layer");
        h.state_mut().session.map_mut().layer_mut(cities).unwrap().graphics = false;
        h.run();
        assert!(h.query_by_role_and_label(Role::SpinButton, LABEL).is_some(), "the row is back for points");
    }

    /// A label class's clearance (#2828) is shown and set in Position, under Weight: typed, a
    /// fraction kept; dragged, one step when let go; another layer chosen mid-drag, nothing.
    #[test]
    fn a_label_clearance_is_set_in_the_pane() {
        use egui::accesskit::Role;
        let mut h = harness(with_cities());
        h.run();
        let cities = layer_id(h.state(), "Cities");
        h.state_mut().session.run("layer.select", &json!({"layer": cities})).unwrap();
        h.state_mut().session.run("labels.placement", &json!({"layer": cities, "clearance": 7})).unwrap();
        h.run();
        open_tab(&mut h, "Position");
        let clearance =
            |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer_by_name("Cities").unwrap().labels.default.clearance;
        let shown = h.get_by_role_and_label(Role::SpinButton, "Clearance").accesskit_node().numeric_value();
        assert_eq!(shown, Some(7.0), "the class's clearance");
        h.get_by_role_and_label(Role::SpinButton, "Clearance").focus();
        h.run();
        h.get_by_role_and_label(Role::SpinButton, "Clearance").type_text("9.5");
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(clearance(&h), 9.5);
        // Dragged slowly left over several frames, then let go: four less, in one step.
        h.state_mut().session.run("labels.placement", &json!({"layer": cities, "clearance": 7})).unwrap();
        h.run();
        let steps = h.state().session.undo_depth();
        let at = h.get_by_role_and_label(Role::SpinButton, "Clearance").rect().center();
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        h.event(egui::Event::PointerMoved(at));
        h.step();
        h.event(button(at, true));
        h.step();
        for i in 1..=10 {
            h.event(egui::Event::PointerMoved(at - egui::vec2(4.0 * i as f32, 0.0)));
            h.step();
        }
        h.event(button(at - egui::vec2(40.0, 0.0), false));
        h.step();
        h.run();
        // (A few points of the first move start the drag, so not quite four.)
        assert!((2.5..4.0).contains(&clearance(&h)), "each frame's part of the drag counts: {}", clearance(&h));
        assert_eq!(h.state().session.undo_depth(), steps + 1, "a drag is one step");
        // Another layer chosen mid-drag: the drag is dropped, neither layer's clearance changed
        // and nothing to undo.
        let rivers = layer_id(h.state(), "Rivers");
        let before = clearance(&h);
        let steps = h.state().session.undo_depth();
        h.event(egui::Event::PointerMoved(at));
        h.step();
        h.event(button(at, true));
        h.step();
        for i in 1..=5 {
            h.event(egui::Event::PointerMoved(at + egui::vec2(8.0 * i as f32, 0.0)));
            h.step();
        }
        h.state_mut().session.run("layer.select", &json!({"layer": rivers})).unwrap();
        for i in 6..=10 {
            h.event(egui::Event::PointerMoved(at + egui::vec2(8.0 * i as f32, 0.0)));
            h.step();
        }
        h.event(button(at + egui::vec2(80.0, 0.0), false));
        h.step();
        h.run();
        let m = h.state().session.map();
        assert_eq!((m.layer(cities).unwrap().labels.default.clearance, m.layer(rivers).unwrap().labels.default.clearance), (before, 2.0));
        assert_eq!(h.state().session.undo_depth(), steps, "nothing to undo");
    }

    /// A label class removes its duplicates from Position, under Clearance (#2847): ticked, within
    /// 200 points; a distance typed, or dragged and let go in one step; unticked, off again.
    #[test]
    fn duplicate_labels_are_removed_from_the_pane() {
        use egui::accesskit::Role;
        let mut h = harness(with_cities());
        h.run();
        let cities = layer_id(h.state(), "Cities");
        h.state_mut().session.run("layer.select", &json!({"layer": cities})).unwrap();
        h.run();
        open_tab(&mut h, "Position");
        let within = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.state().session.map().layer_by_name("Cities").unwrap().labels.default.remove_duplicates
        };
        assert_eq!(within(&h), None);
        assert!(h.query_by_role_and_label(Role::SpinButton, "Remove duplicates").is_none(), "no distance while off");
        h.get_by_role_and_label(Role::CheckBox, "Remove duplicates").click();
        h.run();
        assert_eq!(within(&h), Some(200.0), "ticked: within 200 points");
        h.get_by_role_and_label(Role::SpinButton, "Remove duplicates").focus();
        h.run();
        h.get_by_role_and_label(Role::SpinButton, "Remove duplicates").type_text("350");
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(within(&h), Some(350.0));
        // Dragged right over several frames, then let go: more, in one step.
        let steps = h.state().session.undo_depth();
        let at = h.get_by_role_and_label(Role::SpinButton, "Remove duplicates").rect().center();
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        h.event(egui::Event::PointerMoved(at));
        h.step();
        h.event(button(at, true));
        h.step();
        for i in 1..=10 {
            h.event(egui::Event::PointerMoved(at + egui::vec2(4.0 * i as f32, 0.0)));
            h.step();
        }
        h.event(button(at + egui::vec2(40.0, 0.0), false));
        h.step();
        h.run();
        assert!(within(&h).is_some_and(|d| d > 350.0), "dragged further: {:?}", within(&h));
        assert_eq!(h.state().session.undo_depth(), steps + 1, "a drag is one step");
        h.get_by_role_and_label(Role::CheckBox, "Remove duplicates").click();
        h.run();
        assert_eq!(within(&h), None, "unticked: off");
    }

    /// Unticked while a typed distance is still being edited (#2847): the click that ends the edit
    /// leaves removal off, not back on at the typed distance.
    #[test]
    fn unticking_remove_duplicates_mid_edit_leaves_it_off() {
        use egui::accesskit::Role;
        let mut h = harness(with_cities());
        h.run();
        let cities = layer_id(h.state(), "Cities");
        h.state_mut().session.run("layer.select", &json!({"layer": cities})).unwrap();
        h.state_mut().session.run("labels.placement", &json!({"layer": cities, "removeDuplicates": 200})).unwrap();
        h.run();
        open_tab(&mut h, "Position");
        h.get_by_role_and_label(Role::SpinButton, "Remove duplicates").focus();
        h.run();
        h.get_by_role_and_label(Role::SpinButton, "Remove duplicates").type_text("350");
        h.run();
        // The box pressed and let go in one frame: the edit ends in the frame the box changes.
        let at = h.get_by_role_and_label(Role::CheckBox, "Remove duplicates").rect().center();
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        h.event(egui::Event::PointerMoved(at));
        h.step();
        h.event(button(true));
        h.event(button(false));
        h.step();
        h.run();
        let within = h.state().session.map().layer_by_name("Cities").unwrap().labels.default.remove_duplicates;
        assert_eq!(within, None, "unticked: off");
    }

    const REPEL: &str = "Move crowded labels apart";

    /// Types `text` into the number named `name`.
    fn type_number(h: &mut egui_kittest::Harness<'static, RustGisApp>, name: &str, text: &str) {
        use egui::accesskit::Role;
        h.get_by_role_and_label(Role::SpinButton, name).focus();
        h.run();
        h.get_by_role_and_label(Role::SpinButton, name).type_text(text);
        h.key_press(egui::Key::Enter);
        h.run();
    }

    /// Picks `choice` in the list named `name`.
    fn pick(h: &mut egui_kittest::Harness<'static, RustGisApp>, name: &str, choice: &str) {
        use egui::accesskit::Role;
        h.get_by_role_and_label(Role::ComboBox, name).click();
        h.run();
        h.get_by_role_and_label(Role::Button, choice).click();
        h.run();
    }

    /// Selects the layer `name`.
    fn select(h: &mut egui_kittest::Harness<'static, RustGisApp>, name: &str) {
        let id = layer_id(h.state(), name);
        h.state_mut().session.run("layer.select", &json!({"layer": id})).unwrap();
        h.run();
    }

    /// The Default class's repel on the layer `name`.
    fn repel_of(h: &egui_kittest::Harness<'_, RustGisApp>, name: &str) -> Option<LabelRepel> {
        h.state().session.map().layer_by_name(name).unwrap().labels.default.repel
    }

    /// How the line of a moved label meets its name is chosen while Callouts or repel is on (#4825).
    #[test]
    fn the_callout_line_is_chosen_where_a_line_is_drawn() {
        use egui::accesskit::Role;
        use rustgis_engine::map::symbology::CalloutStyle;
        let mut h = harness(with_cities());
        h.run();
        open_tab(&mut h, "Position");
        let off = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.get_by_role_and_label(Role::ComboBox, "Callout line").accesskit_node().is_disabled()
        };
        let style =
            |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer_by_name("Cities").unwrap().labels.default.line_style;
        assert!(off(&h), "neither draws a line");
        for on in ["Callouts", REPEL] {
            h.get_by_role_and_label(Role::CheckBox, on).click();
            h.run();
            assert!(!off(&h), "{on}");
            let steps = h.state().session.undo_depth();
            for (name, want) in [("Underline", CalloutStyle::Underline), ("Simple", CalloutStyle::Simple)] {
                pick(&mut h, "Callout line", name);
                assert_eq!(style(&h), want, "{on}");
            }
            assert_eq!(h.state().session.undo_depth(), steps + 2, "a step each");
            h.get_by_role_and_label(Role::CheckBox, on).click();
            h.run();
            assert!(off(&h), "{on} off again");
        }
    }

    /// Repel is turned on and off in the pane, and each of its settings there changes only itself, in
    /// one undo step (#4528).
    #[test]
    fn repel_and_its_settings_are_set_in_the_pane() {
        use egui::accesskit::Role;
        use rustgis_engine::map::symbology::RepelDirection;
        let mut h = harness(with_cities());
        h.run();
        open_tab(&mut h, "Position");
        assert_eq!(repel_of(&h, "Cities"), None);
        assert!(h.query_by_role_and_label(Role::SpinButton, "Line from").is_none(), "none while off");
        for name in ["Direction", "Most lines"] {
            assert!(h.query_by_role_and_label(Role::ComboBox, name).is_none(), "{name}: none while off");
        }
        h.get_by_role_and_label(Role::CheckBox, REPEL).click();
        h.run();
        let mut want = LabelRepel::default();
        assert_eq!(repel_of(&h, "Cities"), Some(want), "on, at the defaults");
        // The four set by command only: the pane's changes leave them.
        let by_command = json!({"boxPadding": 9, "pointPadding": 5, "maxOverlaps": 20, "maxIterations": 700});
        h.state_mut().session.run("labels.placement", &json!({"layer": "Cities", "repel": by_command})).unwrap();
        h.run();
        (want.box_padding, want.point_padding, want.max_overlaps, want.max_iterations) = (9.0, 5.0, Some(20), 700);
        assert_eq!(repel_of(&h, "Cities"), Some(want));
        // Each in turn: the ones before it keep what they were set to.
        let steps = h.state().session.undo_depth();
        pick(&mut h, "Direction", "Up and down");
        want.direction = RepelDirection::Y;
        assert_eq!(repel_of(&h, "Cities"), Some(want));
        pick(&mut h, "Most lines", "2");
        want.breaks = 2;
        assert_eq!(repel_of(&h, "Cities"), Some(want));
        type_number(&mut h, "Line from", "30");
        want.min_segment = 30.0;
        assert_eq!(repel_of(&h, "Cities"), Some(want));
        assert_eq!(h.state().session.undo_depth(), steps + 3, "one step each");
        // Past its range, a number is kept within it, and nothing is refused.
        type_number(&mut h, "Line from", "900");
        want.min_segment = 500.0;
        assert_eq!(repel_of(&h, "Cities"), Some(want));
        assert!(h.state().session.notices.iter().all(|n| !n.text.contains("repel")), "{:?}", h.state().session.notices);
        h.state_mut().session.run("edit.undo", &json!({})).unwrap();
        h.run();
        want.min_segment = 30.0;
        assert_eq!(repel_of(&h, "Cities"), Some(want));
        // Left as it was, a number writes nothing, whatever its decimals.
        for least in [5.333333, 4.26] {
            h.state_mut().session.run("labels.placement", &json!({"layer": "Cities", "repel": {"minSegment": least}})).unwrap();
            h.run();
            want.min_segment = least as f32;
            let steps = h.state().session.undo_depth();
            h.get_by_role_and_label(Role::SpinButton, "Line from").focus();
            h.run();
            h.key_press(egui::Key::Tab);
            h.run();
            assert_eq!((repel_of(&h, "Cities"), h.state().session.undo_depth()), (Some(want), steps), "{least}");
        }
        // Typed rounded, it is changed.
        let steps = h.state().session.undo_depth();
        type_number(&mut h, "Line from", "4.3");
        want.min_segment = 4.3;
        assert_eq!((repel_of(&h, "Cities"), h.state().session.undo_depth()), (Some(want), steps + 1));
        h.get_by_role_and_label(Role::CheckBox, REPEL).click();
        h.run();
        assert_eq!(repel_of(&h, "Cities"), None, "unticked: off");
        h.state_mut().session.run("edit.undo", &json!({})).unwrap();
        h.run();
        assert_eq!(repel_of(&h, "Cities"), Some(want), "undone, with its settings");
    }

    /// A number of repel's dragged over several frames is one undo step (#4528).
    #[test]
    fn dragging_a_repel_setting_is_one_step() {
        use egui::accesskit::Role;
        let mut h = harness(with_cities());
        h.run();
        open_tab(&mut h, "Position");
        h.get_by_role_and_label(Role::CheckBox, REPEL).click();
        h.run();
        let steps = h.state().session.undo_depth();
        let at = h.get_by_role_and_label(Role::SpinButton, "Line from").rect().center();
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        h.event(egui::Event::PointerMoved(at));
        h.step();
        h.event(button(at, true));
        h.step();
        for i in 1..=10 {
            h.event(egui::Event::PointerMoved(at + egui::vec2(4.0 * i as f32, 0.0)));
            h.step();
        }
        assert_eq!(repel_of(&h, "Cities"), Some(LabelRepel::default()), "nothing is written until it is let go");
        h.event(button(at + egui::vec2(40.0, 0.0), false));
        h.step();
        h.run();
        let r = repel_of(&h, "Cities").unwrap();
        assert!(r.min_segment > 4.0, "dragged further: {r:?}");
        assert_eq!(r, LabelRepel { min_segment: r.min_segment, ..LabelRepel::default() }, "and nothing else");
        assert_eq!(h.state().session.undo_depth(), steps + 1);
    }

    /// Repel's rows are for points and polygons, edit the class chosen, and are kept while they do
    /// nothing, which is said (#4528).
    #[test]
    fn the_repel_rows_follow_the_layer_and_the_class() {
        use egui::accesskit::Role;
        let mut app = with_cities();
        app.run("labels.class.add", json!({"name": "Named"})).unwrap();
        let mut h = harness(app);
        h.run();
        open_tab(&mut h, "Position");
        pick_class(&mut h, "Default", "Named");
        h.get_by_role_and_label(Role::CheckBox, REPEL).click();
        h.run();
        type_number(&mut h, "Line from", "12");
        let named = |h: &egui_kittest::Harness<'static, RustGisApp>| labels(h.state()).class("Named").unwrap().repel;
        assert_eq!(named(&h), Some(LabelRepel { min_segment: 12.0, ..LabelRepel::default() }));
        assert_eq!(repel_of(&h, "Cities"), None, "the Default's is its own");
        // Typed but not entered as the class goes away (the pane shows Default), then as another layer
        // is shown: neither takes it.
        for text in ["77", "88"] {
            h.get_by_role_and_label(Role::SpinButton, "Line from").focus();
            h.run();
            h.get_by_role_and_label(Role::SpinButton, "Line from").type_text(text);
            h.run();
            let cities = layer_id(h.state(), "Cities");
            let countries = layer_id(h.state(), "Countries");
            for id in [cities, countries] {
                h.state_mut().session.run("labels.placement", &json!({"layer": id, "class": "Default", "repel": true})).unwrap();
            }
            if text == "77" {
                let cities = layer_id(h.state(), "Cities");
                h.state_mut().session.run("labels.class.remove", &json!({"layer": cities, "class": "Named"})).unwrap();
            } else {
                select(&mut h, "Countries");
            }
            h.run();
            assert_eq!(repel_of(&h, "Cities"), Some(LabelRepel::default()), "{text}");
            assert_eq!(repel_of(&h, "Countries"), Some(LabelRepel::default()), "{text}");
        }
        // A polygon's, curved too, and nothing on a line layer.
        const HEADING: &str = "When a label doesn't fit";
        assert!(h.query_by_label(HEADING).is_some());
        let countries = layer_id(h.state(), "Countries");
        for position in ["curved", "auto"] {
            h.state_mut().session.run("labels.placement", &json!({"layer": countries, "position": position})).unwrap();
            h.run();
            assert!(h.query_by_label(HEADING).is_some(), "{position}");
            assert!(h.query_by_role_and_label(Role::CheckBox, REPEL).is_some(), "{position}");
        }
        // Other places move a polygon's name that fits too, so they stand above the heading.
        let top = |text: &str| h.get_by_label(text).rect().top();
        assert!(top("Try other places inside and around the polygon") < top(HEADING));
        assert!(top(HEADING) < top("Stack the text on two lines when it doesn't fit"));
        h.get_by_role_and_label(Role::CheckBox, REPEL).click();
        h.run();
        assert_eq!(repel_of(&h, "Countries"), None);
        select(&mut h, "Rivers");
        assert!(h.query_by_role_and_label(Role::CheckBox, REPEL).is_none(), "not for lines");
        assert!(h.query_by_label(HEADING).is_none());
        assert!(h.query_by_role_and_label(Role::SpinButton, "Line from").is_none());
        // Set where it does nothing: kept, and said.
        for (key, on) in [("showAll", json!(true)), ("removeDuplicates", json!(100))] {
            let countries = layer_id(h.state(), "Countries");
            h.state_mut().session.run("labels.placement", &json!({"layer": countries, (key): on})).unwrap();
            select(&mut h, "Countries");
            h.state_mut().session.notices.clear();
            h.get_by_role_and_label(Role::CheckBox, REPEL).click();
            h.run();
            assert_eq!(repel_of(&h, "Countries"), Some(LabelRepel::default()), "{key}");
            assert!(h.state().session.notices.iter().any(|n| n.text.contains("repel kept, but it does nothing")), "{key}");
            h.get_by_role_and_label(Role::CheckBox, REPEL).click();
            h.run();
            h.state_mut().session.run("labels.placement", &json!({"layer": countries, (key): false})).unwrap();
            h.run();
        }
    }

    /// Unticked while its number is still being typed (#4528): the click that ends the edit leaves
    /// repel off, not back on with that number.
    #[test]
    fn unticking_repel_mid_edit_leaves_it_off() {
        use egui::accesskit::Role;
        let mut h = harness(with_cities());
        h.run();
        open_tab(&mut h, "Position");
        h.get_by_role_and_label(Role::CheckBox, REPEL).click();
        h.run();
        h.get_by_role_and_label(Role::SpinButton, "Line from").focus();
        h.run();
        h.get_by_role_and_label(Role::SpinButton, "Line from").type_text("9");
        h.run();
        // The box pressed and let go in one frame: the edit ends in the frame the box changes.
        let at = h.get_by_role_and_label(Role::CheckBox, REPEL).rect().center();
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        h.event(egui::Event::PointerMoved(at));
        h.step();
        h.event(button(true));
        h.event(button(false));
        h.step();
        h.run();
        assert_eq!(repel_of(&h, "Cities"), None, "unticked: off");
    }

    /// Sliding when dragged is offered for labels along lines only, off at first; its box moves no label.
    #[test]
    fn sliding_when_moved_is_set_in_position() {
        use egui::accesskit::Role;
        const BOX: &str = "Slide along the line when moved";
        let mut h = harness(with_cities());
        h.run();
        let rivers = layer_id(h.state(), "Rivers");
        let run = |h: &mut egui_kittest::Harness<'_, RustGisApp>, id: &str, p: serde_json::Value| {
            h.state_mut().session.run(id, &p).unwrap();
            h.run();
        };
        run(&mut h, "layer.select", json!({"layer": rivers}));
        run(&mut h, "labels.placement", json!({"layer": rivers, "position": "above"}));
        open_tab(&mut h, "Position");
        assert!(h.query_by_role_and_label(Role::CheckBox, BOX).is_none());
        run(&mut h, "labels.move", json!({"layer": rivers, "row": 0, "to": [10, 20]}));
        let class = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().session.map().layer(rivers).unwrap().labels.default.clone();
        let moved = class(&h).moved;
        assert_eq!(moved.len(), 1);
        for position in ["parallel", "curved"] {
            run(&mut h, "labels.placement", json!({"layer": rivers, "position": position}));
            for slide in [true, false] {
                h.get_by_role_and_label(Role::CheckBox, BOX).click();
                h.run();
                assert_eq!((class(&h).slide, &class(&h).moved), (slide, &moved), "{position}");
            }
        }
    }

    /// A task with the box's step in it runs to its end, in an older version too, which leaves `slide` out, and
    /// changes only that: a class placed otherwise since stays so (#6326 review).
    #[test]
    fn a_task_recorded_with_the_sliding_box_changes_only_the_setting() {
        use egui::accesskit::Role;
        let mut app = with_cities();
        let rivers = layer_id(&app, "Rivers");
        app.session.run("layer.select", &json!({"layer": rivers})).unwrap();
        app.session.run("labels.class.add", &json!({"layer": rivers, "name": "Big"})).unwrap();
        app.session.run("labels.placement", &json!({"layer": rivers, "position": "parallel"})).unwrap();
        app.session.run("labels.placement", &json!({"layer": rivers, "class": "Big", "position": "curved"})).unwrap();
        app.ws.recording = Some(Vec::new());
        let mut h = harness(app);
        h.run();
        let mut chosen = "Default";
        for (class, on) in [("Default", true), ("Big", true), ("Big", false), ("Big", true)] {
            if chosen != class {
                pick_class(&mut h, chosen, class);
                chosen = class;
            }
            open_tab(&mut h, "Position");
            h.get_by_role_and_label(Role::CheckBox, "Slide along the line when moved").click();
            h.run();
            let step = h.state().ws.recording.as_ref().unwrap().last().unwrap().clone();
            assert_eq!((step.command.as_str(), &step.params["slide"]), ("labels.class.update", &json!(on)));
            assert_eq!(step.params.get("position"), None, "{}", step.params);
        }
        // A regular step after them.
        open_tab(&mut h, "Symbol");
        h.get_by_label("Bold").click();
        h.run();
        let app = h.state_mut();
        let steps = app.ws.recording.take().unwrap();
        app.session.run("task.new", &json!({"name": "Sliding", "steps": steps})).unwrap();
        // Since then the classes are placed the other way round, and slide no more.
        for (class, position) in [("Default", "curved"), ("Big", "parallel")] {
            app.session.run("labels.placement", &json!({"layer": rivers, "class": class, "position": position})).unwrap();
            app.session.run("labels.class.update", &json!({"layer": rivers, "class": class, "slide": false})).unwrap();
        }
        let path = std::env::temp_dir().join(format!("rustgis-slide-task-{}.rgis", std::process::id()));
        app.session.run("project.saveAs", &json!({"path": path})).unwrap();
        let mut saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(!saved["requires"].to_string().contains("label-along-line"), "{}", saved["requires"]);
        for older in [false, true] {
            if older {
                // As an older version has it: with no `slide` in a step.
                let mut left_out = 0;
                for step in saved["tasks"][0]["steps"].as_array_mut().unwrap() {
                    left_out += usize::from(step["params"].as_object_mut().unwrap().remove("slide").is_some());
                }
                assert_eq!(left_out, 4);
            }
            std::fs::write(&path, saved.to_string()).unwrap();
            let mut s = rustgis_engine::Session::new(rustgis_engine::Project::default());
            s.run("project.open", &json!({"path": path})).unwrap();
            std::fs::remove_file(&path).unwrap();
            s.run("labels.style", &json!({"layer": "Rivers", "class": "Big", "bold": false})).unwrap();
            s.run("task.run", &json!({"task": "Sliding"})).unwrap();
            let labels = &s.map().layer_by_name("Rivers").unwrap().labels;
            assert!(labels.class("Big").unwrap().bold, "the step after the box's was run");
            let classes = ["Default", "Big"].map(|c| labels.class(c).unwrap()).map(|c| (c.placement.code(), c.slide));
            assert_eq!(classes, [("curved", !older), ("parallel", !older)]);
        }
    }

    /// A line layer's labels can try other places along the line (#1187): the box is there for a
    /// placement along the line without a repeat, and hiding it leaves what it was set to.
    #[test]
    fn other_positions_are_set_in_the_pane_along_lines() {
        use egui::accesskit::Role;
        const BOX: &str = "Try other places along the line";
        let mut h = harness(with_cities());
        h.run();
        let rivers = layer_id(h.state(), "Rivers");
        h.state_mut().session.run("layer.select", &json!({"layer": rivers})).unwrap();
        h.run();
        open_tab(&mut h, "Position");
        let on = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.state().session.map().layer_by_name("Rivers").unwrap().labels.default.other_positions
        };
        assert!(h.query_by_role_and_label(Role::CheckBox, BOX).is_none(), "not off the line");
        for position in ["parallel", "curved"] {
            h.state_mut().session.run("labels.placement", &json!({"layer": rivers, "position": position})).unwrap();
            h.run();
            assert!(h.query_by_role_and_label(Role::CheckBox, BOX).is_some(), "{position}");
        }
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        assert!(on(&h));
        h.state_mut().session.run("labels.placement", &json!({"layer": rivers, "repeat": 144})).unwrap();
        h.run();
        assert!(h.query_by_role_and_label(Role::CheckBox, BOX).is_none(), "not with a repeat");
        assert!(on(&h), "hidden, it's kept");
        h.state_mut().session.run("labels.placement", &json!({"layer": rivers, "repeat": null})).unwrap();
        h.run();
        h.get_by_role_and_label(Role::CheckBox, BOX).click();
        h.run();
        assert!(!on(&h));
        let countries = layer_id(h.state(), "Countries");
        h.state_mut().session.run("layer.select", &json!({"layer": countries})).unwrap();
        h.run();
        assert!(h.query_by_role_and_label(Role::CheckBox, BOX).is_none(), "not for polygons");
    }

    /// The box along the line sets the class chosen, not Default (#1187).
    #[test]
    fn other_positions_along_lines_set_the_chosen_class() {
        let mut app = with_cities();
        let rivers = layer_id(&app, "Rivers");
        app.session.run("layer.select", &json!({"layer": rivers})).unwrap();
        app.run("labels.class.add", json!({"name": "Named"})).unwrap();
        app.run("labels.placement", json!({"class": "Named", "position": "curved"})).unwrap();
        let mut h = harness(app);
        h.run();
        pick_class(&mut h, "Default", "Named");
        open_tab(&mut h, "Position");
        h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Try other places along the line").click();
        h.run();
        let l = labels(h.state());
        assert!(l.class("Named").unwrap().other_positions);
        assert!(!l.default.other_positions);
    }

    #[test]
    fn the_background_and_the_offset_are_set_in_the_pane() {
        use egui::accesskit::Role;
        let mut h = harness(with_cities());
        h.run();
        open_tab(&mut h, "Symbol");
        let background = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.state().session.map().layer_by_name("Cities").unwrap().labels.default.background.clone()
        };
        assert_eq!(background(&h), None);
        assert!(h.query_by_role_and_label(Role::SpinButton, "Padding across").is_none(), "no background: no rows");
        h.get_by_label("Background").click();
        h.run();
        assert_eq!(background(&h), Some(rustgis_engine::map::LabelBackground::default()));
        for row in ["Outline width", "Padding across", "Padding up and down", "Corner radius"] {
            assert!(h.query_by_role_and_label(Role::SpinButton, row).is_some(), "{row}");
        }
        // A colour picked for its fill is one labels.style, the pre-pick colour undone to.
        let app = h.state_mut();
        let layer = app.session.map().layer_by_name("Cities").unwrap().id;
        let pick = super::ColorDrag {
            opened: app.session.opened,
            map: app.session.map().instance_id(),
            layer,
            class: None,
            part: super::Part::Fill,
            before: Some(Rgba::rgb(255, 255, 255)),
            color: Rgba::rgb(1, 2, 3),
            viewport: egui::ViewportId::ROOT,
        };
        super::apply_color_drag(app, pick);
        assert_eq!(background(&h).and_then(|b| b.fill), Some(Rgba::rgb(1, 2, 3)));
        h.state_mut().session.run("edit.undo", &json!({})).unwrap();
        assert_eq!(background(&h).and_then(|b| b.fill), Some(Rgba::rgb(255, 255, 255)));
        h.run();
        h.get_by_label("Background").click();
        h.run();
        assert_eq!(background(&h), None);
        assert!(h.query_by_role_and_label(Role::SpinButton, "Corner radius").is_none());
        open_tab(&mut h, "Position");
        assert!(h.query_by_role_and_label(Role::SpinButton, "Offset right").is_some());
        assert!(h.query_by_role_and_label(Role::SpinButton, "Offset down").is_some());
    }

    #[test]
    fn the_pane_command_needs_a_feature_layer() {
        let mut app = RustGisApp::with_sample();
        app.session.active_layer = None;
        assert!(app.run("ui.pane.labeling", json!(null)).is_err(), "no layer selected");
        let raster = app.session.map().layers.iter().find(|l| l.is_raster()).map(|l| l.id);
        let cities = layer_id(&app, "Cities");
        if let Some(raster) = raster {
            app.session.run("layer.select", &json!({"layer": raster})).unwrap();
            assert!(app.run("ui.pane.labeling", json!(null)).is_err(), "a raster has no labels");
            // Refused for a raster given, the selection stays as it was.
            app.session.run("layer.select", &json!({"layer": cities})).unwrap();
            assert!(app.run("ui.pane.labeling", json!({"layer": raster})).is_err());
            assert_eq!(app.session.active_layer, Some(cities), "a refusal doesn't select the raster");
        }
        app.session.run("layer.select", &json!({"layer": cities})).unwrap();
        assert!(app.run("ui.pane.labeling", json!({"layer": "No Such Layer"})).is_err());
        assert_eq!(app.session.active_layer, Some(cities), "nor an unknown layer");
        app.session.active_layer = None;
        app.run("ui.pane.labeling", json!({"layer": cities})).unwrap();
        assert_eq!(app.session.active_layer, Some(cities), "the layer given is selected");
        assert_eq!(app.ui.right, Some(RightPane::Labeling));
        app.run("ui.pane.labeling", json!({"close": true})).unwrap();
        assert!(!app.ui.right_open.contains(&RightPane::Labeling));
    }

    #[test]
    fn the_pane_runs_the_label_commands_on_the_selected_layer() {
        let app = with_cities();
        let before = app.session.map().layer(app.session.active_layer.unwrap()).unwrap().labels.clone();
        let mut h = harness(app);
        h.run();
        h.get_by_label("Label features in this layer").click();
        h.run();
        open_tab(&mut h, "Position");
        h.get_by_label("Below Right").click();
        h.run();
        open_tab(&mut h, "Symbol");
        h.get_by_label("Bold").click();
        h.run();
        let app = h.state();
        let l = app.session.map().layer(app.session.active_layer.unwrap()).unwrap();
        assert_ne!(l.labels.enabled, before.enabled, "the checkbox toggles labels");
        assert_eq!(l.labels.default.placement, rustgis_engine::map::LabelPlacement::BelowRight);
        assert_ne!(l.labels.default.bold, before.default.bold, "bold toggles");
        // Each change is its own command, so each undoes on its own.
        let app = h.state_mut();
        app.run("edit.undo", json!(null)).unwrap();
        let l = app.session.map().layer(app.session.active_layer.unwrap()).unwrap();
        assert_eq!(l.labels.default.bold, before.default.bold, "undo takes back the last change only");
        assert_eq!(l.labels.default.placement, rustgis_engine::map::LabelPlacement::BelowRight);
    }

    /// Record Task names the layer in a step made from the pane, as it does for the ribbon, so the
    /// step replays on that layer by name (#617 review).
    #[test]
    fn a_step_recorded_from_the_pane_names_the_layer() {
        let mut app = with_cities();
        app.ws.recording = Some(Vec::new());
        let mut h = harness(app);
        h.run();
        open_tab(&mut h, "Position");
        h.get_by_label("Below Right").click();
        h.run();
        open_tab(&mut h, "Symbol");
        h.get_by_label("Bold").click();
        h.run();
        let steps = h.state().ws.recording.clone().unwrap();
        let recorded: Vec<(&str, Option<&serde_json::Value>)> = steps.iter().map(|s| (s.command.as_str(), s.params.get("layer"))).collect();
        assert_eq!(
            recorded,
            [("labels.placement", Some(&json!("Cities"))), ("labels.style", Some(&json!("Cities")))],
            "each step names the layer, not its id"
        );
    }

    /// A pick left pending on one layer when the selection moves to another mid-pick (the
    /// Assistant, a shortcut) is finished as its own step, not left as an unrecorded preview.
    #[test]
    fn a_pick_pending_on_another_layer_is_finished_first() {
        let mut app = with_cities();
        app.ws.recording = Some(Vec::new());
        let cities = app.session.active_layer.unwrap();
        let countries = layer_id(&app, "Countries");
        let color = |app: &RustGisApp, id| app.session.map().layer(id).unwrap().labels.default.color;
        let (cities_before, countries_before) = (color(&app, cities), color(&app, countries));
        let steps = app.session.undo_depth();
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            |ui, (app, pick): &mut (RustGisApp, Option<Rgba>)| {
                if let Some(c) = pick.take() {
                    let l = app.session.map().layer(app.session.active_layer.unwrap()).unwrap().clone();
                    super::color_drag(app, ui, &l, None, c);
                }
                super::finish_color_drag(app, ui);
            },
            (app, None),
        );
        let button = |pressed| egui::Event::PointerButton {
            pos: egui::pos2(4.0, 4.0),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let (red, blue) = (Rgba::new(200, 10, 10, 255), Rgba::new(10, 10, 200, 255));
        h.event(button(true));
        h.step();
        h.state_mut().1 = Some(red);
        h.step();
        // The pointer still down, the selection moves and the picker reports a colour for it.
        h.state_mut().0.session.run("layer.select", &json!({"layer": countries})).unwrap();
        h.state_mut().1 = Some(blue);
        h.step();
        let app = &h.state().0;
        assert_eq!(color(app, cities), red, "the first pick is kept on its layer");
        assert_eq!(app.session.undo_depth(), steps + 1, "and run as a step of its own");
        assert_eq!(color(app, countries), blue, "the new pick previews");
        assert_eq!(app.session.active_layer, Some(countries), "the selection stays where it moved");
        h.event(button(false));
        h.step();
        let app = &mut h.state_mut().0;
        assert_eq!(app.session.undo_depth(), steps + 2);
        // Both steps name their layer, the first one too, though it was no longer selected.
        let steps_recorded: Vec<_> =
            app.ws.recording.iter().flatten().map(|s| (s.command.clone(), s.params.get("layer").cloned())).collect();
        assert_eq!(
            steps_recorded,
            [("labels.style".to_string(), Some(json!("Cities"))), ("labels.style".to_string(), Some(json!("Countries")))]
        );
        app.run("edit.undo", json!(null)).unwrap();
        assert_eq!(color(app, countries), countries_before);
        app.run("edit.undo", json!(null)).unwrap();
        assert_eq!(color(app, cities), cities_before, "each pick undoes on its own");
    }

    #[test]
    fn a_colour_pick_is_one_undo_step() {
        let app = with_cities();
        let id = app.session.active_layer.unwrap();
        let before = app.session.map().layer(id).unwrap().labels.default.color;
        let steps = app.session.undo_depth();
        // The picker's colour each frame, if it reports one, as `text_symbol` hands it on.
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            |ui, (app, pick): &mut (RustGisApp, Option<Rgba>)| {
                if let Some(c) = pick.take() {
                    let l = app.session.map().layer(app.session.active_layer.unwrap()).unwrap().clone();
                    super::color_drag(app, ui, &l, None, c);
                }
                super::finish_color_drag(app, ui);
            },
            (app, None),
        );
        let button = |pressed| egui::Event::PointerButton {
            pos: egui::pos2(4.0, 4.0),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        h.event(button(true));
        h.step();
        let mut picked = before;
        for c in [[200u8, 10, 10], [10, 200, 10], [10, 10, 200]] {
            picked = Rgba::new(c[0], c[1], c[2], 255);
            h.state_mut().1 = Some(picked);
            h.step();
            let app = &h.state().0;
            assert_eq!(app.session.map().layer(id).unwrap().labels.default.color, picked, "the map previews the pick");
            assert_eq!(app.session.undo_depth(), steps, "no command while the pointer is down");
        }
        h.event(button(false));
        h.step();
        let app = &mut h.state_mut().0;
        assert_eq!(app.session.map().layer(id).unwrap().labels.default.color, picked);
        assert_eq!(app.session.undo_depth(), steps + 1, "letting go runs labels.style once");
        app.run("edit.undo", json!(null)).unwrap();
        assert_eq!(app.session.map().layer(id).unwrap().labels.default.color, before, "one undo takes the whole pick back");
    }

    fn press(pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos: egui::pos2(4.0, 4.0),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// A harness with the pointer held down on a label colour pick: set the `Option` to the colour
    /// the picker reports for a frame.
    fn held_pick(app: RustGisApp) -> egui_kittest::Harness<'static, (RustGisApp, Option<Rgba>)> {
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            |ui, (app, pick): &mut (RustGisApp, Option<Rgba>)| {
                if let Some(c) = pick.take() {
                    let l = app.session.map().layer(app.session.active_layer.unwrap()).unwrap().clone();
                    super::color_drag(app, ui, &l, None, c);
                }
                super::finish_color_drag(app, ui);
            },
            (app, None),
        );
        h.event(press(true));
        h.step();
        h
    }

    /// Letting go of a colour pick after another map became the active one retires the preview in the
    /// map it began in and leaves the other map's layer of the same id alone, whether the map changed
    /// by a command (which retires the pick at once) or behind the pane's back (#4241).
    #[test]
    fn a_colour_pick_ends_in_the_map_it_began_in() {
        let red = Rgba::new(200, 10, 10, 255);
        for by_command in [true, false] {
            let mut app = with_cities();
            let id = app.session.active_layer.unwrap();
            let first = app.session.map().name.clone();
            app.run("map.duplicate", json!({})).unwrap();
            let copy = app.session.map().name.clone();
            app.run("map.activate", json!({"name": first})).unwrap();
            let color = |app: &RustGisApp, map: usize| app.session.project.maps[map].layer(id).unwrap().labels.default.color;
            let (before, other_before) = (color(&app, 0), color(&app, 1));
            assert_ne!(before, red);
            let undo = app.session.undo_depth();
            let mut h = held_pick(app);
            h.state_mut().1 = Some(red);
            h.step();
            assert_eq!(color(&h.state().0, 0), red, "the pick previews in its map");
            if by_command {
                h.state_mut().0.run("map.activate", json!({"name": copy})).unwrap();
                assert!(h.state().0.label_color_drag.is_none(), "another map in view retires the pick");
            } else {
                h.state_mut().0.session.project.active_map = 1;
                assert!(h.state().0.label_color_drag.is_some());
            }
            h.event(press(false));
            h.step();
            let app = &h.state().0;
            assert!(app.label_color_drag.is_none());
            assert_eq!(color(app, 0), before, "the preview is retired in the map it began in");
            assert_eq!(color(app, 1), other_before, "the other map's layer of the same id is untouched");
            assert_eq!(app.session.undo_depth(), undo, "nothing was committed");
        }
    }

    /// A command run while the pointer is held (a layer renamed from the Assistant, say) doesn't
    /// take the uncommitted colour into its undo step (#4241).
    #[test]
    fn a_rename_while_a_colour_pick_is_held_keeps_it_out_of_undo() {
        let red = Rgba::new(200, 10, 10, 255);
        let app = with_cities();
        let id = app.session.active_layer.unwrap();
        let color = |app: &RustGisApp| app.session.map().layer(id).unwrap().labels.default.color;
        let before = color(&app);
        let undo = app.session.undo_depth();
        let mut h = held_pick(app);
        h.state_mut().1 = Some(red);
        h.step();
        h.state_mut().0.run("layer.rename", json!({"layer": "Countries", "name": "Nations"})).unwrap();
        assert!(h.state().0.label_color_drag.is_some(), "the pick goes on");
        assert_eq!(color(&h.state().0), red, "and still previews");
        h.event(press(false));
        h.step();
        let app = &mut h.state_mut().0;
        assert_eq!(color(app), red);
        assert_eq!(app.session.undo_depth(), undo + 2);
        app.run("edit.undo", json!(null)).unwrap();
        assert_eq!(color(app), before, "the pick undoes on its own");
        assert!(app.session.map().layer_by_name("Nations").is_some());
        app.run("edit.undo", json!(null)).unwrap();
        assert!(app.session.map().layer_by_name("Countries").is_some(), "the rename undoes");
        assert_eq!(color(app), before, "and its step never held the uncommitted colour");
    }

    /// Autosave and crash recovery copies hold the committed colour, while the map shows the preview
    /// (#4241). `autosave` writes its copies with `committed_project_snapshot`.
    #[test]
    fn a_colour_pick_is_not_in_the_autosave_copy() {
        let red = Rgba::new(200, 10, 10, 255);
        let app = with_cities();
        let id = app.session.active_layer.unwrap();
        let before = app.session.map().layer(id).unwrap().labels.default.color;
        let mut h = held_pick(app);
        h.state_mut().1 = Some(red);
        h.step();
        let app = &h.state().0;
        let copy = crate::panes::committed_project_snapshot(app);
        assert_eq!(copy.maps[copy.active_map].layer(id).unwrap().labels.default.color, before, "the copy has the committed colour");
        assert_eq!(app.session.map().layer(id).unwrap().labels.default.color, red, "the map keeps the preview");
        assert!(app.label_color_drag.is_some());
    }

    /// The Content tab's By Expression boxes set the class's text and size per feature in one
    /// step each; one that doesn't read says why and isn't applied.
    #[test]
    fn label_expressions_are_set_in_the_content_tab() {
        use egui::accesskit::Role;
        let app = with_cities();
        let steps = app.session.undo_depth();
        let mut h = harness(app);
        h.run();
        let by = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.state().session.map().layer(h.state().session.active_layer.unwrap()).unwrap().labels.default.by.clone()
        };
        h.get_by_label("By Expression").click();
        h.run();
        let enter = |h: &mut egui_kittest::Harness<'static, RustGisApp>, label: &str, text: &str| {
            h.get_by_role_and_label(Role::TextInput, label).focus();
            h.run();
            h.get_by_role_and_label(Role::TextInput, label).type_text(text);
            h.run();
            h.key_press(egui::Key::Enter);
            h.run();
        };
        enter(&mut h, "Text", "nosuch || 'x'");
        assert!(h.query_by_label_contains("Invalid:").is_some(), "says why");
        assert_eq!((by(&h).text, h.state().session.undo_depth()), (None, steps), "not applied");
        h.get_by_role_and_label(Role::TextInput, "Text").focus();
        h.run();
        h.key_press(egui::Key::Escape);
        h.run();
        enter(&mut h, "Text", "upper(name)");
        assert_eq!(by(&h).text.as_deref(), Some("upper(name)"));
        enter(&mut h, "Size", "scale_linear(pop_max, 0, 2e7, 8, 20)");
        assert_eq!(by(&h).size.as_deref(), Some("scale_linear(pop_max, 0, 2e7, 8, 20)"));
        assert_eq!(h.state().session.undo_depth(), steps + 2, "a step each");
        assert!(h.query_by_role_and_label(Role::TextInput, "Angle").is_some(), "points take an angle");
    }

    fn clause(app: &RustGisApp) -> Option<String> {
        app.session.map().layer(app.session.active_layer.unwrap()).unwrap().labels.default.where_.clone()
    }

    fn type_clause(h: &mut egui_kittest::Harness<'static, RustGisApp>, text: &str) {
        h.get_by_role(egui::accesskit::Role::MultilineTextInput).focus();
        h.run();
        h.get_by_role(egui::accesskit::Role::MultilineTextInput).type_text(text);
        h.run();
    }

    /// The SQL tab's box suggests as the clause is typed: Enter takes the field offered rather
    /// than break the line, and no error shows while a word is still being chosen.
    #[test]
    fn the_sql_box_suggests_as_the_clause_is_typed() {
        use egui::accesskit::Role;
        let mut h = harness(with_cities());
        h.run();
        h.get_by_label("+ New expression").click();
        h.run();
        // Counted, as the field buttons under the box name them too.
        let shown = |h: &egui_kittest::Harness<'static, RustGisApp>| h.query_all_by_role_and_label(Role::Button, "pop_max").count();
        let pop = shown(&h);
        h.event(egui::Event::Text("pop_m".into()));
        h.run();
        assert_eq!(shown(&h), pop + 1, "the field offered");
        assert!(h.query_by_label_contains("Invalid:").is_none(), "no error while it is offered");
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(h.get_by_role(Role::MultilineTextInput).value().as_deref(), Some("pop_max"), "Enter took the field");
        assert_eq!(shown(&h), pop, "the list closed");
    }

    /// The SQL tab writes a draft: typing applies nothing, Check counts, Apply sets the clause in
    /// one undo step, and Clear takes it away in another (#618).
    #[test]
    fn the_sql_tab_applies_a_clause_in_one_step() {
        let app = with_cities();
        let steps = app.session.undo_depth();
        let mut h = harness(app);
        h.run();
        h.get_by_label("There is no expression defined.");
        h.get_by_label("+ New expression").click();
        h.run();
        type_clause(&mut h, "pop_max > 5000000");
        assert_eq!((clause(h.state()), h.state().session.undo_depth()), (None, steps), "typing applies nothing");
        h.get_by_label("Not applied yet.");
        h.get_by_label("Check").click();
        h.run();
        let l = h.state().session.map().layer(h.state().session.active_layer.unwrap()).unwrap().clone();
        let n = rustgis_engine::data::query::select("pop_max > 5000000", &l.dataset).unwrap().len();
        let all = l.drawn_rows(h.state().session.map().scale()).iter().filter(|r| **r).count();
        h.get_by_label(&format!("Valid: {n} of {all} features match"));
        h.get_by_label("Apply").click();
        h.run();
        assert_eq!(clause(h.state()).as_deref(), Some("pop_max > 5000000"));
        assert_eq!(h.state().session.undo_depth(), steps + 1, "one step");
        assert!(h.query_by_label("Not applied yet.").is_none());
        h.get_by_label("Clear").click();
        h.run();
        assert_eq!((clause(h.state()), h.state().session.undo_depth()), (None, steps + 2));
        h.get_by_label("There is no expression defined.");
        let app = h.state_mut();
        app.run("edit.undo", json!(null)).unwrap();
        assert_eq!(clause(app).as_deref(), Some("pop_max > 5000000"), "undo brings the clause back");
    }

    /// The SQL tab's clause takes the language's functions and variables from the same menus as
    /// Select By Attributes and the Query tab.
    #[test]
    fn the_sql_tab_offers_the_functions_and_variables_menus() {
        use egui::accesskit::Role;
        use rustgis_engine::data::query::{VARS, functions};
        let app = with_cities();
        let mut h = harness(app);
        h.run();
        h.get_by_label("+ New expression").click();
        h.run();
        type_clause(&mut h, "name =");
        // One that takes arguments, so it is added open.
        let first = functions().find(|f| f.max > 0).unwrap();
        h.get_by_role_and_label(Role::Button, "Functions ▾").click();
        h.run();
        h.get_by_role_and_label(Role::Button, &format!("{}()", first.name)).click();
        h.run();
        let var = VARS[0].names[0];
        h.get_by_role_and_label(Role::Button, "Variables ▾").click();
        h.run();
        h.get_by_role_and_label(Role::Button, var).click();
        h.run();
        let text = h.get_by_role(Role::MultilineTextInput).value().unwrap_or_default();
        assert_eq!(text, format!("name = {}({var} ", first.name));
    }

    #[test]
    fn retained_area_clauses_do_not_claim_clean_features_are_unlabelled() {
        use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
        let mut app = with_cities();
        let id = app.session.active_layer.unwrap();
        let c = Coord::new;
        let mut data = Dataset::new("Area labels", GeometryType::Polygon, vec![Field::new("n", FieldType::Double)]);
        for (n, ring) in [
            (1.0, vec![c(0.0, 0.0), c(1.0, 0.0), c(1.0, 1.0), c(0.0, 0.0)]),
            (2.0, vec![c(-180.0, 90.0), c(180.0, 90.0), c(-90.0, -90.0), c(90.0, -80.0)]),
        ] {
            data.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Float(n)]);
        }
        let layer = app.session.map_mut().layer_mut(id).unwrap();
        layer.dataset = data;
        layer.labels.enabled = true;
        layer.labels.default.field = "n".into();
        layer.labels.default.where_ = Some("$area > 0".into());
        layer.definition_query = Some("n = 1".into());
        let mut h = harness(app);
        h.run();
        assert!(h.query_by_label_contains("This clause no longer reads").is_none());
        assert_eq!(h.state().session.map().layer(id).unwrap().visible_rows(), [true, false]);
        h.get_by_label("Check").click();
        h.run();
        assert!(h.query_by_label_contains("area is ambiguous").is_some());
        assert_eq!(clause(h.state()).as_deref(), Some("$area > 0"));
    }

    /// A clause that doesn't read says why, and Apply leaves the layer as it was.
    #[test]
    fn a_clause_that_doesnt_read_is_not_applied() {
        let app = with_cities();
        let steps = app.session.undo_depth();
        let mut h = harness(app);
        h.run();
        h.get_by_label("+ New expression").click();
        h.run();
        type_clause(&mut h, "name = 'broken");
        h.get_by_label("Invalid: The expression is missing a closing quote.");
        assert!(h.query_by_label_contains("error.invalid-expression").is_none(), "details start collapsed");
        h.get_by_label("Technical details").click();
        h.run();
        assert!(h.query_by_label_contains("error.invalid-expression").is_some());
        h.get_by_label("Check").click();
        h.run();
        assert!(h.query_by_label_contains("unterminated quote").is_some());
        h.get_by_label("Apply").click();
        h.run();
        assert_eq!((clause(h.state()), h.state().session.undo_depth()), (None, steps), "Apply is off");
    }

    /// A draft follows the clause when it changes underneath (undo, a script), until it is edited;
    /// another layer has its own clause, and the draft is dropped.
    #[test]
    fn the_draft_follows_the_layer_and_its_clause() {
        let app = with_cities();
        let mut h = harness(app);
        h.run();
        h.state_mut().run("labels.class.update", json!({"where": "pop_max > 1"})).unwrap();
        h.run();
        assert_eq!(h.get_by_role(egui::accesskit::Role::MultilineTextInput).value().as_deref(), Some("pop_max > 1"));
        type_clause(&mut h, " AND pop_max < 9");
        h.state_mut().run("labels.class.update", json!({"where": "pop_max > 2"})).unwrap();
        h.run();
        let text = h.get_by_role(egui::accesskit::Role::MultilineTextInput).value().unwrap_or_default();
        assert!(text.contains("AND pop_max < 9") && text != "pop_max > 2", "an edited draft is kept: {text}");
        h.get_by_label("Not applied yet.");
        let countries = layer_id(h.state(), "Countries");
        h.state_mut().session.run("layer.select", &json!({"layer": countries})).unwrap();
        h.run();
        h.get_by_label("There is no expression defined.");
    }

    /// The SQL Query section of the Content tab has one note, on what decides the labels first:
    /// labels off, then a hidden Default (Show labels shows it again), then other visible classes.
    #[test]
    fn the_sql_tab_says_what_else_decides_the_labels() {
        let mut app = with_cities();
        app.run("labels.class.add", json!({"name": "Big", "where": "pop_max > 5000000"})).unwrap();
        app.run("labels.class.update", json!({"visible": false})).unwrap();
        let mut h = harness(app);
        h.run();
        let rule = "Each class labels the features its own clause matches";
        assert!(h.query_by_label_contains("Labels are off for this layer").is_some());
        assert!(h.query_by_label("Show labels").is_none(), "no hidden-class note while labels are off");
        assert!(h.query_by_label_contains(rule).is_none(), "no rule note while labels are off");
        h.state_mut().run("labels.enable", json!({"on": true})).unwrap();
        h.run();
        assert!(h.query_by_label_contains(rule).is_none(), "no rule note while Default is hidden");
        h.get_by_label("Show labels").click();
        h.run();
        let l = &h.state().session.map().layer(h.state().session.active_layer.unwrap()).unwrap().labels;
        assert!(l.default.visible);
        assert!(h.query_by_label_contains(rule).is_some());
        // A hidden extra class labels nothing, so only Default labels: no rule either.
        h.state_mut().run("labels.class.update", json!({"class": "Big", "visible": false})).unwrap();
        h.run();
        assert!(h.query_by_label_contains(rule).is_none(), "no rule note with one visible class");
    }

    /// A draft belongs to its layer in its project: another project, though it reuses the
    /// layer's id, starts without it.
    #[test]
    fn a_draft_is_dropped_with_its_project() {
        let app = with_cities();
        let mut h = harness(app);
        h.run();
        h.get_by_label("+ New expression").click();
        h.run();
        type_clause(&mut h, "pop_max > 5000000");
        h.get_by_label("Not applied yet.");
        let app = h.state_mut();
        app.run("project.sample", json!(null)).unwrap();
        let cities = layer_id(app, "Cities");
        app.session.run("layer.select", &json!({"layer": cities})).unwrap();
        h.run();
        h.get_by_label("There is no expression defined.");
    }

    /// A Check's count shows while nothing has changed since: after a change, it is asked again.
    #[test]
    fn a_check_is_dropped_after_a_change() {
        let app = with_cities();
        let mut h = harness(app);
        h.run();
        h.get_by_label("+ New expression").click();
        h.run();
        type_clause(&mut h, "pop_max > 5000000");
        h.get_by_label("Check").click();
        h.run();
        assert!(h.query_by_label_contains("features match").is_some());
        h.state_mut().run("labels.enable", json!({"on": true})).unwrap();
        h.run();
        assert!(h.query_by_label_contains("features match").is_none(), "the count may be stale");
        // A zoom changes no revision, but the scale: display filters may draw other features.
        h.get_by_label("Check").click();
        h.run();
        assert!(h.query_by_label_contains("features match").is_some());
        h.state_mut().session.map_mut().camera.res *= 2.0;
        h.run();
        assert!(h.query_by_label_contains("features match").is_none(), "the count was for another scale");
    }

    /// A clause whose field was deleted since says so: it no longer reads, and labels nothing.
    #[test]
    fn a_clause_that_no_longer_reads_says_so() {
        let mut app = with_cities();
        app.run("labels.class.update", json!({"where": "pop_max > 1"})).unwrap();
        app.run("edit.deleteField", json!({"field": "pop_max"})).unwrap();
        let mut h = harness(app);
        h.run();
        assert!(h.query_by_label_contains("This clause no longer reads").is_some());
    }

    /// A clause applied from the pane is recorded on the layer by name, for Default (no class).
    #[test]
    fn a_clause_recorded_from_the_pane_names_the_layer() {
        let mut app = with_cities();
        app.ws.recording = Some(Vec::new());
        let mut h = harness(app);
        h.run();
        h.get_by_label("+ New expression").click();
        h.run();
        type_clause(&mut h, "pop_max > 5000000");
        h.get_by_label("Apply").click();
        h.run();
        let steps = h.state().ws.recording.clone().unwrap();
        let last = steps.last().unwrap();
        assert_eq!(last.command, "labels.class.update");
        assert_eq!(last.params.get("layer"), Some(&json!("Cities")));
        assert_eq!(last.params.get("class"), None);
    }

    fn labels(app: &RustGisApp) -> rustgis_engine::map::symbology::Labeling {
        app.session.map().layer(app.session.active_layer.unwrap()).unwrap().labels.clone()
    }

    /// The layer's class names, in the order they are listed.
    fn names(app: &RustGisApp) -> Vec<String> {
        labels(app).in_order().map(|c| c.name.clone()).collect()
    }

    /// The class the pane's chooser shows.
    fn shown(h: &egui_kittest::Harness<'static, RustGisApp>, name: &str) -> bool {
        h.query_all_by_role(egui::accesskit::Role::ComboBox).any(|n| n.value().as_deref() == Some(name))
    }

    /// Chooses class `to` in the pane's chooser, which shows `from`.
    fn pick_class(h: &mut egui_kittest::Harness<'static, RustGisApp>, from: &str, to: &str) {
        h.query_all_by_role(egui::accesskit::Role::ComboBox).find(|n| n.value().as_deref() == Some(from)).unwrap().click();
        h.run();
        h.get_by_label(to).click();
        h.run();
    }

    /// The field box searches the layer's fields, says when none matches, and names a field the
    /// layer doesn't have rather than showing none (#858).
    #[test]
    fn the_field_box_searches_and_names_a_missing_field() {
        use egui::accesskit::Role;
        let mut app = with_cities();
        // A style or a service can leave a class on a field the layer lacks.
        let id = layer_id(&app, "Cities");
        app.session.map_mut().layer_mut(id).unwrap().labels.default.field = "gone".into();
        let mut h = harness(app);
        h.run();
        assert!(shown(&h, "gone (not in the layer)"));
        let search = |h: &mut egui_kittest::Harness<'static, RustGisApp>, text: &str| {
            h.get_by_role_and_label(Role::ComboBox, "Field").click();
            h.run();
            h.get_by_role(Role::TextInput).focus();
            h.run();
            h.get_by_role(Role::TextInput).type_text(text);
            h.run();
        };
        search(&mut h, "pop");
        assert!(h.query_by_label("adm0name").is_none(), "the search narrows the list");
        h.get_by_label("pop_max").click();
        h.run();
        assert_eq!(labels(h.state()).default.field, "pop_max");
        assert!(shown(&h, "pop_max"));
        // Picking the chosen field again ends a search too; the pick before had ended the first.
        search(&mut h, "pop");
        assert_eq!(h.get_by_role(Role::TextInput).value().as_deref(), Some("pop"), "the pick ended the search");
        h.get_by_role_and_label(Role::Button, "pop_max").click();
        h.run();
        // A pick ends the search: the box reopens on the whole list.
        h.get_by_role_and_label(Role::ComboBox, "Field").click();
        h.run();
        assert!(h.query_by_label("adm0name").is_some(), "the list opens whole after a pick");
        h.get_by_role_and_label(Role::ComboBox, "Field").click();
        h.run();
        search(&mut h, "zzz");
        assert_eq!(h.get_by_role(Role::TextInput).value().as_deref(), Some("zzz"), "the pick ended the search");
        assert!(h.query_by_label("No fields match").is_some());
    }

    /// A layer without fields has no label field to offer: the box shows none, and its list says
    /// why rather than that nothing matches.
    #[test]
    fn a_layer_without_fields_has_no_label_field() {
        use egui::accesskit::Role;
        use rustgis_engine::data::{Dataset, GeometryType};
        let mut app = RustGisApp::with_sample();
        let id = app.session.map_mut().add_dataset(Dataset::new("Bare", GeometryType::Point, vec![]));
        app.session.run("layer.select", &json!({"layer": id})).unwrap();
        let mut h = harness(app);
        h.run();
        assert!(shown(&h, "<None>"));
        h.get_by_role_and_label(Role::ComboBox, "Field").click();
        h.run();
        assert!(h.query_by_label("This layer has no fields.").is_some());
        assert!(h.query_by_label("No fields match").is_none());
    }

    /// The pane edits the class chosen, and only it; its steps name it, and Default's name none
    /// (#722).
    #[test]
    fn the_chosen_class_is_the_one_edited() {
        let mut app = with_cities();
        app.run("labels.class.add", json!({"name": "Big", "where": "pop_max > 5000000"})).unwrap();
        app.ws.recording = Some(Vec::new());
        let before = labels(&app).default;
        let mut h = harness(app);
        h.run();
        pick_class(&mut h, "Default", "Big");
        open_tab(&mut h, "Position");
        h.get_by_label("Below Right").click();
        h.run();
        open_tab(&mut h, "Symbol");
        h.get_by_label("Bold").click();
        h.run();
        let l = labels(h.state());
        let big = l.class("Big").unwrap();
        assert_eq!((big.placement, big.bold), (rustgis_engine::map::LabelPlacement::BelowRight, !before.bold));
        assert_eq!((l.default.placement, l.default.bold), (before.placement, before.bold), "Default is left as it was");
        pick_class(&mut h, "Big", "Default");
        h.get_by_label("Halo").click();
        h.run();
        assert_ne!(labels(h.state()).default.halo, before.halo);
        let steps = h.state().ws.recording.clone().unwrap();
        let classes: Vec<_> = steps.iter().map(|s| (s.command.as_str(), s.params.get("class").cloned())).collect();
        assert_eq!(
            classes,
            [("labels.placement", Some(json!("Big"))), ("labels.style", Some(json!("Big"))), ("labels.style", None)],
            "Default's step names no class"
        );
    }

    /// Font, italic and line placement edits affect the chosen class and leave Default unchanged.
    #[test]
    fn font_italic_and_line_placement_edit_the_chosen_class() {
        let mut app = with_cities();
        let rivers = layer_id(&app, "Rivers");
        app.session.run("layer.select", &json!({"layer": rivers})).unwrap();
        app.run("labels.class.add", json!({"name": "Named"})).unwrap();
        app.run("labels.style", json!({"class": "Named", "font": "Missing test font"})).unwrap();
        let before = labels(&app).default;
        let steps = app.session.undo_depth();
        app.ws.recording = Some(Vec::new());
        let mut h = harness(app);
        h.run();
        pick_class(&mut h, "Default", "Named");
        open_tab(&mut h, "Symbol");
        h.get_by_label("Italic").click();
        h.run();
        open_tab(&mut h, "Position");
        h.get_by_label("Curved").click();
        h.run();
        open_tab(&mut h, "Symbol");
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Font").click();
        h.run();
        h.get_by_label("Label font").click();
        h.run();
        let l = labels(h.state());
        let named = l.class("Named").unwrap();
        assert_eq!(named.italic, !before.italic);
        assert_eq!(named.placement, rustgis_engine::map::LabelPlacement::Curved);
        assert_eq!(named.font, None);
        assert_eq!((l.default.italic, l.default.placement, l.default.font), (before.italic, before.placement, before.font));
        assert_eq!(h.state().session.undo_depth(), steps + 3);
        for step in h.state().ws.recording.as_ref().unwrap() {
            assert_eq!(step.params.get("class"), Some(&json!("Named")));
        }
        h.state_mut().run("edit.undo", json!(null)).unwrap();
        assert_eq!(labels(h.state()).class("Named").unwrap().font.as_deref(), Some("Missing test font"));
    }

    /// Clicking in a list's search box leaves the list open to type in (it closed on any click,
    /// the box too, so nothing could be searched); a pick closes it and ends the search.
    #[test]
    fn a_list_stays_open_to_search_it_and_closes_on_a_pick() {
        use egui::accesskit::Role;
        let mut h = harness(with_cities());
        h.run();
        let search_for = |h: &mut egui_kittest::Harness<'static, RustGisApp>, tab: &str, list: &str, text: &str| {
            open_tab(h, tab);
            let before = h.query_all_by_role(Role::TextInput).count();
            h.get_by_role_and_label(Role::ComboBox, list).click();
            h.run();
            // (The list's search box is the input with no label: the tab's own have theirs, and can
            // come after it, as Wrap at does on Symbol.)
            let search_box = |h: &egui_kittest::Harness<'static, RustGisApp>| {
                h.query_all_by_role(Role::TextInput).find(|n| n.accesskit_node().label().is_none()).map(|n| n.accesskit_node().id())
            };
            let id = search_box(h).unwrap();
            h.get_by(|n| n.id() == id).click();
            h.run();
            assert_eq!(h.query_all_by_role(Role::TextInput).count(), before + 1, "{list}: clicking its search box left it open");
            let id = search_box(h).unwrap();
            h.get_by(|n| n.id() == id).type_text(text);
            h.run();
            before
        };
        // The label's field.
        let before = search_for(&mut h, "Content", "Field", "nam");
        h.get_by_role_and_label(Role::Button, "name").click();
        h.run();
        assert_eq!(h.query_all_by_role(Role::TextInput).count(), before, "a pick closes it");
        // The label's font: found by part of its name, and used.
        let family = super::families::installed().iter().find(|f| f.listed).map(|f| f.name.clone());
        let Some(family) = family else { return };
        let part: String = family.chars().take(4).collect();
        let before = search_for(&mut h, "Symbol", "Font", &part);
        h.get_by_role_and_label(Role::Button, family.as_str()).click();
        h.run();
        assert_eq!(labels(h.state()).default.font.as_deref(), Some(family.as_str()));
        assert_eq!(h.query_all_by_role(Role::TextInput).count(), before, "a pick closes it");
    }

    /// A class chosen that goes away (an undo, a script, the Assistant) leaves Default chosen.
    #[test]
    fn the_pane_goes_back_to_default_when_its_class_goes_away() {
        let mut app = with_cities();
        app.run("labels.class.add", json!({"name": "Big"})).unwrap();
        let before = labels(&app).default.bold;
        let mut h = harness(app);
        h.run();
        pick_class(&mut h, "Default", "Big");
        h.state_mut().run("labels.class.remove", json!({"class": "Big"})).unwrap();
        h.run();
        assert!(shown(&h, "Default"));
        open_tab(&mut h, "Symbol");
        h.get_by_label("Bold").click();
        h.run();
        assert_ne!(labels(h.state()).default.bold, before, "the pane edits Default again");
    }

    /// The class chosen belongs to its map: a copy of the map has the same layer ids, and starts on
    /// Default.
    #[test]
    fn the_chosen_class_stays_with_its_map() {
        let mut app = with_cities();
        app.run("labels.class.add", json!({"name": "Big"})).unwrap();
        let map = app.session.map().name.clone();
        let mut h = harness(app);
        h.run();
        pick_class(&mut h, "Default", "Big");
        let copy = h.state_mut().run("map.duplicate", json!({})).unwrap()["name"].as_str().unwrap().to_string();
        h.run();
        assert_eq!(h.state().session.map().name, copy, "the copy is in view");
        assert!(shown(&h, "Default"));
        h.state_mut().run("map.activate", json!({"name": map})).unwrap();
        let id = layer_id(h.state(), "Cities");
        h.state_mut().run("layer.select", json!({"layer": id})).unwrap();
        h.run();
        assert!(shown(&h, "Big"), "back on its map");
        // Deleted, its copy moves into its place, and still starts on Default.
        let at = h.state().session.project.active_map;
        h.state_mut().run("map.remove", json!({"name": map})).unwrap();
        h.state_mut().run("map.activate", json!({"name": copy})).unwrap();
        assert_eq!(h.state().session.project.active_map, at, "the copy is where its map was");
        let id = layer_id(h.state(), "Cities");
        h.state_mut().run("layer.select", json!({"layer": id})).unwrap();
        h.run();
        assert!(shown(&h, "Default"));
    }

    /// New, Move Up, Rename and Remove, under the header's chooser (#858), each run their command
    /// once: one undo step each.
    #[test]
    fn classes_are_made_renamed_ordered_and_removed_from_the_pane() {
        let app = with_cities();
        let steps = app.session.undo_depth();
        let mut h = harness(app);
        h.run();
        assert!(h.get_by_label("Remove").accesskit_node().is_disabled(), "Default stays");
        h.get_by_label("New").click();
        h.run();
        assert_eq!(names(h.state()), ["Class 1", "Default"]);
        assert!(shown(&h, "Class 1"), "the new class is chosen");
        h.get_by_label("New").click();
        h.run();
        assert_eq!(names(h.state()), ["Class 1", "Class 2", "Default"]);
        assert!(h.get_by_label("Move Down").accesskit_node().is_disabled(), "the last before Default");
        h.get_by_label("Move Up").click();
        h.run();
        assert_eq!(names(h.state()), ["Class 2", "Class 1", "Default"]);
        h.get_by_label("Rename").click();
        h.run();
        h.get_by_role(egui::accesskit::Role::TextInput).type_text(" big");
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(names(h.state()), ["Class 2 big", "Class 1", "Default"]);
        assert!(shown(&h, "Class 2 big"), "still chosen by its new name");
        h.get_by_label("Remove").click();
        h.run();
        assert_eq!(names(h.state()), ["Class 1", "Default"]);
        assert!(shown(&h, "Default"));
        assert_eq!(h.state().session.undo_depth(), steps + 5);
        // Undone, the class is back, but the pane doesn't choose it again by its name.
        h.state_mut().run("edit.undo", json!(null)).unwrap();
        h.run();
        assert_eq!(names(h.state()), ["Class 2 big", "Class 1", "Default"]);
        assert!(shown(&h, "Default"));
    }

    /// A name refused keeps the box open, saying why; Escape leaves the name as it was.
    #[test]
    fn a_refused_class_name_keeps_the_box_open() {
        let mut app = with_cities();
        app.run("labels.class.add", json!({"name": "Big"})).unwrap();
        app.run("labels.class.add", json!({"name": "Big 2"})).unwrap();
        let mut h = harness(app);
        h.run();
        pick_class(&mut h, "Default", "Big");
        h.get_by_label("Rename").click();
        h.run();
        h.get_by_role(egui::accesskit::Role::TextInput).type_text(" 2");
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(names(h.state()), ["Big", "Big 2", "Default"]);
        assert!(h.state().session.notices.iter().any(|n| n.error && n.text.contains("already a label class")));
        assert!(h.query_by_role(egui::accesskit::Role::TextInput).is_some(), "the box stays open");
        for off in ["New", "Rename", "Move Up", "Move Down", "Remove", "Visible"] {
            assert!(h.get_by_label(off).accesskit_node().is_disabled(), "{off} waits for the rename");
        }
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(h.query_by_role(egui::accesskit::Role::TextInput).is_none());
        assert_eq!(names(h.state()), ["Big", "Big 2", "Default"]);
        assert!(shown(&h, "Big"));
    }

    /// A name that changes only in case is a rename, not another class's name.
    #[test]
    fn a_class_is_renamed_to_another_case() {
        let mut app = with_cities();
        app.run("labels.class.add", json!({"name": "Big"})).unwrap();
        let steps = app.session.undo_depth();
        let mut h = harness(app);
        h.run();
        pick_class(&mut h, "Default", "Big");
        h.get_by_label("Rename").click();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.key_press(egui::Key::Backspace);
        h.run();
        h.get_by_role(egui::accesskit::Role::TextInput).type_text("big");
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(names(h.state()), ["big", "Default"]);
        assert!(shown(&h, "big"), "still chosen by its new name");
        assert_eq!(h.state().session.undo_depth(), steps + 1);
    }

    /// A name typed past 100 characters is cut to them, and the cut is said (#2122): the box sends
    /// the name as typed, so the command sees how long it was.
    #[test]
    fn a_long_name_typed_in_the_pane_is_cut_and_said() {
        let mut app = with_cities();
        app.run("labels.class.add", json!({"name": "Big"})).unwrap();
        let mut h = harness(app);
        h.run();
        pick_class(&mut h, "Default", "Big");
        h.get_by_label("Rename").click();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.key_press(egui::Key::Backspace);
        h.run();
        h.get_by_role(egui::accesskit::Role::TextInput).type_text(&"b".repeat(101));
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        let kept = "b".repeat(100);
        assert_eq!(names(h.state()), [kept.as_str(), "Default"]);
        assert!(shown(&h, &kept), "still chosen by its new name");
        let said: Vec<&str> =
            h.state().session.notices.iter().filter(|n| n.text.starts_with("Label Classes:")).map(|n| n.text.as_str()).collect();
        let want = format!(
            "Label Classes: Cities: a label class's name takes at most 100 characters, so the name given (101) is cut to 100, kept as '{kept}'"
        );
        assert_eq!(said, [want.as_str()]);
    }

    /// A name typed past 100 characters whose cut is the class's own name is still sent, so the
    /// cut is said (#2122), rather than the box closing silently.
    #[test]
    fn a_long_name_typed_in_the_pane_that_cuts_to_the_same_name_is_said() {
        let kept = "b".repeat(100);
        let mut h = harness(with_cities());
        h.run();
        // A class made and renamed through the pane: a 100-character name is wider than the
        // chooser, which the test can't click.
        h.get_by_label("New").click();
        h.run();
        let rename = |h: &mut egui_kittest::Harness<'static, RustGisApp>, text: &str| {
            h.get_by_label("Rename").click();
            h.run();
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.key_press(egui::Key::Backspace);
            h.run();
            h.get_by_role(egui::accesskit::Role::TextInput).type_text(text);
            h.run();
            h.key_press(egui::Key::Enter);
            h.run();
        };
        rename(&mut h, &kept);
        assert_eq!(names(h.state()), [kept.as_str(), "Default"]);
        rename(&mut h, &"b".repeat(101));
        assert_eq!(names(h.state()), [kept.as_str(), "Default"]);
        let said: Vec<&str> =
            h.state().session.notices.iter().filter(|n| n.text.starts_with("Label Classes:")).map(|n| n.text.as_str()).collect();
        let want = format!(
            "Label Classes: Cities: a label class's name takes at most 100 characters, so the name given (101) is cut to 100, kept as '{kept}'"
        );
        assert_eq!(said, [want.as_str()]);
    }

    /// A rename left open when the pane is hidden is gone when it shows again.
    #[test]
    fn a_rename_ends_with_the_pane() {
        let mut app = with_cities();
        app.ui.right = Some(RightPane::Labeling);
        let mut fonts = false;
        // Drawn only while it is the right pane in view, as the app does.
        let mut h = egui_kittest::Harness::builder().with_accessibility_check(false).with_size(egui::vec2(360.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                if app.ui.right == Some(RightPane::Labeling) {
                    super::show(app, ui, &crate::theme::Tokens::light());
                }
            },
            app,
        );
        h.run();
        h.get_by_label("Rename").click();
        h.run();
        assert!(h.query_by_role(egui::accesskit::Role::TextInput).is_some());
        h.state_mut().ui.right = None;
        h.run();
        h.state_mut().ui.right = Some(RightPane::Labeling);
        h.run();
        assert!(h.query_by_role(egui::accesskit::Role::TextInput).is_none(), "the box is closed");
        assert!(shown(&h, "Default"));
    }

    /// New is off once the layer has as many classes as it keeps.
    #[test]
    fn new_is_off_at_the_class_limit() {
        let mut app = with_cities();
        for i in 0..rustgis_engine::map::symbology::MAX_LABEL_CLASSES {
            app.run("labels.class.add", json!({"name": format!("C{i}")})).unwrap();
        }
        let steps = app.session.undo_depth();
        let mut h = harness(app);
        h.run();
        assert!(h.get_by_label("New").accesskit_node().is_disabled());
        h.get_by_label("New").click();
        h.run();
        assert_eq!(h.state().session.undo_depth(), steps);
    }

    #[test]
    fn sql_drafts_survive_switching_label_classes() {
        let mut app = with_cities();
        app.run("labels.class.add", json!({"name": "Big"})).unwrap();
        let mut h = harness(app);
        h.run();
        h.get_by_label("+ New expression").click();
        h.run();
        type_clause(&mut h, "pop_max > 123");
        pick_class(&mut h, "Default", "Big");
        h.get_by_label("+ New expression").click();
        h.run();
        type_clause(&mut h, "pop_max > 456");
        pick_class(&mut h, "Big", "Default");
        assert_eq!(h.get_by_role(egui::accesskit::Role::MultilineTextInput).value().as_deref(), Some("pop_max > 123"));
        pick_class(&mut h, "Default", "Big");
        assert_eq!(h.get_by_role(egui::accesskit::Role::MultilineTextInput).value().as_deref(), Some("pop_max > 456"));
    }

    /// The SQL tab shows and sets the chosen class's clause.
    #[test]
    fn the_sql_tab_edits_the_chosen_class() {
        let mut app = with_cities();
        app.run("labels.class.add", json!({"name": "Big", "where": "pop_max > 5000000"})).unwrap();
        let mut h = harness(app);
        h.run();
        pick_class(&mut h, "Default", "Big");
        assert_eq!(h.get_by_role(egui::accesskit::Role::MultilineTextInput).value().as_deref(), Some("pop_max > 5000000"));
        h.get_by_label("Clear").click();
        h.run();
        let l = labels(h.state());
        assert_eq!((l.class("Big").unwrap().where_.clone(), l.default.where_), (None, None));
    }

    /// A colour pick is kept on the class it was made on: one left pending when another class is
    /// chosen mid-pick is finished first, as its own step naming its class.
    #[test]
    fn a_colour_pick_stays_on_its_class() {
        let mut app = with_cities();
        app.run("labels.class.add", json!({"name": "Big"})).unwrap();
        app.ws.recording = Some(Vec::new());
        let before = labels(&app).default.color;
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            |ui, (app, pick): &mut (RustGisApp, Option<(Option<&'static str>, Rgba)>)| {
                if let Some((class, c)) = pick.take() {
                    let l = app.session.map().layer(app.session.active_layer.unwrap()).unwrap().clone();
                    super::color_drag(app, ui, &l, class, c);
                }
                super::finish_color_drag(app, ui);
            },
            (app, None),
        );
        let button = |pressed| egui::Event::PointerButton {
            pos: egui::pos2(4.0, 4.0),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let (red, blue) = (Rgba::new(200, 10, 10, 255), Rgba::new(10, 10, 200, 255));
        h.event(button(true));
        h.step();
        h.state_mut().1 = Some((Some("Big"), red));
        h.step();
        let l = labels(&h.state().0);
        assert_eq!((l.class("Big").unwrap().color, l.default.color), (red, before), "the pick previews on Big only");
        h.state_mut().1 = Some((None, blue));
        h.step();
        h.event(button(false));
        h.step();
        let app = &h.state().0;
        let l = labels(app);
        assert_eq!((l.class("Big").unwrap().color, l.default.color), (red, blue));
        let classes: Vec<_> = app.ws.recording.iter().flatten().map(|s| s.params.get("class").cloned()).collect();
        assert_eq!(classes, [Some(json!("Big")), None]);
    }
}
