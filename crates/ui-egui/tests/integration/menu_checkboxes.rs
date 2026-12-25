//! Checkbox menus stay open for consecutive edits; choosing an action still dismisses them.
use egui_kittest::kittest::{NodeT, Queryable};
use rustgis_engine::{Project, Session, Tool, data::io::read_geojson};
use rustgis_ui_egui::RustGisApp;
use serde_json::json;

type Harness = egui_kittest::Harness<'static, RustGisApp>;

fn harness(app: RustGisApp) -> Harness {
    let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1800.0, 1200.0)).with_max_steps(64).build_ui_state(
        |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.run();
    h
}

fn empty_app() -> RustGisApp {
    RustGisApp::new(Session::new(Project::default()))
}

fn click(h: &mut Harness, label: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::Button, label).click();
    h.run();
}

fn click_map(h: &mut Harness, at: egui::Pos2) {
    h.event(egui::Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
    }
    h.run();
}

fn toggle(h: &mut Harness, label: &str) {
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, label).click();
    h.run();
    assert!(egui::Popup::is_any_open(&h.ctx), "{label} must keep its menu open");
    assert!(h.query_by_role_and_label(egui::accesskit::Role::CheckBox, label).is_some());
}

#[test]
fn basemap_stacking_stays_open_until_a_basemap_is_chosen() {
    let mut app = empty_app();
    app.run("map.addTiles", json!({"url": "https://example.test/{z}/{x}/{y}.png", "id": "existing", "name": "Existing"})).unwrap();
    let mut h = harness(app);
    click(&mut h, "Basemap");
    toggle(&mut h, "Stack on the current basemaps");
    click(&mut h, "USGS Imagery");
    let tiles = &h.state().session.map().tiles;
    assert!(tiles.iter().any(|t| t.id == "existing"), "stacking keeps the previous basemap");
    assert!(tiles.iter().any(|t| t.name == "USGS Imagery"), "the chosen basemap is added");
    assert!(!egui::Popup::is_any_open(&h.ctx), "choosing a basemap dismisses the menu");

    click(&mut h, "Basemap");
    toggle(&mut h, "Stack on the current basemaps");
    click(&mut h, "OpenFreeMap Liberty");
    let tiles = &h.state().session.map().tiles;
    assert_eq!(tiles.len(), 1, "turning stacking off restores replacement");
    assert_eq!(tiles[0].id, "openfreemap-liberty");
}

#[test]
fn basemap_tile_visibility_can_be_toggled_without_reopening() {
    let mut app = empty_app();
    app.run("map.addTiles", json!({"url": "https://example.test/{z}/{x}/{y}.png", "id": "existing", "name": "Existing"})).unwrap();
    let mut h = harness(app);
    click(&mut h, "Basemap");
    for visible in [false, true] {
        toggle(&mut h, "Show or hide");
        assert_eq!(h.state().session.map().tiles[0].visible, visible);
    }
}

#[test]
fn visual_effect_checkboxes_allow_consecutive_changes() {
    let mut app = empty_app();
    app.ui.tab = "View".into();
    let before = app.session.map().view.effects.clone();
    let mut h = harness(app);
    click(&mut h, "Visual Effect");
    toggle(&mut h, "Vignette");
    toggle(&mut h, "Edges");
    toggle(&mut h, "Stars");
    let effects = &h.state().session.map().view.effects;
    assert_eq!(effects.vignette, !before.vignette);
    assert_eq!(effects.edges, !before.edges);
    assert_eq!(effects.stars, !before.stars);
    let pos = egui::pos2(1750.0, 1100.0);
    h.event(egui::Event::PointerMoved(pos));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
    }
    h.run();
    assert!(!egui::Popup::is_any_open(&h.ctx), "an outside click still dismisses the menu");
}

#[test]
fn escape_closes_a_ribbon_menu_before_running_its_shortcut() {
    let mut app = empty_app();
    app.ui.tab = "View".into();
    app.run("tool.set", json!({"tool": "select"})).unwrap();
    let mut h = harness(app);
    click(&mut h, "Visual Effect");
    assert!(egui::Popup::is_any_open(&h.ctx), "the ribbon menu is open before Escape");

    h.key_press(egui::Key::Escape);
    h.run();
    assert_eq!(h.state().session.tool, Tool::Select, "Escape over an open menu must leave Select active");
    assert!(!egui::Popup::is_any_open(&h.ctx), "Escape closes the ribbon menu");

    h.key_press(egui::Key::Escape);
    h.run();
    assert_eq!(h.state().session.tool, Tool::Explore, "without a menu, Escape still switches to Explore");
}

#[test]
fn escape_closing_a_ribbon_menu_keeps_an_unfinished_polygon_selection() {
    let mut app = empty_app();
    app.ui.tab = "View".into();
    app.run("tool.set", json!({"tool": "selectPolygon"})).unwrap();
    let mut h = harness(app);
    let center = h.state().map.view_rect.expect("map view").0.center();
    click_map(&mut h, center - egui::vec2(80.0, 40.0));
    click_map(&mut h, center + egui::vec2(80.0, 40.0));
    assert_eq!(h.state().map.sketch_len(), 2, "two selection vertices are waiting for the polygon to close");
    click(&mut h, "Visual Effect");

    h.key_press(egui::Key::Escape);
    h.run();
    assert!(!egui::Popup::is_any_open(&h.ctx), "Escape closes the ribbon menu");
    assert_eq!(h.state().map.sketch_len(), 2, "closing the menu must not cancel the polygon selection");
}

#[test]
fn held_escape_repeat_after_closing_a_ribbon_menu_keeps_tool_and_polygon_selection() {
    let mut app = empty_app();
    app.ui.tab = "View".into();
    app.run("tool.set", json!({"tool": "selectPolygon"})).unwrap();
    let mut h = harness(app);
    let center = h.state().map.view_rect.expect("map view").0.center();
    click_map(&mut h, center - egui::vec2(80.0, 40.0));
    click_map(&mut h, center + egui::vec2(80.0, 40.0));
    assert_eq!(h.state().map.sketch_len(), 2);
    click(&mut h, "Visual Effect");
    assert!(egui::Popup::is_any_open(&h.ctx));

    let escape = |pressed, repeat| egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed,
        repeat,
        modifiers: egui::Modifiers::NONE,
    };
    h.event(escape(true, false));
    h.run();
    assert!(!egui::Popup::is_any_open(&h.ctx), "Escape closes the ribbon menu");
    assert_eq!(h.state().session.tool, Tool::SelectPolygon);
    assert_eq!(h.state().map.sketch_len(), 2);

    // Key repeats from holding Escape must not switch tools or cancel the sketch.
    h.event(escape(true, true));
    h.run();
    assert_eq!(h.state().session.tool, Tool::SelectPolygon, "held Escape repeat must not switch tools");
    assert_eq!(h.state().map.sketch_len(), 2, "held Escape repeat must not cancel the polygon selection");

    // Releasing and pressing Escape again still switches back to Explore.
    h.event(escape(false, false));
    h.run();
    h.event(escape(true, false));
    h.run();
    assert_eq!(h.state().session.tool, Tool::Explore, "a fresh Escape press still switches to Explore");
}

#[test]
fn camera_effect_checkboxes_allow_consecutive_changes() {
    let mut app = empty_app();
    app.ui.tab = "View".into();
    let before = app.session.map().view.effects.clone();
    let mut h = harness(app);
    click(&mut h, "Camera Effect");
    toggle(&mut h, "Tilt-shift");
    toggle(&mut h, "Film grain");
    let effects = &h.state().session.map().view.effects;
    assert_eq!(effects.tilt_shift, !before.tilt_shift);
    assert_eq!(effects.grain, !before.grain);
}

#[test]
fn ribbon_customization_checkboxes_allow_consecutive_changes() {
    let mut app = empty_app();
    app.ui.tab = "Settings".into();
    let mut h = harness(app);
    click(&mut h, "Ribbon");
    toggle(&mut h, "Data");
    toggle(&mut h, "Edit");
    assert!(h.state().ui.hidden_tabs.iter().any(|t| t == "Data"));
    assert!(h.state().ui.hidden_tabs.iter().any(|t| t == "Edit"));
    toggle(&mut h, "Data");
    assert!(!h.state().ui.hidden_tabs.iter().any(|t| t == "Data"));
}

#[test]
fn quick_access_checkboxes_allow_consecutive_changes() {
    let mut app = empty_app();
    app.ui.tab = "Settings".into();
    app.ui.quick_access.clear();
    let mut h = harness(app);
    click(&mut h, "Quick Access");
    toggle(&mut h, "Save As");
    toggle(&mut h, "Export Map");
    assert!(h.state().ui.quick_access.iter().any(|c| c == "ui.saveAs"));
    assert!(h.state().ui.quick_access.iter().any(|c| c == "ui.exportMap"));
}

#[test]
fn time_layer_checkboxes_allow_consecutive_bindings() {
    let text = json!({"type": "FeatureCollection", "features": [{
        "type": "Feature", "geometry": {"type": "Point", "coordinates": [0, 0]},
        "properties": {"when": "2025-01-01"}
    }]})
    .to_string();
    let mut app = empty_app();
    for name in ["First events", "Second events"] {
        let (dataset, _) = read_geojson(&text, name).unwrap();
        app.session.map_mut().add_dataset(dataset);
    }
    app.run("time.bind", json!({"layer": "First events", "field": "when"})).unwrap();
    let mut h = harness(app);
    click(&mut h, "Layers (1)");
    toggle(&mut h, "Second events");
    assert!(h.state().session.map().layer_by_name("Second events").unwrap().time.is_some());
    toggle(&mut h, "First events");
    assert!(h.state().session.map().layer_by_name("First events").unwrap().time.is_none());
}

#[test]
fn basemap_tile_actions_still_dismiss_the_gallery() {
    let mut app = empty_app();
    for id in ["first", "second"] {
        app.run(
            "map.addTiles",
            json!({"url": format!("https://example.test/{id}/{{z}}/{{x}}/{{y}}.png"), "id": id, "name": id, "replace": false}),
        )
        .unwrap();
    }
    let mut h = harness(app);
    for label in ["▲", "▼", "Reload", "Remove", "Remove All"] {
        click(&mut h, "Basemap");
        h.query_all_by_label(label)
            .find(|n| !n.accesskit_node().is_disabled())
            .unwrap_or_else(|| panic!("missing enabled {label}"))
            .click();
        h.run();
        assert!(!egui::Popup::is_any_open(&h.ctx), "{label} must still dismiss the gallery");
    }
    assert!(h.state().session.map().tiles.is_empty(), "Remove All still removes the layers");
}

#[test]
fn celestial_body_choices_dismiss_the_basemap_gallery() {
    let mut h = harness(empty_app());
    for body in rustgis_engine::geom::BODIES {
        click(&mut h, "Basemap");
        click(&mut h, body.name);
        assert_eq!(h.state().session.map().body().id, body.id, "the selected body is applied");
        assert!(!egui::Popup::is_any_open(&h.ctx), "{} must dismiss the gallery", body.name);
    }
}

/// The primary button `pressed`, or let go, at `pos`.
fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() }
}

/// A click on the suggestion list of Display Filters' box writes the item and keeps the menu open,
/// on a row past the menu's bottom edge too, where it's no longer over the menu: whether the
/// button is let go frames after the press, as a click usually is, or in the same frame (a quick
/// tap, a slow frame). A click elsewhere still closes the menu, either way (#1240).
#[test]
fn display_filters_keeps_its_menu_open_on_a_click_in_its_list() {
    use egui::accesskit::Role;
    for held in [true, false] {
        let mut app = empty_app();
        let text = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"pop_est":1},"geometry":{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}}]}"#;
        let (dataset, _) = read_geojson(text, "Areas").unwrap();
        app.session.map_mut().add_dataset(dataset);
        app.run("layer.select", json!({"layer": "Areas"})).unwrap();
        app.ui.tab = "Style".into();
        let mut h = harness(app);
        click(&mut h, "Display Filters");
        h.get_by_role_and_label(Role::TextInput, "Below 1:5,000,000 show everything; beyond it only what matches:").click();
        h.run();
        h.event(egui::Event::Text("p".into()));
        h.run();
        let menu_bottom = h.get_by_role_and_label(Role::Button, "Clear Filters").rect().max.y;
        let row = h.get_by_role_and_label(Role::Button, "perimeter()");
        assert!(row.rect().min.y > menu_bottom + 8.0, "the row is past the menu's edge");
        let at = row.rect().center();
        h.event(egui::Event::PointerMoved(at));
        h.step();
        if held {
            h.event(button(at, true));
            h.step();
            h.step();
            h.event(button(at, false));
        } else {
            // kittest gives each pointer event a frame of its own: both into one frame by hand.
            h.input_mut().events.extend([button(at, true), button(at, false)]);
        }
        h.run();
        assert!(egui::Popup::is_any_open(&h.ctx), "a click in the list keeps the menu open (held: {held})");
        assert_eq!(h.state().forms.expression, "perimeter()", "held: {held}");
        // A click on the map, outside the menu, still closes it.
        let away = egui::pos2(1750.0, 1100.0);
        h.event(egui::Event::PointerMoved(away));
        h.step();
        if held {
            h.event(button(away, true));
            h.step();
            h.event(button(away, false));
        } else {
            h.input_mut().events.extend([button(away, true), button(away, false)]);
        }
        h.run();
        assert!(!egui::Popup::is_any_open(&h.ctx), "a click outside closes the menu (held: {held})");
    }
}

/// The time bar's Layers menu: a layer's date field is a "Field: …" submenu whose pick keeps the
/// menu open (#4529); a dropdown's list closed it.
#[test]
fn the_time_bars_field_choice_takes_a_pick() {
    for held in [true, false] {
        // Two all-date fields; `time.bind` with no field binds `then`, the first by key order.
        let text = json!({"type": "FeatureCollection", "features": [{
            "type": "Feature", "geometry": {"type": "Point", "coordinates": [0, 0]},
            "properties": {"when": "2025-01-01", "then": "2024-06-01"}
        }]})
        .to_string();
        let mut app = empty_app();
        let (dataset, _) = read_geojson(&text, "Events").unwrap();
        app.session.map_mut().add_dataset(dataset);
        app.run("time.bind", json!({"layer": "Events"})).unwrap();
        let field = |app: &RustGisApp| app.session.map().layer_by_name("Events").unwrap().time.as_ref().unwrap().field.clone();
        assert_eq!(field(&app), "then", "time.bind binds the first date field");
        let mut h = harness(app);
        click(&mut h, "Layers (1)");
        let row = h.query_all_by_label_contains("Field: then").next().expect("the Field row").rect().center();
        h.event(egui::Event::PointerMoved(row));
        h.step();
        h.event(button(row, true));
        h.step();
        h.event(button(row, false));
        h.run();
        let at = h
            .query_all_by_label_contains("when")
            .find(|n| n.accesskit_node().label().is_some_and(|l| l.starts_with("when")))
            .expect("the when row")
            .rect()
            .center();
        h.event(egui::Event::PointerMoved(at));
        h.step();
        if held {
            h.event(button(at, true));
            h.step();
            h.step();
            h.event(button(at, false));
        } else {
            h.input_mut().events.extend([button(at, true), button(at, false)]);
        }
        h.run();
        assert_eq!(field(h.state()), "when", "held: {held}");
        assert!(h.query_by_label_contains("Field: when").is_some(), "the Layers menu is shown (held: {held})");
    }
}

/// A layer whose many whole-number columns lie between 1000 and 9999 (counts in the thousands,
/// read as years) lists them all as date fields: the time bar's Field list scrolls, so its last
/// row can be reached and picked (#4529).
#[test]
fn a_long_time_field_list_keeps_its_last_row_in_reach() {
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1800.0, 1200.0));
    let properties: serde_json::Map<String, serde_json::Value> = (0..100).map(|i| (format!("c{i:02}"), json!(1000 + i))).collect();
    let text = json!({"type": "FeatureCollection", "features": [{
        "type": "Feature", "geometry": {"type": "Point", "coordinates": [0, 0]}, "properties": properties
    }]})
    .to_string();
    let mut app = empty_app();
    let (dataset, _) = read_geojson(&text, "Counts").unwrap();
    app.session.map_mut().add_dataset(dataset);
    app.run("time.bind", json!({"layer": "Counts", "field": "c00"})).unwrap();
    let field = |app: &RustGisApp| app.session.map().layer_by_name("Counts").unwrap().time.as_ref().unwrap().field.clone();
    let mut h = harness(app);
    click(&mut h, "Layers (1)");
    h.query_all_by_label_contains("Field: c00").next().expect("the Field row").click();
    h.run();
    // Rows read "{field} ({share}%)": every value of these reads as a year.
    h.get_by_label("c99 (100%)").scroll_to_me();
    h.run();
    let r = h.get_by_label("c99 (100%)").rect();
    assert!(window.contains_rect(r), "the last row is in the window: {r:?}");
    h.get_by_label("c99 (100%)").click();
    h.run();
    assert_eq!(field(h.state()), "c99");
    assert!(h.query_by_label_contains("Field: c99").is_some(), "the Layers menu is shown");
}

fn escape_event(pressed: bool, repeat: bool) -> egui::Event {
    egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed, repeat, modifiers: egui::Modifiers::NONE }
}

/// A polygon layer of 20 numeric fields, two vertices of a selection polygon waiting on the map,
/// and Style's Graduated Colors list open with "n1" typed in its filter box.
fn filtered_field_list() -> Harness {
    use egui::accesskit::Role;
    let properties: serde_json::Map<String, serde_json::Value> = (0..20).map(|i| (format!("n{i:02}"), json!(i))).collect();
    let text = json!({"type": "FeatureCollection", "features": [{
        "type": "Feature", "properties": properties,
        "geometry": {"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1], [0, 0]]]}
    }]})
    .to_string();
    let mut app = empty_app();
    let (dataset, _) = read_geojson(&text, "Areas").unwrap();
    app.session.map_mut().add_dataset(dataset);
    app.run("layer.select", json!({"layer": "Areas"})).unwrap();
    app.run("tool.set", json!({"tool": "selectPolygon"})).unwrap();
    app.ui.tab = "Style".into();
    let mut h = harness(app);
    let center = h.state().map.view_rect.expect("map view").0.center();
    click_map(&mut h, center - egui::vec2(80.0, 40.0));
    click_map(&mut h, center + egui::vec2(80.0, 40.0));
    assert_eq!(h.state().map.sketch_len(), 2);
    h.get_by_label_contains("Primary").click();
    h.run();
    h.get_by_label_contains("Graduated Colors").hover();
    h.run();
    h.get_by_role_and_label(Role::TextInput, "Search fields").click();
    h.run();
    h.event(egui::Event::Text("n1".into()));
    h.run();
    assert!(h.query_by_label("n19").is_some() && h.query_by_label("n00").is_none(), "the list is filtered");
    h
}

/// Escape with text in a menu's filter box clears it and leaves the menu open; on the empty box it
/// closes the menu. Neither reaches the map, held or not (#5255).
#[test]
fn escape_in_a_field_filter_clears_it_then_closes_the_menu_and_keeps_the_polygon_selection() {
    let mut h = filtered_field_list();
    let kept = |h: &Harness, what: &str| {
        assert_eq!(h.state().map.sketch_len(), 2, "{what}: the polygon selection is kept");
        assert_eq!(h.state().session.tool, Tool::SelectPolygon, "{what}: the tool is kept");
    };
    for repeat in [false, true] {
        h.event(escape_event(true, repeat));
        h.run();
        assert!(h.query_by_label("n00").is_some(), "the text is cleared (repeat: {repeat})");
        assert!(egui::Popup::is_any_open(&h.ctx), "the menu stays open (repeat: {repeat})");
        kept(&h, "clearing");
    }
    h.event(escape_event(false, false));
    h.run();
    for repeat in [false, true] {
        h.event(escape_event(true, repeat));
        h.run();
        assert!(!egui::Popup::is_any_open(&h.ctx), "Escape on the empty box closes the menu (repeat: {repeat})");
        kept(&h, "closing");
    }
}

/// The same with the focus on a row of the filtered list (#5255).
#[test]
fn escape_on_a_filtered_row_clears_the_filter_first() {
    let mut h = filtered_field_list();
    h.key_press(egui::Key::ArrowDown);
    h.run();
    assert!(h.get_by_label("n10").is_focused(), "\u{2193} goes from the box to the first row");
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.query_by_label("n00").is_some(), "the text is cleared");
    assert!(egui::Popup::is_any_open(&h.ctx), "the menu stays open");
    assert_eq!(h.state().map.sketch_len(), 2);
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(!egui::Popup::is_any_open(&h.ctx), "a second Escape closes the menu");
    assert_eq!(h.state().map.sketch_len(), 2);
    assert_eq!(h.state().session.tool, Tool::SelectPolygon);
}

/// An Escape or Enter that comes while an input method composes text in a filter box is the input
/// method's: the menu stays open and nothing is picked (#5255).
#[test]
fn an_input_methods_escape_and_enter_leave_a_filtered_menu_open() {
    let mut h = filtered_field_list();
    let preedit = |text: &str| egui::Event::Ime(egui::ImeEvent::Preedit { text: text.into(), active_range_chars: None });
    for (text, pressed) in [("9", egui::Key::Enter), ("", egui::Key::Escape)] {
        // Both in one frame, as an input method sends them.
        let key =
            |down| egui::Event::Key { key: pressed, physical_key: None, pressed: down, repeat: false, modifiers: egui::Modifiers::NONE };
        h.input_mut().events.extend([preedit(text), key(true), key(false)]);
        h.run();
        assert!(egui::Popup::is_any_open(&h.ctx), "{pressed:?}: the menu stays open");
        assert!(h.query_by_label("n19").is_some(), "{pressed:?}: the list stays");
        assert_eq!(h.state().map.sketch_len(), 2);
    }
    assert!(h.query_by_label("n00").is_none(), "the text typed before composing is kept");
}

/// An arrow that comes in the frame an input method starts composing is the input method's too:
/// the focus stays in the filter box (#5255).
#[test]
fn an_arrow_as_an_input_method_starts_composing_stays_in_the_filter_box() {
    let preedit = |text: &str| egui::Event::Ime(egui::ImeEvent::Preedit { text: text.into(), active_range_chars: None });
    for arrow in [egui::Key::ArrowDown, egui::Key::ArrowUp] {
        let mut h = filtered_field_list();
        let key =
            |down| egui::Event::Key { key: arrow, physical_key: None, pressed: down, repeat: false, modifiers: egui::Modifiers::NONE };
        h.input_mut().events.extend([preedit("9"), key(true), key(false)]);
        h.run();
        assert!(h.ctx.text_edit_focused(), "{arrow:?}: the box keeps the focus");
        h.input_mut().events.push(preedit(""));
        h.run();
        h.key_press(arrow);
        h.run();
        assert!(!h.ctx.text_edit_focused(), "{arrow:?}: once composing ends, it goes to the rows");
    }
}
