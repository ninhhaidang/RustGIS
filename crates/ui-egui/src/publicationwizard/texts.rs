//! The wizard's texts step.
use super::*;

/// The texts step: the title, subtitle, note, credit line, an editorial sheet's column heading, an
/// edge sheet's kicker and the headline figures of an edge or panel sheet.
pub(super) fn texts_step(ui: &mut egui::Ui, d: &mut Draft, map: &Map) {
    egui::Grid::new("publication_wizard_texts").num_columns(2).spacing(egui::vec2(8.0, 8.0)).show(ui, |ui| {
        let line = |ui: &mut egui::Ui, d: &mut Draft, label: &str, field: Field| {
            let caption = ui.label(label);
            let edit = egui::TextEdit::singleline(d.field_mut(field)).char_limit(MAX_PUBLICATION_TEXT).desired_width(field_width(ui));
            let r = ui.add(edit).labelled_by(caption.id);
            d.edited(&r, field);
            ui.end_row();
        };
        if !d.off(Field::Kicker) {
            line(ui, d, tl!("Kicker"), Field::Kicker);
        }
        let label = ui.label(tl!("Title"));
        let title = ui
            .add(
                egui::TextEdit::singleline(&mut d.title)
                    .hint_text(tl!("No title"))
                    .char_limit(MAX_PUBLICATION_TEXT)
                    .desired_width(field_width(ui)),
            )
            .labelled_by(label.id);
        d.title_typed |= title.changed();
        d.edited(&title, Field::Title);
        ui.end_row();
        line(ui, d, tl!("Subtitle"), Field::Subtitle);
        let label = ui.label(tl!("Note"));
        let note = ui
            .add(egui::TextEdit::multiline(&mut d.note).desired_rows(3).char_limit(MAX_PUBLICATION_TEXT).desired_width(field_width(ui)))
            .labelled_by(label.id);
        d.edited(&note, Field::Note);
        ui.end_row();
        let label = ui.label(tl!("Credit line"));
        let author = ui
            .add_enabled(
                !d.off(Field::Author),
                egui::TextEdit::singleline(&mut d.author)
                    .hint_text(default_credit())
                    .char_limit(MAX_PUBLICATION_TEXT)
                    .desired_width(field_width(ui)),
            )
            .labelled_by(label.id);
        d.edited(&author, Field::Author);
        ui.end_row();
        ui.label("");
        ui.checkbox(&mut d.no_author, tl!("No credit line"));
        ui.end_row();
        if d.editorial() {
            line(ui, d, tl!("Column heading"), Field::Heading(2));
        }
        if !d.off(Field::FigureValue(0)) {
            ui.label(egui::RichText::new(tl!("Headline figures")).strong());
            ui.end_row();
            for at in 0..d.figures.len() {
                let n = [("n", &*(at + 1).to_string())];
                line(ui, d, &i18n::fmt("Figure {n} value", &n), Field::FigureValue(at));
                line(ui, d, &i18n::fmt("Figure {n} label", &n), Field::FigureLabel(at));
            }
        }
    });
    statistic_menu(ui, d, map, Field::Note);
    let mut fields = vec![Field::Title, Field::Subtitle, Field::Note, Field::Author, Field::Heading(2), Field::Kicker];
    fields.extend((0..d.figures.len()).flat_map(|at| [Field::FigureValue(at), Field::FigureLabel(at)]));
    limit_note(ui, d, &fields);
}

#[cfg(test)]
mod tests {
    use super::super::sources::tests::{Wizard, at, insert_count, wizard};
    use super::harness::*;
    use super::*;
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::map::layout::ElementKind;

    /// Until the title is edited, it is the active map's name, as the menu titles a sheet: a map
    /// opened while the wizard is open titles its sheet; a title typed stays.
    #[test]
    fn the_title_follows_the_active_map_until_it_is_edited() {
        let mut app = app();
        open(&mut app);
        let mut h = harness(app);
        h.state_mut().run("map.new", json!({"name": "Rivers"})).unwrap();
        h.run_steps(2);
        assert_eq!(h.state().dialogs.publication.as_ref().unwrap().title, "Rivers");
        for _ in 0..5 {
            click(&mut h, "Next");
        }
        h.get_by_label("Title").focus();
        h.run_steps(1);
        h.get_by_label("Title").type_text(" basins");
        h.run_steps(2);
        assert_eq!(h.state().dialogs.publication.as_ref().unwrap().title, "Rivers basins");
        h.state_mut().run("map.new", json!({"name": "Lakes"})).unwrap();
        h.run_steps(2);
        assert_eq!(h.state().dialogs.publication.as_ref().unwrap().title, "Rivers basins", "typed, so kept");
    }

    /// The text fields enforce the engine's character limit (`MAX_PUBLICATION_TEXT`) and say so
    /// when a field reaches it, saying nothing on shorter text.
    #[test]
    fn texts_enforce_the_engines_character_limit_and_say_so() {
        let mut app = app();
        open(&mut app);
        app.dialogs.publication.as_mut().unwrap().step = Step::Texts;
        let mut h = harness(app);
        let limit_text = format!("Each field takes at most {MAX_PUBLICATION_TEXT} characters.");
        assert!(h.query_by_label(&limit_text).is_none(), "clean text shows no limit notice");
        // Fill Subtitle to two characters below the limit, then type five more: stopped at the limit.
        h.state_mut().dialogs.publication.as_mut().unwrap().subtitle = "x".repeat(MAX_PUBLICATION_TEXT - 2);
        h.run_steps(2);
        h.get_by_label("Subtitle").focus();
        h.run_steps(1);
        h.get_by_label("Subtitle").type_text("abcde");
        h.run_steps(2);
        let sub = &h.state().dialogs.publication.as_ref().unwrap().subtitle;
        assert_eq!(sub.chars().count(), MAX_PUBLICATION_TEXT, "capped at MAX_PUBLICATION_TEXT");
        assert!(sub.ends_with("xxab"), "kept up to the limit");
        assert!(h.query_by_label(&limit_text).is_some(), "limit notice shown at the cap");
    }

    /// The wizard on the texts step of a sheet of `style`.
    fn styled(style: &str, set: impl FnOnce(&mut Draft)) -> Wizard {
        at(Step::Texts, |d| {
            d.style = style.into();
            set(d);
        })
    }

    fn figure(value: &str, label: &str) -> (String, String) {
        (value.into(), label.into())
    }

    /// An edge sheet is asked its kicker and three figures, a panel the figures alone, the other
    /// styles neither.
    #[test]
    fn only_the_styles_that_draw_them_are_asked_a_kicker_and_figures() {
        let mut h = styled("classic", |_| {});
        for (style, kicker, figures) in [
            ("classic", false, false),
            ("banner", false, false),
            ("panel", false, true),
            ("editorial", false, false),
            ("modular", false, false),
            ("poster", false, false),
            ("edge", true, true),
        ] {
            h.state_mut().dialogs.publication.as_mut().unwrap().style = style.into();
            h.run_steps(4);
            assert_eq!(h.query_by_role_and_label(Role::TextInput, "Kicker").is_some(), kicker, "{style}");
            for n in 1..=3 {
                for what in ["value", "label"] {
                    let name = format!("Figure {n} {what}");
                    assert_eq!(h.query_by_role_and_label(Role::TextInput, &name).is_some(), figures, "{style}: {name}");
                }
            }
        }
    }

    /// Nothing typed sends none of the three; blanks count as nothing.
    #[test]
    fn an_edge_sheet_left_empty_sends_no_kicker_figures_or_paper() {
        let mut d = Draft::new(&app().session);
        d.style = "edge".into();
        for blank in ["", "   "] {
            d.kicker = blank.into();
            d.figures[0] = figure(blank, blank);
            let p = d.params();
            for key in ["kicker", "figures", "paper"] {
                assert!(p.get(key).is_none(), "{key}: {blank:?}");
            }
        }
    }

    /// The kicker and the figures go trimmed, the figures in their order with the empty ones left
    /// out, a label only where typed, and a label with no value not at all.
    #[test]
    fn the_kicker_and_figures_go_trimmed_and_in_order() {
        let mut d = Draft::new(&app().session);
        d.style = "edge".into();
        d.kicker = "  2026 census ".into();
        d.figures = [figure("  12 % ", " of land "), figure(" ", "no value"), figure("40", "")];
        let p = d.params();
        assert_eq!(p["kicker"], "2026 census");
        assert_eq!(p["figures"], json!([{"value": "12 %", "label": "of land"}, {"value": "40"}]));
    }

    /// A style that draws none of them sends none, and a panel its figures alone; they are kept
    /// for the style that takes them. A figure takes none.
    #[test]
    fn a_style_that_draws_none_is_sent_none() {
        let mut d = Draft::new(&app().session);
        d.style = "edge".into();
        d.kicker = "K".into();
        d.figures[0] = figure("1", "");
        d.style = "panel".into();
        assert!(d.params().get("kicker").is_none());
        assert_eq!(d.params()["figures"], json!([{"value": "1"}]));
        for style in ["classic", "banner", "editorial", "modular", "poster"] {
            d.style = style.into();
            assert!(d.params().get("kicker").is_none() && d.params().get("figures").is_none(), "{style}");
        }
        d.style = "edge".into();
        d.size = "figure-1col".into();
        assert_eq!(d.params(), json!({"profile": "figure-1col"}));
        d.size = "a4".into();
        assert_eq!(d.params()["kicker"], "K", "kept");
    }

    /// A statistic goes to the figure's field last focused.
    #[test]
    fn a_statistic_goes_to_the_figure_last_focused() {
        let mut h = styled("edge", |_| {});
        h.get_by_role_and_label(Role::TextInput, "Figure 2 value").focus();
        h.run_steps(2);
        // The menu is under the figures, past the foot of the window until scrolled to.
        h.get_by_label("Insert Statistic").scroll_to_me();
        h.run_steps(30);
        let token = insert_count(&mut h);
        assert_eq!(wizard(&h).figures[1].0, token);
        assert!(wizard(&h).note.is_empty());
    }

    /// A field the new style hides takes no statistic: it goes to the note.
    #[test]
    fn a_statistic_leaves_a_field_the_style_hides() {
        for (field, style) in [(Field::Kicker, "classic"), (Field::FigureValue(0), "banner")] {
            let mut h = styled(style, |d| d.targets[0] = Some(field));
            let token = insert_count(&mut h);
            assert_eq!(wizard(&h).note, token, "{field:?}");
            assert!(wizard(&h).kicker.is_empty() && wizard(&h).figures[0].0.is_empty());
        }
    }

    /// A new field at the limit is said; a hidden one full isn't.
    #[test]
    fn a_full_figure_is_said_only_while_shown() {
        let said = format!("Each field takes at most {MAX_PUBLICATION_TEXT} characters.");
        let full = "x".repeat(MAX_PUBLICATION_TEXT);
        for set in [Field::Kicker, Field::FigureValue(2), Field::FigureLabel(0)] {
            let mut h = styled("edge", |d| *d.field_mut(set) = full.clone());
            assert!(h.query_by_label(&said).is_some(), "{set:?}");
            h.state_mut().dialogs.publication.as_mut().unwrap().style = "classic".into();
            h.run_steps(4);
            assert!(h.query_by_label(&said).is_none(), "{set:?} hidden");
        }
    }

    /// Create puts the kicker, the figures and the paper on the sheet, in one step to undo.
    #[test]
    fn create_puts_the_kicker_figures_and_paper_on_the_sheet() {
        let mut h = at(Step::Review, |d| {
            d.style = "edge".into();
            d.kicker = "Census".into();
            d.figures[0] = figure("12", "towns");
            d.paper = Some(egui::Color32::from_rgb(0x1B, 0x24, 0x30));
        });
        let before = h.state().session.project.layouts.len();
        click(&mut h, "Create");
        let l = h.state().session.project.layouts.last().unwrap();
        for name in ["Kicker", "Figure 1 Value", "Figure 1 Label"] {
            assert!(l.elements.iter().any(|e| e.name == name && matches!(e.kind, ElementKind::Text { .. })), "{name}");
        }
        assert_eq!(l.paper, Some(rustgis_engine::map::Rgba::rgb(0x1B, 0x24, 0x30)), "the paper given");
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        assert_eq!(h.state().session.project.layouts.len(), before);
    }

    /// On the smallest window an edge sheet's texts scroll inside it: long figures neither widen
    /// it nor move Next.
    #[test]
    fn long_figures_leave_the_smallest_window_as_it_is() {
        let mut app = app();
        open(&mut app);
        let d = app.dialogs.publication.as_mut().unwrap();
        d.style = "edge".into();
        let long = "a long headline figure of sixty characters, or about as many".to_string();
        d.figures = [(long.clone(), long.clone()), (long.clone(), long.clone()), (long.clone(), long)];
        let mut h = harness_sized(app, egui::vec2(420.0, 360.0));
        let window = |h: &Wizard| h.get_by_role_and_label(Role::Window, "Publication Layout Wizard").rect();
        let next = |h: &Wizard| h.get_by_role_and_label(Role::Button, "Next").rect();
        let (size, at_next) = (window(&h).size(), next(&h));
        h.state_mut().dialogs.publication.as_mut().unwrap().step = Step::Texts;
        h.run_steps(6);
        assert!((window(&h).size() - size).abs().max_elem() <= 1.0, "{:?} from {size:?}", window(&h).size());
        assert_eq!(next(&h), at_next);
    }
}
