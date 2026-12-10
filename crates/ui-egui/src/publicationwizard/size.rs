//! The wizard's size step.
use super::*;

/// The size step: a sheet on any page size New Layout offers, turned as asked, or a figure.
pub(super) fn size_step(ui: &mut egui::Ui, d: &mut Draft) {
    let previous = d.size.clone();
    let accent = Tokens::get(ui.ctx()).accent;
    let chosen_accent = d.chosen_accent(accent);
    egui::Grid::new("publication_wizard_size").num_columns(2).spacing(egui::vec2(8.0, 8.0)).show(ui, |ui| {
        let label = ui.label(tl!("Size"));
        egui::ComboBox::from_id_salt("publication_wizard_size_pick")
            .selected_text(size_label(&d.size))
            .width(field_width(ui))
            .show_ui(ui, |ui| {
                for (id, ..) in PAGES {
                    ui.selectable_value(&mut d.size, (*id).to_string(), size_label(id));
                }
                ui.separator();
                for p in PUBLICATION_PROFILES.iter().filter(|p| !p.sheet) {
                    ui.selectable_value(&mut d.size, p.id.to_string(), size_label(p.id));
                }
            })
            .response
            .labelled_by(label.id);
        ui.end_row();
        let slide = rustgis_engine::map::layout::is_slide_page(&d.size);
        let previous_default = if rustgis_engine::map::layout::is_slide_page(&previous) { "panel" } else { "classic" };
        if d.size != previous && !d.style_chosen && d.style == previous_default {
            d.style = if slide { "panel" } else { "classic" }.into();
            if d.accent.is_some() && chosen_accent.is_none() {
                d.accent = Some(style_accent(&d.style, accent));
            }
        }
        // Slides display a fixed orientation without overwriting the choice used by paper.
        let orientation_enabled = !d.figure() && !slide;
        let mut slide_orientation = Orientation::Landscape;
        let orientation = if slide { &mut slide_orientation } else { &mut d.orientation };
        ui.label(tl!("Orientation"));
        ui.add_enabled_ui(orientation_enabled, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.radio_value(orientation, Orientation::Auto, tl!("Auto")).on_hover_text(tl!("The way the map comes out larger."));
                ui.radio_value(orientation, Orientation::Portrait, tl!("Portrait"));
                ui.radio_value(orientation, Orientation::Landscape, tl!("Landscape"));
            });
        });
        ui.end_row();
    });
    if rustgis_engine::map::layout::is_slide_page(&d.size) {
        ui.label(tl!("Slide presets are landscape only."));
    }
    if d.figure() {
        figure_note(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::harness::*;
    use super::*;

    #[test]
    fn visiting_slides_preserves_each_paper_orientation() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        for (orientation, expected) in
            [(Orientation::Auto, "a4"), (Orientation::Portrait, "a4-portrait"), (Orientation::Landscape, "a4-landscape")]
        {
            let mut app = app();
            open(&mut app);
            app.dialogs.publication.as_mut().unwrap().orientation = orientation;
            let mut h = harness(app);
            for size in ["slide-16x9", "slide-4x3", "figure-1col", "a4"] {
                h.get_by_role(Role::ComboBox).click();
                h.run_steps(4);
                h.get_by_label(&size_label(size)).scroll_to_me();
                h.run_steps(4);
                h.get_by_label(&size_label(size)).click();
                h.run_steps(4);
            }
            let d = h.state().dialogs.publication.as_ref().unwrap();
            assert_eq!(d.orientation, orientation);
            assert_eq!(d.params()["profile"], expected);
        }
    }

    #[test]
    fn slide_wizard_offers_slides_and_preserves_an_explicit_style() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut app = app();
        open(&mut app);
        let mut h = harness(app);
        h.get_by_role(Role::ComboBox).click();
        h.run_steps(4);
        h.get_by_label(&size_label("slide-16x9")).scroll_to_me();
        h.run_steps(4);
        h.get_by_label(&size_label("slide-16x9")).click();
        h.run_steps(4);
        let d = h.state().dialogs.publication.as_ref().unwrap();
        assert_eq!(d.style, "panel");
        assert_eq!(d.params()["profile"], "slide-16x9");
        assert_eq!(d.orientation, Orientation::Auto);
        assert!(h.get_by_label("Portrait").accesskit_node().is_disabled());
        h.state_mut().dialogs.publication.as_mut().unwrap().step = Step::Style;
        h.run_steps(4);
        h.get_by_role_and_label(Role::RadioButton, "Classic").click();
        h.run_steps(4);
        h.state_mut().dialogs.publication.as_mut().unwrap().step = Step::Size;
        h.run_steps(4);
        h.get_by_role(Role::ComboBox).click();
        h.run_steps(4);
        h.get_by_label(&size_label("slide-4x3")).scroll_to_me();
        h.run_steps(4);
        h.get_by_label(&size_label("slide-4x3")).click();
        h.run_steps(4);
        let d = h.state().dialogs.publication.as_ref().unwrap();
        assert_eq!(d.params()["style"], "classic");
        assert_eq!(d.params()["profile"], "slide-4x3");
    }

    #[test]
    fn slide_wizard_keeps_the_fixed_profile_despite_a_stale_orientation() {
        let mut app = app();
        open(&mut app);
        for size in ["slide-16x9", "slide-4x3"] {
            for orientation in [Orientation::Auto, Orientation::Portrait, Orientation::Landscape] {
                let d = app.dialogs.publication.as_mut().unwrap();
                d.size = size.into();
                d.orientation = orientation;
                assert_eq!(d.params()["profile"], size);
            }
        }
    }

    /// A figure is made from its size alone, through the same command, and Undo takes it away.
    #[test]
    fn a_figure_is_made_from_its_size_alone() {
        let mut app = app();
        open(&mut app);
        {
            let d = app.dialogs.publication.as_mut().unwrap();
            d.size = "figure-1col".into();
            d.subtitle = "Not drawn".into();
            d.step = Step::Review;
        }
        let before = app.session.project.layouts.len();
        let mut h = harness(app);
        click(&mut h, "Create");
        let l = h.state().session.project.layouts.last().unwrap();
        assert_eq!(h.state().session.project.layouts.len(), before + 1);
        assert!((l.width - 90.0).abs() < 0.01, "a 1-column figure: {} mm wide", l.width);
        assert_eq!(h.state().dialogs.open, None);
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        assert_eq!(h.state().session.project.layouts.len(), before);
    }
}
