//! The wizard's panels step: the detail maps of a mosaic sheet.
use super::map::{Coords, coordinate_fields, framed, in_degrees, ordered};
use super::*;
use crate::dialogs::MapOwner;
use rustgis_engine::cmd::workspace::view_extent;
use rustgis_engine::map::layout::{MAX_FRAME_SCALE, MIN_FRAME_SCALE};

/// What a panel's scale starts on once checked, in the denominator of 1:N.
const START_SCALE: f64 = 25_000.0;

/// The widest a panel's bookmark list is drawn: a longer name is cut in its box.
const BOOKMARK_LIST_WIDTH: f32 = 180.0;

/// Where a panel's area comes from: the sides typed, or a bookmark of the map (by name: a bookmark
/// has no other identity), tied to the map it was picked in as the map step ties a layer.
#[derive(Clone, Debug, PartialEq)]
pub enum Origin {
    Coordinates,
    Bookmark { map: MapOwner, name: String },
}

/// One detail map of a mosaic: the area it shows, in degrees (longitude and latitude, whatever
/// the map's system, as `layout.publication` takes `panels`) or a bookmark's, its label, and the
/// scale it is drawn at when `scale_on`. `coords` is the map step's own type, with no system: the
/// fields are shared, and kept while the panel is on a bookmark, for the way back.
#[derive(Clone, Debug, PartialEq)]
pub struct PanelDraft {
    /// Its identity while the wizard is open: the widgets of a panel are scoped by it, not by its
    /// place, so what egui keeps for them (a label's undo history) doesn't pass to the next panel
    /// when one above is removed.
    pub id: u64,
    pub coords: Coords,
    pub origin: Origin,
    pub label: String,
    pub scale_on: bool,
    pub scale: f64,
}

impl PanelDraft {
    /// A panel on the view, in degrees, rounded outward as the map step's fields start; the whole
    /// Earth where the view has no box to frame (the globe's view means nothing in degrees).
    pub fn from_view(s: &Session, id: u64) -> Self {
        let whole = [-180.0, -90.0, 180.0, 90.0];
        let sides = if s.map().projection.is_globe() { whole } else { framed(view_extent(s)).map_or(whole, in_degrees) };
        PanelDraft { id, coords: sides.into(), origin: Origin::Coordinates, label: String::new(), scale_on: false, scale: START_SCALE }
    }

    /// The label as the command keeps it: its white space, line breaks included, as one space.
    fn label_sent(&self) -> Option<String> {
        Some(self.label.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|l| !l.is_empty())
    }

    /// The panel as `layout.publication` takes it.
    pub fn value(&self) -> Value {
        let mut p = match &self.origin {
            Origin::Coordinates => json!({"extent": self.coords.sides}),
            Origin::Bookmark { name, .. } => json!({"bookmark": name}),
        };
        if let Some(label) = self.label_sent() {
            p["label"] = json!(label);
        }
        if self.scale_on {
            p["scale"] = json!(self.scale.round());
        }
        p
    }

    /// Why the panel isn't one `layout.publication` takes now: sides out of order, or a bookmark
    /// that is gone or of another map. It scans the map's bookmark names but resolves no area, as
    /// it runs every frame: a bookmark showing no place on the Earth is refused by the command, at
    /// Create.
    fn held(&self, s: &Session) -> Result<(), &'static str> {
        match &self.origin {
            Origin::Coordinates if ordered(self.coords.sides) => Ok(()),
            Origin::Coordinates => Err(tl!("West must be less than East, and South less than North.")),
            Origin::Bookmark { map, .. } if !map.holds(s) => {
                Err(tl!("The map was switched or renamed since the bookmark was picked: pick it again."))
            }
            Origin::Bookmark { name, .. } if !s.map().bookmarks.iter().any(|b| b.name == *name) => {
                Err(tl!("The bookmark is no longer in the map (deleted or renamed): pick another."))
            }
            Origin::Bookmark { .. } => Ok(()),
        }
    }

    /// The panel's line in the review, the number counted from 1; none when it isn't one the
    /// command takes.
    pub(super) fn line(&self, n: usize, s: &Session) -> String {
        let number = n.to_string();
        if self.held(s).is_err() {
            return i18n::fmt("{n}. {none}", &[("n", &number), ("none", tl!("(none)"))]);
        }
        let sides = match &self.origin {
            Origin::Coordinates => {
                let [west, south, east, north] = self.coords.sides.map(|v| v.to_string());
                // The sides as the Map step's review says them: one catalogue key for both.
                i18n::fmt(
                    "West {west}, South {south}, East {east}, North {north}",
                    &[("west", &west), ("south", &south), ("east", &east), ("north", &north)],
                )
            }
            Origin::Bookmark { name, .. } => i18n::fmt("Bookmark \"{name}\"", &[("name", name)]),
        };
        let mut line = i18n::fmt("{n}. {sides}", &[("n", &number), ("sides", &sides)]);
        if let Some(label) = self.label_sent() {
            line = i18n::fmt("{line} · {label}", &[("line", &line), ("label", &label)]);
        }
        if self.scale_on {
            line = i18n::fmt("{line} · 1:{scale}", &[("line", &line), ("scale", &self.scale.round().to_string())]);
        }
        line
    }
}

/// Whether every panel is one `layout.publication` takes, or what the first that isn't lacks: the
/// one check the step, the review and Create share.
pub(super) fn panels_held(s: &Session, panels: &[PanelDraft]) -> Result<(), String> {
    for (at, p) in panels.iter().enumerate() {
        if let Err(reason) = p.held(s) {
            return Err(i18n::fmt("Panel {n}: {reason}", &[("n", &(at + 1).to_string()), ("reason", reason)]));
        }
    }
    Ok(())
}

/// The review's Panels row: one line a panel.
pub(super) fn panels_value(s: &Session, d: &Draft) -> String {
    d.panels.iter().enumerate().map(|(at, p)| p.line(at + 1, s)).collect::<Vec<_>>().join("\n")
}

/// The panels step: each panel's area in degrees, its label and its scale, with a button to add a
/// panel (up to the most the command takes) and one to remove each.
pub(super) fn panels_step(ui: &mut egui::Ui, s: &Session, d: &mut Draft) {
    ui.add(
        egui::Label::new(tl!(
            "Each panel is a detail map, numbered on the key map. Areas are in degrees (longitude and latitude), on any map."
        ))
        .wrap(),
    );
    // Above the panels, where it is in reach however many there are.
    let full = d.panels.len() >= PUBLICATION_MAX_PANELS;
    let add = ui
        .add_enabled(!full, egui::Button::new(tl!("Add panel")))
        .on_disabled_hover_text(i18n::fmt("A mosaic takes at most {max} panels.", &[("max", &PUBLICATION_MAX_PANELS.to_string())]));
    if add.clicked() {
        d.panels.push(PanelDraft::from_view(s, d.next_panel));
        d.next_panel += 1;
    }
    ui.add_space(4.0);
    let marks: Vec<&str> = s.map().bookmarks.iter().map(|b| b.name.as_str()).collect();
    let count = d.panels.len();
    let mut remove = None;
    for (at, p) in d.panels.iter_mut().enumerate() {
        // Its own id, so the fields of one panel are not the fields of another.
        ui.push_id(p.id, |ui| {
            let n = (at + 1).to_string();
            // What a screen reader says of each of the panel's fields, as the Remove button does.
            let panel = i18n::fmt("Panel {n}", &[("n", &n)]);
            let named = |field: &str| i18n::fmt("{owner}: {field}", &[("owner", &panel), ("field", field)]);
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(i18n::fmt("Panel {n}", &[("n", &n)])).strong());
                let button = egui::Button::new(tl!("Remove"));
                let name = i18n::fmt("Remove panel {n}", &[("n", &n)]);
                let r = ui.add_enabled(count > 1, button).on_disabled_hover_text(tl!("A mosaic takes at least one panel."));
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, r.enabled(), &name));
                if r.clicked() {
                    remove = Some(at);
                }
            });
            let on_mark = matches!(p.origin, Origin::Bookmark { .. });
            ui.horizontal_wrapped(|ui| {
                let coordinates = ui.radio(!on_mark, tl!("Coordinates"));
                let name = named(tl!("Coordinates"));
                coordinates.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, !on_mark, &name));
                if coordinates.clicked() {
                    p.origin = Origin::Coordinates;
                }
                // Off while there is nothing to pick; a panel already on a bookmark keeps the radio
                // on whatever the map has, so it is seen and can be left.
                let pickable = on_mark || !marks.is_empty();
                let bookmark = ui
                    .add_enabled(pickable, egui::RadioButton::new(on_mark, tl!("Bookmark")))
                    .on_disabled_hover_text(tl!("The map has no bookmarks."));
                let name = named(tl!("Bookmark"));
                bookmark.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, pickable, on_mark, &name));
                if bookmark.clicked()
                    && !on_mark
                    && let Some(first) = marks.first()
                {
                    p.origin = Origin::Bookmark { map: MapOwner::of(s), name: (*first).to_string() };
                }
            });
            if let Origin::Bookmark { map, name } = &mut p.origin {
                // The box cuts its text at the width of its row, so the row is held to the box's width.
                let list = ui.horizontal(|ui| {
                    ui.set_max_width(ui.available_width().min(BOOKMARK_LIST_WIDTH));
                    egui::ComboBox::from_id_salt("panel_bookmark").selected_text(name.as_str()).truncate().show_ui(ui, |ui| {
                        for mark in &marks {
                            // Picked from the list of the map in view: it is that map's now.
                            if ui.selectable_label(name == mark, *mark).clicked() {
                                (*map, *name) = (MapOwner::of(s), (*mark).to_string());
                            }
                        }
                    })
                });
                let label = named(tl!("Bookmark"));
                list.inner.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, &label));
            } else {
                coordinate_fields(ui, &mut p.coords, "", 1.0, Some(&panel));
            }
            if let Err(why) = p.held(s) {
                ui.add(egui::Label::new(egui::RichText::new(why).color(ui.visuals().warn_fg_color)).wrap());
            }
            egui::Grid::new("publication_wizard_panel_texts").num_columns(2).spacing(egui::vec2(8.0, 4.0)).show(ui, |ui| {
                let label = ui.label(tl!("Label"));
                let name = named(tl!("Label"));
                label.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &name));
                ui.add(
                    egui::TextEdit::singleline(&mut p.label)
                        .id_salt("panel_label")
                        .char_limit(PUBLICATION_MAX_PANEL_LABEL)
                        .desired_width(field_width(ui)),
                )
                .labelled_by(label.id);
                ui.end_row();
                // The field refuses what is past its limit without a word, so it says it as the
                // Texts step does, once the limit is reached.
                if p.label.chars().count() >= PUBLICATION_MAX_PANEL_LABEL {
                    ui.label("");
                    let max = PUBLICATION_MAX_PANEL_LABEL.to_string();
                    let note = i18n::fmt("Each field takes at most {limit} characters.", &[("limit", &max)]);
                    ui.add(egui::Label::new(egui::RichText::new(note).small().weak()).wrap());
                    ui.end_row();
                }
                ui.label("");
                ui.horizontal(|ui| {
                    let on = ui.checkbox(&mut p.scale_on, tl!("Scale"));
                    let name = named(tl!("Scale"));
                    let selected = p.scale_on;
                    on.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, selected, &name));
                    ui.add_enabled_ui(p.scale_on, |ui| {
                        let r = ui
                            .add(
                                egui::DragValue::new(&mut p.scale)
                                    .prefix("1:")
                                    .range(MIN_FRAME_SCALE..=MAX_FRAME_SCALE)
                                    .speed(100.0)
                                    .max_decimals(0),
                            )
                            .labelled_by(on.id);
                        // Dragging rounds the value, typing doesn't: whole denominators, as the field shows them and the
                        // review and the command take them.
                        if r.changed() {
                            p.scale = p.scale.round();
                        }
                    });
                });
                ui.end_row();
            });
            ui.add_space(6.0);
        });
    }
    if let Some(at) = remove {
        d.panels.remove(at);
    }
}

#[cfg(test)]
mod tests {
    use super::super::harness::*;
    use super::*;
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    use rustgis_engine::map::layout::{ElementKind, MAX_FRAME_SCALE, MIN_FRAME_SCALE};

    type Wizard = egui_kittest::Harness<'static, RustGisApp>;

    /// The wizard on `step`, in a mosaic, after `prepare`.
    fn wizard_on(step: Step, prepare: impl FnOnce(&mut RustGisApp)) -> Wizard {
        let mut app = app();
        open(&mut app);
        prepare(&mut app);
        let d = app.dialogs.publication.as_mut().unwrap();
        d.style = "mosaic".into();
        d.step = step;
        harness(app)
    }

    /// The window dragged taller, so more than one panel is in view.
    fn taller(h: &mut Wizard) {
        let corner = h.get_by_role_and_label(Role::Window, "Layout Wizard").rect().right_bottom() - egui::vec2(1.0, 1.0);
        let by = egui::vec2(0.0, 450.0);
        h.hover_at(corner);
        h.run_steps(2);
        h.drag_at(corner);
        h.run_steps(2);
        h.hover_at(corner + by);
        h.run_steps(2);
        h.drop_at(corner + by);
        h.run_steps(4);
    }

    fn draft(h: &Wizard) -> &Draft {
        h.state().dialogs.publication.as_ref().expect("the wizard is open")
    }

    fn panels_of(h: &Wizard) -> &[PanelDraft] {
        &draft(h).panels
    }

    fn panel(sides: [f64; 4]) -> PanelDraft {
        PanelDraft { id: 0, coords: sides.into(), origin: Origin::Coordinates, label: String::new(), scale_on: false, scale: 25_000.0 }
    }

    /// The panels step comes after the style step on a mosaic sheet only, and a figure never has it.
    #[test]
    fn only_a_mosaic_sheet_has_the_panels_step() {
        let app = app();
        let mut d = Draft::new(&app.session);
        assert!(!d.steps().contains(&Step::Panels), "classic");
        d.style = "mosaic".into();
        let steps = d.steps();
        let at = steps.iter().position(|s| *s == Step::Style).unwrap();
        assert_eq!(steps[at + 1], Step::Panels);
        assert_eq!(steps.len(), 10);
        d.size = "figure-1col".into();
        assert!(!d.steps().contains(&Step::Panels), "a figure takes no style");
    }

    /// Next and Back go Style → Panels → Elements and back on a mosaic sheet.
    #[test]
    fn next_and_back_walk_through_the_panels_step() {
        let mut h = wizard_on(Step::Style, |_| {});
        for want in [Step::Panels, Step::Elements] {
            click(&mut h, "Next");
            assert_eq!(step(&h), want);
        }
        for want in [Step::Panels, Step::Style] {
            click(&mut h, "Back");
            assert_eq!(step(&h), want);
        }
    }

    /// A panel keeps its own identity as others are added and removed, so what egui keeps for its
    /// widgets (the label's undo history) stays with it: the ids are distinct, and a panel that
    /// survives a removal above it keeps its id.
    #[test]
    fn a_panel_keeps_its_id_as_others_come_and_go() {
        let mut h = wizard_on(Step::Panels, |_| {});
        taller(&mut h);
        for _ in 0..2 {
            h.get_by_role_and_label(Role::Button, "Add panel").click();
            h.run_steps(4);
        }
        let ids = |h: &Wizard| panels_of(h).iter().map(|p| p.id).collect::<Vec<_>>();
        let before = ids(&h);
        assert_eq!(before.len(), 3);
        assert!(before.iter().enumerate().all(|(at, id)| !before[..at].contains(id)), "{before:?}");
        h.get_by_role_and_label(Role::Button, "Remove panel 1").click();
        h.run_steps(4);
        assert_eq!(ids(&h), before[1..], "the survivors keep theirs");
        h.get_by_role_and_label(Role::Button, "Add panel").click();
        h.run_steps(4);
        let after = ids(&h);
        assert_eq!(after.len(), 3);
        assert!(!before.contains(&after[2]), "a new panel takes an id no panel had: {after:?}");
    }

    /// What egui keeps of a label (its undo history) follows its panel when a panel above is
    /// removed: Undo takes back what was typed in it, not nothing, and not another panel's text.
    #[test]
    fn a_labels_undo_follows_its_panel_when_one_above_is_removed() {
        let mut h = wizard_on(Step::Panels, |_| {});
        taller(&mut h);
        h.get_by_role_and_label(Role::Button, "Add panel").click();
        h.run_steps(4);
        h.get_by_role_and_label(Role::TextInput, "Panel 2: Label").click();
        h.run_steps(4);
        h.event(egui::Event::Text("abc".into()));
        h.run_steps(12);
        assert_eq!(panels_of(&h)[1].label, "abc");
        h.get_by_role_and_label(Role::Button, "Remove panel 1").click();
        h.run_steps(4);
        let only = h.get_by_role_and_label(Role::TextInput, "Panel 1: Label");
        only.click();
        h.run_steps(4);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
        h.run_steps(4);
        assert_eq!(panels_of(&h)[0].label, "", "Undo takes back what was typed in this label");
    }

    /// What is sent: `panels` on a mosaic only, each panel an `extent`, a label with its spaces
    /// joined and a scale when they are set; a draft that keeps panels sends none on another style.
    #[test]
    fn a_mosaic_sends_its_panels_and_another_style_sends_none() {
        let app = app();
        let mut d = Draft::new(&app.session);
        d.panels = vec![panel([-10.0, 40.0, 5.0, 50.0]), panel([1.0, 2.0, 3.0, 4.0])];
        d.panels[1].label = "  Old  \n town ".into();
        d.panels[1].scale_on = true;
        d.panels[1].scale = 50_000.0;
        assert!(d.params().get("panels").is_none(), "classic");
        d.style = "mosaic".into();
        assert_eq!(
            d.params()["panels"],
            json!([{"extent": [-10.0, 40.0, 5.0, 50.0]}, {"extent": [1.0, 2.0, 3.0, 4.0], "label": "Old town", "scale": 50_000.0}])
        );
        d.panels[1].label = " \n ".into();
        d.panels[1].scale_on = false;
        assert_eq!(d.params()["panels"][1], json!({"extent": [1.0, 2.0, 3.0, 4.0]}), "blank label and unchecked scale");
        d.style = "poster".into();
        assert!(d.params().get("panels").is_none());
        d.style = "mosaic".into();
        d.size = "figure-1col".into();
        assert!(d.params().get("panels").is_none(), "a figure");
    }

    /// The first panel starts on the view in degrees: also on a map in a projected system (the
    /// command takes `panels` in degrees), and the whole Earth on the globe, which has no view box.
    #[test]
    fn the_first_panel_starts_on_the_view_in_degrees() {
        let app = app();
        let view = super::super::map::framed(rustgis_engine::cmd::workspace::view_extent(&app.session)).unwrap();
        let d = Draft::new(&app.session);
        assert_eq!(d.panels.len(), 1);
        let got = d.panels[0].coords.sides;
        assert!(d.panels[0].coords.crs.is_none());
        assert!(got.iter().zip(view).all(|(a, b)| (a - b).abs() <= 1e-5), "{got:?} {view:?}");
        let mut utm = self::app();
        utm.run("map.projection", json!({"type": "EPSG:32630"})).unwrap();
        let d = Draft::new(&utm.session);
        let got = d.panels[0].coords.sides;
        // The view's box in degrees, not the map's metres cut to the Earth: those would sit on
        // the ±180 edge, out of order.
        let view = super::super::map::framed(rustgis_engine::cmd::workspace::view_extent(&utm.session)).unwrap();
        assert!(got.iter().zip(view).all(|(a, b)| (a - b).abs() <= 1e-5), "{got:?} {view:?}");
        assert!(got[0] > -180.0 && got[2] < 180.0 && super::super::map::ordered(got), "{got:?}");
        let mut globe = self::app();
        globe.session.map_mut().projection = rustgis_engine::map::Projection::Globe;
        assert_eq!(Draft::new(&globe.session).panels[0].coords.sides, [-180.0, -90.0, 180.0, 90.0]);
    }

    /// The step shows each panel's four sides, its label and its scale, with Add and Remove.
    #[test]
    fn the_step_has_each_panels_fields_and_adds_and_removes_panels() {
        let mut h = wizard_on(Step::Panels, |_| {});
        for field in ["West", "East", "South", "North"] {
            h.get_by_role_and_label(Role::SpinButton, &format!("Panel 1: {field}"));
        }
        h.get_by_role_and_label(Role::TextInput, "Panel 1: Label");
        h.get_by_role_and_label(Role::CheckBox, "Panel 1: Scale");
        taller(&mut h);
        assert!(h.get_by_role_and_label(Role::Button, "Remove panel 1").accesskit_node().is_disabled(), "the only one stays");
        for n in 2..=PUBLICATION_MAX_PANELS {
            h.get_by_role_and_label(Role::Button, "Add panel").click();
            h.run_steps(4);
            assert_eq!(panels_of(&h).len(), n);
        }
        assert!(h.get_by_role_and_label(Role::Button, "Add panel").accesskit_node().is_disabled(), "six at most");
        for n in 1..=PUBLICATION_MAX_PANELS {
            h.get_by_role_and_label(Role::SpinButton, &format!("Panel {n}: West"));
        }
        h.get_by_role_and_label(Role::Button, "Remove panel 1").click();
        h.run_steps(4);
        assert_eq!(panels_of(&h).len(), 5);
        assert!(!h.get_by_role_and_label(Role::Button, "Add panel").accesskit_node().is_disabled());
    }

    /// Each panel's fields are its own: a label typed in the second is not the first's.
    #[test]
    fn a_panels_fields_are_its_own() {
        let mut h = wizard_on(Step::Panels, |a| {
            let d = a.dialogs.publication.as_mut().unwrap();
            d.panels = vec![panel([0.0, 0.0, 1.0, 1.0]), panel([2.0, 2.0, 3.0, 3.0])];
            d.panels[1].id = 1;
            d.next_panel = 2;
        });
        taller(&mut h);
        h.get_by_role_and_label(Role::TextInput, "Panel 2: Label").click();
        h.run_steps(4);
        h.event(egui::Event::Text("Harbour".into()));
        h.run_steps(4);
        assert_eq!((panels_of(&h)[0].label.as_str(), panels_of(&h)[1].label.as_str()), ("", "Harbour"));
    }

    /// A label that reaches its most characters says so, as the Texts step's fields do, and a
    /// shorter one says nothing.
    #[test]
    fn a_label_at_its_limit_says_so() {
        let said = format!("Each field takes at most {PUBLICATION_MAX_PANEL_LABEL} characters.");
        let mut h = wizard_on(Step::Panels, |_| {});
        assert!(h.query_by_label(&said).is_none());
        h.state_mut().dialogs.publication.as_mut().unwrap().panels[0].label = "x".repeat(PUBLICATION_MAX_PANEL_LABEL);
        h.run_steps(4);
        assert!(h.query_by_label(&said).is_some());
    }

    /// The scale sent is the one the review shows: a fraction typed is rounded in both.
    #[test]
    fn the_scale_sent_is_the_one_the_review_shows() {
        let app = app();
        let mut d = Draft::new(&app.session);
        d.style = "mosaic".into();
        d.panels[0].scale_on = true;
        d.panels[0].scale = 25_000.6;
        assert_eq!(d.params()["panels"][0]["scale"], json!(25_001.0));
        assert!(d.panels[0].line(1, &app.session).ends_with(" · 1:25001"));
    }

    /// A scale typed with a fraction is kept whole, as the step shows it and the review and the
    /// command take it.
    #[test]
    fn a_scale_typed_with_a_fraction_is_kept_whole() {
        let mut h = wizard_on(Step::Panels, |a| a.dialogs.publication.as_mut().unwrap().panels[0].scale_on = true);
        h.get_by_role_and_label(Role::SpinButton, "Panel 1: Scale").click();
        h.run_steps(4);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.event(egui::Event::Text("25000.5".into()));
        h.run_steps(4);
        h.key_press(egui::Key::Enter);
        h.run_steps(4);
        assert_eq!(panels_of(&h)[0].scale, 25_001.0);
    }

    /// A label takes the engine's most characters, and a scale is checked to be set, then holds a
    /// value the command takes.
    #[test]
    fn the_label_and_the_scale_stay_within_what_the_command_takes() {
        let mut h = wizard_on(Step::Panels, |_| {});
        let label = h.get_by_role_and_label(Role::TextInput, "Panel 1: Label");
        label.click();
        h.run_steps(4);
        h.event(egui::Event::Text("x".repeat(PUBLICATION_MAX_PANEL_LABEL + 20)));
        h.run_steps(4);
        assert_eq!(panels_of(&h)[0].label.chars().count(), PUBLICATION_MAX_PANEL_LABEL);
        assert!(!panels_of(&h)[0].scale_on);
        h.get_by_role_and_label(Role::CheckBox, "Panel 1: Scale").click();
        h.run_steps(4);
        assert!(panels_of(&h)[0].scale_on && (MIN_FRAME_SCALE..=MAX_FRAME_SCALE).contains(&panels_of(&h)[0].scale));
        h.get_by_role_and_label(Role::SpinButton, "Panel 1: Scale").click();
        h.run_steps(4);
        h.event(egui::Event::Text("999999999999999".into()));
        h.run_steps(4);
        let scale = panels_of(&h)[0].scale;
        assert!((MIN_FRAME_SCALE..=MAX_FRAME_SCALE).contains(&scale), "{scale}");
    }

    /// A panel whose sides are out of order is said in its step, is none in the review and stops
    /// Create, saying which; the others are left as they are.
    #[test]
    fn a_panel_out_of_order_is_said_in_the_step_the_review_and_create() {
        let wrong = |a: &mut RustGisApp| {
            let d = a.dialogs.publication.as_mut().unwrap();
            d.panels = vec![panel([0.0, 0.0, 1.0, 1.0]), panel([5.0, 0.0, 3.0, 1.0])];
        };
        let h = wizard_on(Step::Panels, wrong);
        assert_eq!(h.get_all_by_label("West must be less than East, and South less than North.").count(), 1, "only the second");
        let mut h = wizard_on(Step::Review, wrong);
        assert!(h.query_by_label_contains("2. (none)").is_some(), "the review");
        let before = h.state().session.project.layouts.len();
        let said = h.state().session.notice_mark();
        click(&mut h, "Create");
        let app = h.state();
        assert_eq!(app.session.project.layouts.len(), before);
        assert_eq!(app.session.notice_mark(), said + 1);
        assert_eq!(app.dialogs.open, Some("publicationWizard"));
        assert_eq!(
            panels_held(&app.session, &draft(&h).panels),
            Err("Panel 2: West must be less than East, and South less than North.".to_string())
        );
    }

    /// On a mosaic the map step's View is the area around the panels, and the review says so; on
    /// another style, or with another pick, it reads as it did.
    #[test]
    fn the_view_is_around_the_panels_on_a_mosaic() {
        let h = wizard_on(Step::Map, |_| {});
        assert!(h.query_by_role_and_label(Role::RadioButton, "Around the panels").is_some());
        assert!(h.query_by_role_and_label(Role::RadioButton, "View").is_none());
        let mut h = wizard_on(Step::Review, |_| {});
        assert!(h.query_by_label("Around the panels").is_some());
        h.state_mut().dialogs.publication.as_mut().unwrap().style = "classic".into();
        h.run_steps(4);
        assert!(h.query_by_label("The view").is_some());
        assert!(h.query_by_label("Around the panels").is_none());
        let mut h = wizard_on(Step::Review, |a| a.dialogs.publication.as_mut().unwrap().area = Area::Coordinates);
        h.state_mut().dialogs.publication.as_mut().unwrap().coords = Some([0.0, 0.0, 1.0, 1.0].into());
        h.run_steps(4);
        assert!(h.query_by_label("Around the panels").is_none(), "an area picked is not the panels'");
    }

    /// The review lists each panel on its line: its sides, its label and its scale.
    #[test]
    fn the_review_lists_the_panels() {
        let h = wizard_on(Step::Review, |a| {
            let d = a.dialogs.publication.as_mut().unwrap();
            d.panels = vec![panel([0.0, 1.0, 2.0, 3.0]), panel([4.0, 5.0, 6.0, 7.0])];
            d.panels[1].label = "Old  town".into();
            d.panels[1].scale_on = true;
            d.panels[1].scale = 25_000.0;
        });
        assert_eq!(h.get_all_by_label("Panels").count(), 2, "the step's name and the row's");
        h.get_by_label("1. West 0, South 1, East 2, North 3\n2. West 4, South 5, East 6, North 7 · Old town · 1:25000");
    }

    /// Create makes the mosaic: a key map and a frame for each panel.
    #[test]
    fn create_makes_a_mosaic_with_a_frame_for_each_panel() {
        let mut h = wizard_on(Step::Review, |a| {
            let d = a.dialogs.publication.as_mut().unwrap();
            d.panels = vec![panel([-10.0, 35.0, 0.0, 45.0]), panel([100.0, 10.0, 120.0, 30.0])];
        });
        click(&mut h, "Create");
        let l = h.state().session.project.layouts.last().expect("a layout is made");
        let panel_frames =
            l.elements.iter().filter(|e| matches!(e.kind, ElementKind::MapFrame { .. }) && e.name.starts_with("Panel ")).count();
        assert_eq!(panel_frames, 2, "a frame for each panel");
        assert_eq!(h.state().dialogs.open, None);
    }

    /// The map's bookmarks, by name, after the ones a new map starts with (its own "World") are
    /// removed.
    fn add_marks(a: &mut RustGisApp, names: &[&str]) {
        clear_marks(a);
        for n in names {
            a.run("bookmark.add", json!({"name": n})).unwrap();
        }
    }

    /// A panel on the bookmark `name` of the map in view now.
    fn on_mark(a: &RustGisApp, name: &str) -> PanelDraft {
        PanelDraft { origin: Origin::Bookmark { map: MapOwner::of(&a.session), name: name.into() }, ..panel([0.0, 0.0, 1.0, 1.0]) }
    }

    fn clear_marks(a: &mut RustGisApp) {
        let names: Vec<String> = a.session.map().bookmarks.iter().map(|b| b.name.clone()).collect();
        for n in names {
            a.run("bookmark.remove", json!({"name": n})).unwrap();
        }
    }

    fn radio<'a>(h: &'a Wizard, name: &'a str) -> egui_kittest::Node<'a> {
        h.get_by_role_and_label(Role::RadioButton, name)
    }

    fn is_on(n: &egui_kittest::Node<'_>) -> bool {
        n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
    }

    /// A map with no bookmarks has nothing to pick: the radio is off, and the panel stays on
    /// its coordinates.
    #[test]
    fn a_map_without_bookmarks_offers_no_bookmark() {
        let h = wizard_on(Step::Panels, clear_marks);
        assert!(radio(&h, "Panel 1: Bookmark").accesskit_node().is_disabled());
        assert!(is_on(&radio(&h, "Panel 1: Coordinates")));
        assert_eq!(panels_of(&h)[0].origin, Origin::Coordinates);
    }

    /// Bookmark starts on the first bookmark and sends it by name; Coordinates takes the panel
    /// back to what was typed.
    #[test]
    fn a_panel_picks_a_bookmark_and_goes_back_to_its_coordinates() {
        let mut h = wizard_on(Step::Panels, |a| {
            add_marks(a, &["Old town", "Harbour"]);
            a.dialogs.publication.as_mut().unwrap().panels = vec![panel([2.0, 3.0, 4.0, 5.0])];
        });
        radio(&h, "Panel 1: Bookmark").click();
        h.run_steps(4);
        let owner = MapOwner::of(&h.state().session);
        assert_eq!(panels_of(&h)[0].origin, Origin::Bookmark { map: owner, name: "Old town".into() });
        assert_eq!(draft(&h).sent(&h.state().session)["panels"], json!([{"bookmark": "Old town"}]));
        assert!(h.query_by_label_contains("West").is_none(), "the sides are not asked for");
        radio(&h, "Panel 1: Coordinates").click();
        h.run_steps(4);
        assert_eq!(panels_of(&h)[0].origin, Origin::Coordinates);
        assert_eq!(panels_of(&h)[0].coords.sides, [2.0, 3.0, 4.0, 5.0], "what was typed is kept");
        assert_eq!(draft(&h).sent(&h.state().session)["panels"], json!([{"extent": [2.0, 3.0, 4.0, 5.0]}]));
    }

    /// Panels are their own: one on a bookmark and another on coordinates each send their kind,
    /// with the label and the scale as before.
    #[test]
    fn panels_on_a_bookmark_and_on_coordinates_send_each_their_own() {
        let h = wizard_on(Step::Review, |a| {
            add_marks(a, &["Old town"]);
            let mut first = on_mark(a, "Old town");
            first.label = "Centre".into();
            first.scale_on = true;
            let d = a.dialogs.publication.as_mut().unwrap();
            d.panels = vec![first, panel([4.0, 5.0, 6.0, 7.0])];
        });
        assert_eq!(
            draft(&h).sent(&h.state().session)["panels"],
            json!([{"bookmark": "Old town", "label": "Centre", "scale": 25000.0}, {"extent": [4.0, 5.0, 6.0, 7.0]}])
        );
        h.get_by_label("1. Bookmark \"Old town\" · Centre · 1:25000\n2. West 4, South 5, East 6, North 7");
    }

    /// A bookmark that is gone, renamed, or of another map or project is said in the step, is none
    /// in the review and stops Create, saying which.
    #[test]
    fn a_bookmark_that_is_no_longer_there_is_said_in_the_step_the_review_and_create() {
        const GONE: &str = "The bookmark is no longer in the map (deleted or renamed): pick another.";
        const SWITCHED: &str = "The map was switched or renamed since the bookmark was picked: pick it again.";
        type Change = fn(&mut RustGisApp);
        let cases: [(&str, Change, &str); 5] = [
            ("deleted", |a| a.run("bookmark.remove", json!({"name": "Old town"})).map(drop).unwrap(), GONE),
            ("renamed", |a| a.run("bookmark.rename", json!({"name": "Old town", "newName": "Centre"})).map(drop).unwrap(), GONE),
            ("the map in view renamed", |a| a.run("map.rename", json!({"name": "Renamed"})).map(drop).unwrap(), SWITCHED),
            (
                "another project with a bookmark of that name",
                |a| {
                    let name = a.session.map().name.clone();
                    a.run("project.new", json!({})).unwrap();
                    a.run("map.rename", json!({"name": name})).unwrap();
                    add_marks(a, &["Old town"]);
                },
                SWITCHED,
            ),
            (
                "another map with a bookmark of that name",
                |a| {
                    a.run("map.new", json!({"name": "Other"})).unwrap();
                    add_marks(a, &["Old town"]);
                },
                SWITCHED,
            ),
        ];
        for (case, change, why) in cases {
            let mut app = app();
            add_marks(&mut app, &["Old town"]);
            let first = on_mark(&app, "Old town");
            change(&mut app);
            open(&mut app);
            let d = app.dialogs.publication.as_mut().unwrap();
            d.style = "mosaic".into();
            d.panels = vec![panel([0.0, 0.0, 1.0, 1.0]), first];
            d.step = Step::Panels;
            let h = harness(app);
            assert_eq!(h.get_all_by_label(why).count(), 1, "{case}: said in the step, in that panel only");
            let mut app = h.into_state();
            app.dialogs.publication.as_mut().unwrap().step = Step::Review;
            let mut h = harness(app);
            assert!(h.query_by_label_contains("2. (none)").is_some(), "{case}: the review");
            let before = h.state().session.project.layouts.len();
            let said = h.state().session.notice_mark();
            click(&mut h, "Create");
            let app = h.state();
            assert_eq!(app.session.project.layouts.len(), before, "{case}");
            assert_eq!(app.session.notice_mark(), said + 1, "{case}");
            assert_eq!(app.dialogs.open, Some("publicationWizard"), "{case}");
            assert_eq!(panels_held(&app.session, &draft(&h).panels), Err(format!("Panel 2: {why}")), "{case}");
        }
    }

    /// A map left with no bookmarks keeps the panel on Bookmark, with its warning, and Coordinates
    /// takes it back.
    #[test]
    fn a_map_left_without_bookmarks_still_lets_the_panel_go_back() {
        let mut h = wizard_on(Step::Panels, |a| {
            add_marks(a, &["Old town"]);
            let p = on_mark(a, "Old town");
            a.run("bookmark.remove", json!({"name": "Old town"})).unwrap();
            a.dialogs.publication.as_mut().unwrap().panels = vec![p];
        });
        assert!(is_on(&radio(&h, "Panel 1: Bookmark")));
        h.get_by_label("The bookmark is no longer in the map (deleted or renamed): pick another.");
        radio(&h, "Panel 1: Coordinates").click();
        h.run_steps(4);
        assert_eq!(panels_of(&h)[0].origin, Origin::Coordinates);
        assert!(h.query_by_label("The bookmark is no longer in the map (deleted or renamed): pick another.").is_none());
    }

    /// Another bookmark picked from the list is the one sent.
    #[test]
    fn another_bookmark_picked_from_the_list_is_the_one_sent() {
        let mut h = wizard_on(Step::Panels, |a| {
            add_marks(a, &["Old town", "Harbour"]);
            let p = on_mark(a, "Old town");
            a.dialogs.publication.as_mut().unwrap().panels = vec![p];
        });
        h.get_by_role_and_label(Role::ComboBox, "Panel 1: Bookmark").click();
        h.run_steps(4);
        h.get_by_label("Harbour").click();
        h.run_steps(4);
        assert_eq!(draft(&h).sent(&h.state().session)["panels"], json!([{"bookmark": "Harbour"}]));
    }

    /// The sides a panel keeps while it is on a bookmark aren't sent, so they aren't checked.
    #[test]
    fn the_sides_kept_behind_a_bookmark_are_not_checked() {
        let mut app = app();
        add_marks(&mut app, &["Old town"]);
        let p = PanelDraft { coords: [5.0, 0.0, 3.0, 1.0].into(), ..on_mark(&app, "Old town") };
        assert_eq!(panels_held(&app.session, &[p]), Ok(()));
    }

    /// A bookmark's name at its longest is cut in the list's box, which stays one line inside the
    /// window, as the Map step's layer list.
    #[test]
    fn a_long_bookmark_name_is_cut_in_its_list() {
        let list = |name: &str| {
            let h = wizard_on(Step::Panels, |a| {
                add_marks(a, &[name]);
                let p = on_mark(a, name);
                a.dialogs.publication.as_mut().unwrap().panels = vec![p];
            });
            h.get_by_role_and_label(Role::ComboBox, "Panel 1: Bookmark").rect()
        };
        let (short, long) = (list("Old town"), list("Old town of the harbour ".repeat(5).trim()));
        assert_eq!(long.height(), short.height(), "{long:?}");
        assert!(long.width() <= BOOKMARK_LIST_WIDTH, "{long:?}");
    }

    /// Create makes the mosaic with a frame for a panel on a bookmark too.
    #[test]
    fn create_makes_a_frame_for_a_panel_on_a_bookmark() {
        let mut h = wizard_on(Step::Review, |a| {
            add_marks(a, &["Old town"]);
            let p = on_mark(a, "Old town");
            a.dialogs.publication.as_mut().unwrap().panels = vec![p];
        });
        click(&mut h, "Create");
        let l = h.state().session.project.layouts.last().expect("a layout is made");
        let frames = l.elements.iter().filter(|e| matches!(e.kind, ElementKind::MapFrame { .. }) && e.name.starts_with("Panel ")).count();
        assert_eq!(frames, 1);
    }
}
