//! Right-to-left display text paints rewritten, and leaves the screen in logical order.

use egui::OutputCommand;
use rustgis_engine::data::display_marks::{MARKS, RUN_END, logical};
use serde_json::json;

use super::*;
use crate::{RustGisApp, Services};

const TEMPLATE: &str = "Added: {names}";
const NAME: &str = "GeoPackage 42";

fn fa() -> Lang {
    Lang::from_code("fa").unwrap()
}

/// The sample project with the interface in Persian.
fn persian() -> RustGisApp {
    let mut app = RustGisApp::with_sample();
    app.run("ui.language", json!({"code": "fa"})).unwrap();
    set_current(fa());
    app
}

/// A message as painted, and as it must leave the screen.
fn message() -> (String, String) {
    let args = &[("names", NAME)];
    let (shown, text) = (fmt(TEMPLATE, args), fmt_raw(TEMPLATE, args));
    assert_ne!(shown, text, "the fixture must be rewritten for display");
    (shown, text)
}

fn marked(s: &str) -> bool {
    s.contains(MARKS)
}

#[test]
fn every_persian_text_comes_back_from_its_display_form() {
    let mut rewritten = 0;
    for text in fa().0.catalog().values().flat_map(|entries| entries.values()) {
        let shown = rtl::visual(text);
        if shown == *text {
            assert_eq!(logical(&shown), None);
            continue;
        }
        rewritten += 1;
        assert_eq!(logical(&shown).as_ref(), Some(text));
    }
    assert!(rewritten > 0);
}

#[test]
fn data_without_marks_is_left_alone() {
    for data in ["Cities", "رودخانه GeoPackage (2)", "پنل ygolobmyS", ""] {
        assert_eq!(logical(data), None, "{data:?}");
    }
}

#[test]
fn only_the_marked_part_of_a_composed_string_is_put_back() {
    set_current(fa());
    let (shown, text) = message();
    set_current(Lang::EN);
    let composed = format!("roads (a) · {shown} · (b) رود 12");
    assert_eq!(logical(&composed), Some(format!("roads (a) · {text} · (b) رود 12")));
}

#[test]
fn a_display_form_cut_anywhere_keeps_its_text() {
    set_current(fa());
    let (shown, _) = message();
    set_current(Lang::EN);
    let letters = |s: &str| s.chars().filter(|c| !MARKS.contains(c)).count();
    for (at, _) in shown.char_indices() {
        for piece in [&shown[..at], &shown[at..]] {
            let back = logical(piece).unwrap_or_else(|| piece.to_owned());
            assert_eq!(letters(&back), letters(piece), "{piece:?} gave {back:?}");
        }
    }
}

#[test]
fn english_text_takes_no_marks() {
    set_current(Lang::EN);
    let shown = fmt(TEMPLATE, &[("names", NAME)]);
    assert!(!marked(&shown), "{shown:?}");
    assert_eq!(logical(&shown), None);
}

#[test]
fn a_layer_buffered_from_the_map_menu_is_named_in_logical_order() {
    let mut app = persian();
    let args = &[("distance", "500 m")];
    let (shown, text) = (fmt("Buffer {distance}", args), fmt_raw("Buffer {distance}", args));
    assert_ne!(shown.replace(MARKS, ""), text, "the fixture must be rewritten for display");
    app.run("gp.bufferPoint", json!({"lon": 8.5, "lat": 47.4, "distance": 500.0, "units": "Meters", "name": shown})).unwrap();
    assert!(app.session.map().layers.iter().any(|l| l.name == text), "no layer named {text:?}");
    let saved = serde_json::to_string(&app.session.project).unwrap();
    set_current(Lang::EN);
    assert!(!marked(&saved), "the saved project holds a display mark");
}

#[test]
fn a_notice_is_kept_in_logical_order() {
    let mut app = persian();
    let (shown, text) = message();
    app.session.notify(shown.clone(), false);
    assert_eq!(app.session.notices.last().unwrap().text, text);
    app.session.notify_redacted(rustgis_engine::Session::redacted(&shown), true);
    assert_eq!(app.session.notices.last().unwrap().text, text);
    let report = app.session.diagnostics.report(rustgis_engine::data::diagnostics::Filter::All);
    set_current(Lang::EN);
    assert!(report.contains(&text) && !marked(&report), "{report}");
}

#[test]
fn a_download_is_offered_under_its_logical_name() {
    let offered = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = offered.clone();
    let mut app = persian().with_services(Services {
        download: Some(Box::new(move |name, _| {
            seen.borrow_mut().push(name.to_owned());
            Ok(())
        })),
        ..Default::default()
    });
    let (shown, text) = message();
    assert!(app.download_bytes(&format!("{shown}.csv"), Vec::new()));
    app.run_offering("project.exportLog", &format!("{shown}.jsonl"), json!({}), None).unwrap();
    set_current(Lang::EN);
    assert_eq!(*offered.borrow(), [format!("{text}.csv"), format!("{text}.jsonl")]);
}

#[test]
fn the_clipboard_and_the_window_title_get_logical_order() {
    let app = persian();
    set_current(fa());
    let (shown, text) = message();
    // No Persian font is needed to read what leaves the window.
    let mut h = egui_kittest::Harness::builder().allow_missing_glyphs().build_ui_state(
        |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            // No Persian font is needed to read what is painted.
            ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    // Set once the harness's first frames are done: only this test's frames are read.
    h.state_mut().session.project.name = shown.clone();
    h.state_mut().ui.copy_out = Some(shown);
    let mut copied = Vec::new();
    let mut titles = Vec::new();
    for _ in 0..3 {
        h.step();
        let output = h.output();
        for command in &output.platform_output.commands {
            if let OutputCommand::CopyText(s) = command {
                copied.push(s.clone());
            }
        }
        for command in output.viewport_output.values().flat_map(|v| &v.commands) {
            if let egui::ViewportCommand::Title(s) = command {
                titles.push(s.clone());
            }
        }
    }
    set_current(Lang::EN);
    assert_eq!(copied, std::slice::from_ref(&text));
    assert!(!titles.is_empty() && titles.iter().all(|t| t.starts_with(&text) && !marked(t)), "{titles:?}");
}

/// Every node egui hands a screen reader for `add_widgets`, after the plugins ran.
fn accessibility_nodes(mut add_widgets: impl FnMut(&mut egui::Ui) + 'static) -> Vec<egui::accesskit::Node> {
    // The accessibility check is off: the widgets here are bare, built to be read for names only.
    let mut h = egui_kittest::Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui(move |ui| {
        if ui.ctx().plugin_opt::<LogicalOutput>().is_none() {
            ui.ctx().add_plugin(LogicalOutput);
        }
        add_widgets(ui);
    });
    // The harness keeps the tree it was handed, which is the one the plugins already rewrote.
    h.step();
    let mut nodes = Vec::new();
    let mut pending = vec![h.kittest_state().root()];
    while let Some(node) = pending.pop() {
        nodes.push(node.data().clone());
        pending.extend(node.children());
    }
    nodes
}

fn spoken_names(nodes: &[egui::accesskit::Node]) -> Vec<&str> {
    // A text run is the painted galley, which the screen reader does not take as a name (the
    // runs of a selectable label stay as painted: a known gap, see `logical_names`).
    nodes.iter().filter(|n| n.role() != egui::accesskit::Role::TextRun).flat_map(|n| [n.label(), n.value()]).flatten().collect()
}

#[test]
fn a_screen_reader_gets_names_in_logical_order() {
    set_current(fa());
    let (shown, text) = message();
    let (composed, composed_text) = (format!("Icechunk \u{b7} {shown}"), format!("Icechunk \u{b7} {text}"));
    let widgets = (shown.clone(), composed.clone());
    let nodes = accessibility_nodes(move |ui| {
        let _ = ui.button(&widgets.0);
        let _ = ui.radio(false, &widgets.1);
        ui.label(&widgets.0);
    });
    set_current(Lang::EN);
    let names = spoken_names(&nodes);
    for want in [&text, &composed_text] {
        assert!(names.iter().any(|n| n == want), "{want:?} not in {names:?}");
    }
    assert!(!names.iter().any(|n| n == &shown || n == &composed || marked(n)), "{names:?}");
}

/// Every surface (desktop, browser, phone) runs `RustGisApp::logic` each frame; it is what
/// installs the hook the tests above exercise.
#[test]
fn the_app_installs_the_logical_output_hook() {
    let ctx = egui::Context::default();
    assert!(ctx.plugin_opt::<LogicalOutput>().is_none());
    let mut app = RustGisApp::with_sample();
    app.logic(&ctx);
    assert!(ctx.plugin_opt::<LogicalOutput>().is_some());
}

/// The description (hover text) and the placeholder (hint) are names too.
#[test]
fn a_description_and_a_placeholder_get_logical_order() {
    set_current(fa());
    let (shown, text) = message();
    let hint = shown.clone();
    let nodes = accessibility_nodes(move |ui| {
        let mut content = String::new();
        let _ = ui.button("Open").on_hover_text(&shown);
        let _ = ui.add(egui::TextEdit::singleline(&mut content).hint_text(&hint));
    });
    set_current(Lang::EN);
    let descriptions: Vec<_> = nodes.iter().filter_map(|n| n.description()).collect();
    let placeholders: Vec<_> = nodes.iter().filter_map(|n| n.placeholder()).collect();
    assert_eq!(descriptions, [text.as_str()]);
    assert_eq!(placeholders, [text.as_str()]);
}

/// What a text field holds is measured on the painted galley (character lengths, selection), so
/// it is left as painted: a known gap for a field that holds a display form.
#[test]
fn a_text_field_keeps_what_is_painted() {
    set_current(fa());
    let (shown, _) = message();
    let mut content = shown.clone();
    let nodes = accessibility_nodes(move |ui| {
        ui.text_edit_singleline(&mut content);
    });
    set_current(Lang::EN);
    let field = nodes.iter().find(|n| n.role() == egui::accesskit::Role::TextInput).expect("a text field");
    assert_eq!(field.value(), Some(shown.as_str()));
    let run = nodes.iter().find(|n| n.role() == egui::accesskit::Role::TextRun).expect("a text run");
    // A marker for the known gap: when the runs of a field are put in logical order too, this
    // changes with it.
    assert!(run.value().is_some_and(marked), "the run keeps the painted form: {:?}", run.value());
}

#[test]
fn the_marks_do_not_change_what_is_painted() {
    set_current(fa());
    let (shown, _) = message();
    set_current(Lang::EN);
    let plain = shown.replace(MARKS, "");
    assert_ne!(plain, shown, "the display form carries marks");
    let mut h = egui_kittest::Harness::builder().allow_missing_glyphs().build_ui(move |ui| {
        let width = |s: &str| {
            let galley = ui.painter().layout_no_wrap(s.to_owned(), egui::FontId::proportional(14.0), egui::Color32::WHITE);
            galley.rect.size()
        };
        assert_eq!(width(&shown), width(&plain));
    });
    h.step();
}

/// A mark with no partner, as data may hold, is neither removed nor reorders anything.
#[test]
fn a_mark_with_no_partner_is_left_where_it_is() {
    set_current(fa());
    let (shown, _) = message();
    set_current(Lang::EN);
    for mark in MARKS {
        assert_eq!(logical(&format!("abc (d){mark} def")), None, "{mark:?}");
    }
    // A run and a line whose ends were cut off stay as they are painted.
    let end = shown.rfind(RUN_END).unwrap();
    assert_eq!(logical(&shown[..end]), None);
}

/// Text the session keeps in logical order is shaped for painting in a right-to-left interface
/// only; in another one data already reads in order.
#[test]
fn kept_text_is_shaped_only_in_a_right_to_left_interface() {
    let data = "رود GeoPackage 42";
    set_current(Lang::EN);
    assert_eq!(shaped(data), data);
    set_current(fa());
    let (shown, text) = message();
    let (from_data, from_text, from_shown) = (shaped(data), shaped(&text), shaped(&shown));
    set_current(Lang::EN);
    assert_ne!(from_data, data);
    assert_eq!(from_text, shown);
    assert_eq!(from_shown, shown, "a display form is not shaped twice");
}

/// In a right-to-left interface the map name is shaped wherever it is painted: the title bar (with
/// the separator between project and map), the Layers pane's map row, the Bookmarks pane, the map's
/// and a layout's view tabs, the Browser pane's Maps and Layouts lists, and a layout map frame's
/// map picker (#5183).
#[test]
fn a_map_name_is_shaped_wherever_it_is_painted_in_a_right_to_left_interface() {
    let mut app = persian();
    let (map, layout) = ("نقشه GeoPackage", "چیدمان PDF");
    app.session.map_mut().name = map.into();
    app.run("layout.new", json!({"name": layout, "template": "map"})).unwrap();
    let frame_id = app.session.project.layouts[0]
        .elements
        .iter()
        .find(|e| matches!(e.kind, rustgis_engine::map::layout::ElementKind::MapFrame { .. }))
        .expect("map frame in template")
        .id;
    app.session.active_layout = None;
    app.run("bookmark.add", json!({"name": "Home"})).unwrap();
    app.ui.right_open.clear();
    app.ui.right = None;
    app.run("ui.pane.bookmarks", json!({})).unwrap();
    let mut h =
        egui_kittest::Harness::builder().allow_missing_glyphs().with_size(egui::vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                set_current(fa());
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(6);
    let painted_with_pos: Vec<(f32, f32, String)> = h
        .output()
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some((t.pos.x, t.pos.y, t.galley.text().to_string())),
            _ => None,
        })
        .collect();
    let painted: Vec<&str> = painted_with_pos.iter().map(|(_, _, text)| text.as_str()).collect();
    let (shown_map, shown_layout) = (shaped(map), shaped(layout));
    assert_ne!(shown_map, map);
    let count = |list: &[&str], want: &str| list.iter().filter(|t| **t == want).count();
    // Title bar: separator is its own text shape placed between the project name and the map name.
    let sep = painted_with_pos.iter().find(|(_, _, text)| text == "  —  ").expect("title bar separator");
    let title_map =
        painted_with_pos.iter().find(|(_, y, text)| text == &shown_map && (*y - sep.1).abs() < 4.0).expect("title bar map name");
    let title_proj = painted_with_pos
        .iter()
        .find(|(_, y, text)| text.starts_with("World Atlas") && (*y - sep.1).abs() < 4.0)
        .expect("title bar project name");
    assert!(title_proj.0 < sep.0 && sep.0 < title_map.0, "separator between project and map: {title_proj:?} {sep:?} {title_map:?}");
    // Title bar, Layers pane's map row, map view tab and Bookmarks pane's heading, plus layout tab.
    assert_eq!(count(&painted, &shown_map), 4, "{painted:?}");
    assert_eq!(count(&painted, &shown_layout), 1, "{painted:?}");
    assert_eq!(count(&painted, map) + count(&painted, layout), 0, "{painted:?}");

    // Switch the left pane to Browser and open Format for the layout's map frame.
    h.state_mut().run("ui.pane.catalog", json!({})).unwrap();
    h.state_mut().session.active_layout = Some(0);
    h.state_mut().layout.selected = Some(frame_id);
    h.state_mut().run("ui.pane.format", json!({})).unwrap();
    h.run_steps(6);
    let next_painted: Vec<String> = h
        .output()
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text().to_string()),
            _ => None,
        })
        .collect();
    let next_refs: Vec<&str> = next_painted.iter().map(String::as_str).collect();
    set_current(Lang::EN);
    // Title bar, Browser pane's map row, map view tab, and the map frame's Format picker.
    assert_eq!(count(&next_refs, &shown_map), 4, "{next_refs:?}");
    // Layout view tab and Browser pane's layout row.
    assert_eq!(count(&next_refs, &shown_layout), 2, "{next_refs:?}");
    assert_eq!(count(&next_refs, map) + count(&next_refs, layout), 0, "{next_refs:?}");
}

/// An error a dialog shows is redacted, which keeps it in logical order, and painted as before.
#[test]
fn a_dialog_error_is_painted_in_display_form() {
    let mut app = persian();
    set_current(fa());
    let (shown, _) = message();
    app.dialogs.info = Some(crate::serviceui::downloading("x"));
    app.landed_in_dialog(&json!({"name": "x"}), Err(&shown));
    let (service, plugin) = (app.dialogs.error.clone(), crate::plugindialog::error_shown(&shown));
    set_current(Lang::EN);
    assert_eq!(service.as_deref(), Some(shown.as_str()));
    assert_eq!(plugin, shown);
}

/// Pairs of marks that data holds, none of them around what the display code makes.
const FAKES: [&str; 3] = [
    // A line pair around text that starts left-to-right.
    "\u{2063}abc (d)\u{2062}",
    // A run with no line around it.
    "x \u{2064}ab\u{2061} y",
    // A line pair around a run of one character, which is never marked.
    "\u{2063}سلام \u{2064}a\u{2061}\u{2062}",
];

#[test]
fn a_pair_of_marks_in_data_is_left_as_it_is() {
    for data in FAKES {
        assert_eq!(logical(data), None, "{data:?}");
    }
}

#[test]
fn only_a_real_display_form_is_put_back_beside_pairs_in_data() {
    set_current(fa());
    let (shown, text) = message();
    set_current(Lang::EN);
    for fake in FAKES {
        assert_eq!(logical(&format!("{fake} {shown}")), Some(format!("{fake} {text}")));
        assert_eq!(logical(&format!("{shown}\n{fake}\nplain")), Some(format!("{text}\n{fake}\nplain")));
    }
}

/// A line that already holds a mark isn't rewritten, so it leaves the screen as it was made.
#[test]
fn a_message_around_data_with_marks_keeps_them() {
    set_current(fa());
    let args = &[("names", "a\u{2064}bc\u{2061}")];
    let (shown, text) = (fmt(TEMPLATE, args), fmt_raw(TEMPLATE, args));
    set_current(Lang::EN);
    assert_eq!(shown, text);
    assert_eq!(outgoing(&shown), text);
}

#[test]
fn a_command_and_a_notice_keep_a_pair_that_data_holds() {
    let mut app = persian();
    for (i, fake) in FAKES.into_iter().enumerate() {
        let name = format!("{i} {fake}");
        app.run("gp.bufferPoint", json!({"lon": 8.5, "lat": 47.4, "distance": 500.0, "units": "Meters", "name": name})).unwrap();
        assert!(app.session.map().layers.iter().any(|l| l.name == name), "no layer named {name:?}");
        app.session.notify(fake, false);
        assert_eq!(app.session.notices.last().unwrap().text, fake);
        app.session.notify_redacted(rustgis_engine::Session::redacted(fake), true);
        assert_eq!(app.session.notices.last().unwrap().text, fake);
    }
    set_current(Lang::EN);
}

/// The limit: data that is exactly a display form this code makes can't be told from one.
#[test]
fn data_identical_to_a_display_form_is_read_as_one() {
    let text = "سلام abc";
    assert_eq!(logical(&rtl::visual(text)).as_deref(), Some(text));
}

/// A message of digits alone is rewritten for display, and text leaving the screen puts it back.
#[test]
fn a_message_of_digits_alone_comes_back_in_logical_order() {
    assert_eq!(logical(&rtl::visual("۱۲۳")).as_deref(), Some("۱۲۳"));
}

/// A message put around a display form (a `tl!` or `fmt` result as an argument) is shaped as
/// one made of the logical parts; beside data with marks, the line stays as it was made.
#[test]
fn a_message_around_a_display_form_is_shaped_as_one() {
    set_current(fa());
    let (shown, text) = message();
    let around = |names: &str| fmt(TEMPLATE, &[("names", names)]);
    let (nested, whole) = (around(&shown), around(&text));
    let logical_whole = fmt_raw(TEMPLATE, &[("names", &text)]);
    let data = format!("{shown} {}", FAKES[0]);
    let (kept, raw) = (around(&data), fmt_raw(TEMPLATE, &[("names", &data)]));
    set_current(Lang::EN);
    assert_eq!(nested, whole);
    assert_eq!(logical(&nested), Some(logical_whole));
    assert_eq!(kept, raw);
}

/// A long line of brackets, as data may hold, comes back whole. A smoke test for a quadratic
/// walk, which would take minutes here: it has no time bound.
#[test]
fn a_long_line_of_brackets_is_read_in_one_walk() {
    let text = format!("سلام {}{}{}", "(".repeat(100_000), "]".repeat(100_000), "a)".repeat(100_000));
    assert_eq!(logical(&rtl::visual(&text)), Some(text));
}
