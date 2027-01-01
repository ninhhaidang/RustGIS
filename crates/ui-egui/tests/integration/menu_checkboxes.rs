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

/// The groups under a tab's arrow hide one by one, and come back (#5462).
#[test]
fn ribbon_groups_hide_and_show_from_the_customize_menu() {
    let mut app = empty_app();
    app.ui.tab = "Settings".into();
    let mut h = harness(app);
    click(&mut h, "Ribbon");
    click(&mut h, "Groups of Home");
    toggle(&mut h, "Add");
    toggle(&mut h, "Inspect");
    let hidden = |h: &Harness| h.state().ui.hidden_groups.iter().map(|(t, g)| format!("{t}/{g}")).collect::<Vec<_>>();
    assert_eq!(hidden(&h), ["Home/Add", "Home/Inspect"]);
    toggle(&mut h, "Inspect");
    assert_eq!(hidden(&h), ["Home/Add"]);
    // The arrow closes the tab's groups again.
    click(&mut h, "Groups of Home");
    assert!(h.query_by_role_and_label(egui::accesskit::Role::CheckBox, "Inspect").is_none());
}

/// A hidden group's buttons leave its tab and no other, and a tab with every group hidden says so.
#[test]
fn a_hidden_ribbon_group_is_not_drawn() {
    let shows = |h: &Harness, label: &str| h.query_all_by_label(label).next().is_some();
    let hint = "This tab's groups are hidden. Show them in Settings › Customize › Ribbon.";
    let mut app = empty_app();
    app.ui.tab = "Home".into();
    let mut h = harness(app);
    assert!(shows(&h, "Add Data"));
    h.state_mut().run("ui.customizeRibbon", json!({"tab": "Home", "group": "Add"})).unwrap();
    h.run();
    assert!(!shows(&h, "Add Data"));
    assert!(shows(&h, "Bookmarks"), "the tab's other groups stay");
    assert!(!shows(&h, hint));
    for group in ["Project", "Navigate", "Selection", "Inspect"] {
        h.state_mut().run("ui.customizeRibbon", json!({"tab": "Home", "group": group})).unwrap();
    }
    h.run();
    assert!(!shows(&h, "Bookmarks"));
    assert!(shows(&h, hint));
    h.state_mut().run("ui.customizeRibbon", json!({"tab": "Home", "group": "Add"})).unwrap();
    h.run();
    assert!(shows(&h, "Add Data"));
    assert!(!shows(&h, hint));
}

/// Every group each tab draws, with a vector or a raster layer selected and a layout open, is one the
/// menu lists for that tab: with all of those hidden, nothing is left.
#[test]
fn every_group_a_tab_draws_can_be_hidden() {
    let hint = "This tab's groups are hidden. Show them in Settings › Customize › Ribbon.";
    let grid = "ncols 2\nnrows 2\nxllcorner 0\nyllcorner 0\ncellsize 1\n1 2\n3 4\n";
    let raster = rustgis_engine::data::raster::ascii::read(grid, "Terrain", None).unwrap();
    let mut app = RustGisApp::with_sample();
    app.session
        .map_mut()
        .add_raster("Terrain", rustgis_engine::map::RasterLayer::from_bytes(raster, "terrain.asc", grid.as_bytes().to_vec()));
    app.run("layout.new", json!({"name": "Sheet"})).unwrap();
    app.session.active_layout = Some(0);
    let mut h = harness(app);
    for tab in ["Home", "Data", "Style", "Labeling", "Edit", "Analyze", "View", "Publish", "extension:imagery"] {
        // A name the tab doesn't have is refused with those it has.
        let names = h.state_mut().run("ui.customizeRibbon", json!({"tab": tab, "group": "?"})).unwrap_err();
        for group in names.split_once("it has ").unwrap().1.split(", ") {
            h.state_mut().run("ui.customizeRibbon", json!({"tab": tab, "group": group})).unwrap();
        }
        for layer in ["Cities", "Terrain"] {
            h.state_mut().run("layer.select", json!({"layer": layer})).unwrap();
            h.state_mut().ui.tab = tab.into();
            h.run_steps(3);
            // Labeling says why a raster has no labels: no second line says its groups are hidden.
            if (tab, layer) == ("Labeling", "Terrain") {
                assert!(h.query_by_label("Labels are drawn for feature layers, not rasters.").is_some());
                assert!(h.query_by_label(hint).is_none());
                continue;
            }
            assert!(h.query_by_label(hint).is_some(), "{tab} with {layer} selected still draws a group");
        }
    }
}

/// On a phone that left its touch interface, View keeps the way back with every group hidden, and
/// doesn't say that nothing is left.
#[test]
fn a_phones_way_back_to_touch_stays_with_every_view_group_hidden() {
    let mut app = empty_app();
    app.touch = Some(|_, _| {});
    let names = app.run("ui.customizeRibbon", json!({"tab": "View", "group": "?"})).unwrap_err();
    for group in names.split_once("it has ").unwrap().1.split(", ") {
        app.run("ui.customizeRibbon", json!({"tab": "View", "group": group})).unwrap();
    }
    app.ui.tab = "View".into();
    let h = harness(app);
    assert!(h.query_by_label("Touch Interface").is_some());
    assert!(h.query_by_label("This tab's groups are hidden. Show them in Settings › Customize › Ribbon.").is_none());
}

/// A group is hidden by its id, on a tab that can hide it; a wrong name changes nothing.
#[test]
fn hiding_a_ribbon_group_refuses_unknown_names() {
    let mut app = empty_app();
    for (tab, group) in [("Settings", "Theme"), ("Home", "Snapping"), ("Nowhere", "Theme")] {
        assert!(app.run("ui.customizeRibbon", json!({"tab": tab, "group": group})).is_err(), "{tab}/{group}");
    }
    assert!(app.run("ui.customizeRibbon", json!({"tab": "Home", "group": 3})).is_err());
    assert!(app.ui.hidden_groups.is_empty());
    assert!(app.ui.hidden_tabs.is_empty());
}

/// Hidden groups are saved, and read back by the next start.
#[test]
fn hidden_ribbon_groups_are_kept_for_the_next_start() {
    use std::sync::{Arc, Mutex};
    let saved: Arc<Mutex<Option<String>>> = Default::default();
    let start = || {
        let (load, save) = (saved.clone(), saved.clone());
        empty_app().with_services(rustgis_ui_egui::Services {
            load_pref: Some(Box::new(move |k| (k == "hidden_groups").then(|| load.lock().unwrap().clone()).flatten())),
            save_pref: Some(Box::new(move |k, v| {
                if k == "hidden_groups" {
                    *save.lock().unwrap() = Some(v.to_string());
                }
            })),
            ..Default::default()
        })
    };
    start().run("ui.customizeRibbon", json!({"tab": "Style", "group": "Light and Shadow"})).unwrap();
    assert_eq!(start().ui.hidden_groups, [("Style".to_string(), "Light and Shadow".to_string())]);
    // Entries this version has no tab or group for go back with a change, and Settings stays whole.
    *saved.lock().unwrap() = Some(r#"[["Settings","Customize"],["Newer","Group"]]"#.into());
    let mut app = start();
    app.run("ui.customizeRibbon", json!({"tab": "Style", "group": "Layer"})).unwrap();
    assert_eq!(saved.lock().unwrap().as_deref(), Some(r#"[["Settings","Customize"],["Newer","Group"],["Style","Layer"]]"#));
    app.ui.tab = "Settings".into();
    assert!(harness(app).query_by_role_and_label(egui::accesskit::Role::Button, "Ribbon").is_some());
    let notice = "The saved list of hidden ribbon groups can't be read: it is left as it is, every group shows, and groups hidden now stay hidden only until the app closes.";
    let says = |app: &RustGisApp| app.session.notices.iter().any(|n| n.text == notice);
    assert!(!says(&start()));
    *saved.lock().unwrap() = Some("not a list".into());
    let mut app = start();
    assert!(app.ui.hidden_groups.is_empty());
    assert!(says(&app));
    // A change then works for this run, says it isn't kept, and leaves the saved text alone.
    app.run("ui.customizeRibbon", json!({"tab": "Style", "group": "Layer"})).unwrap();
    assert_eq!(app.ui.hidden_groups, [("Style".to_string(), "Layer".to_string())]);
    let unkept = "The saved list of hidden ribbon groups couldn't be read when the app started, so this change isn't kept with the preferences: it lasts until the app closes.";
    assert!(app.session.notices.iter().any(|n| n.text == unkept));
    assert_eq!(saved.lock().unwrap().as_deref(), Some("not a list"));
}

#[test]
fn start_up_basemap_menu_saves_a_dragged_paper_once() {
    use rustgis_engine::map::Basemap;
    use std::sync::{Arc, Mutex};
    let saved: Arc<Mutex<Vec<String>>> = Default::default();
    let save = saved.clone();
    let mut app = empty_app().with_services(rustgis_ui_egui::Services {
        save_pref: Some(Box::new(move |k, v| {
            if k == "start_basemap" {
                save.lock().unwrap().push(v.to_string());
            }
        })),
        ..Default::default()
    });
    app.ui.tab = "Settings".into();
    let mut h = harness(app);
    h.get_by_label("Basemap Follow Theme").click();
    h.run_steps(4);
    h.get_by_label("Blank").click();
    h.run_steps(4);
    assert_eq!(h.state().ui.start_basemap, Some((Basemap::Blank, None)));
    // The menu stays for the colour.
    h.get_by_label("Paper color").click();
    h.run_steps(8);
    let below = h.get_by_label("Use theme color").rect();
    let at = |up: f32| egui::pos2(below.left() + 60.0, below.top() - up);
    h.drag_at(at(40.0));
    h.run_steps(2);
    for up in [50.0, 60.0, 70.0] {
        h.hover_at(at(up));
        h.run_steps(2);
    }
    assert_eq!(saved.lock().unwrap().len(), 1, "nothing saved while it is dragged");
    h.drop_at(at(70.0));
    h.run_steps(4);
    let paper = h.state().ui.start_basemap.and_then(|(_, paper)| paper).expect("a colour was picked");
    assert_eq!(*saved.lock().unwrap(), ["blank".to_string(), format!("blank {}", paper.hex())]);
    h.get_by_label("Use theme color").click();
    h.run_steps(4);
    assert_eq!(h.state().ui.start_basemap, Some((Basemap::Blank, None)));

    // Escape during a drag drops its colour: not saved then, nor when the menu opens again.
    let count = saved.lock().unwrap().len();
    h.drag_at(at(40.0));
    h.run_steps(2);
    h.hover_at(at(60.0));
    h.run_steps(2);
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(h.query_by_label("Use theme color").is_none(), "the menu closed");
    h.drop_at(at(60.0));
    h.run_steps(4);
    h.get_by_label("Basemap Blank").click();
    h.run_steps(8);
    assert!(h.query_by_label("Use theme color").is_some());
    assert_eq!(saved.lock().unwrap().len(), count);
    assert_eq!(h.state().ui.start_basemap, Some((Basemap::Blank, None)));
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
    // Keep the ribbon but show the catalog instead of drawing each body's online basemap:
    // map rendering and tile downloads can outlive the harness (#5802).
    let mut app = empty_app();
    app.run("ui.catalogView", json!({"on": true})).unwrap();
    let mut h = harness(app);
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
        let typed = h.get_by_role_and_label(Role::TextInput, "Below 1:5,000,000 show everything; beyond it only what matches:");
        assert_eq!(typed.value().as_deref(), Some("perimeter()"), "held: {held}");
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

/// The setup in use has its name on the tab row, with the way back from it.
#[test]
fn the_setup_in_use_is_left_from_the_tab_row() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lesson.rgissetup");
    let file = json!({"format": "rustgis-setup", "version": 1, "name": "Lesson 1", "interface": {"tabs": ["Home", "Style"], "groups": {"Style": ["Drawing"]}}});
    std::fs::write(&path, file.to_string()).unwrap();
    let mut app = empty_app().with_services(Default::default());
    app.ui.tab = "Settings".into();
    let mut h = harness(app);
    let tab = |h: &Harness, name: &str| h.query_by_role_and_label(egui::accesskit::Role::Button, name).is_some();
    assert!(tab(&h, "Publish"));
    h.state_mut().run("ui.setup", json!({"open": path})).unwrap();
    h.run_steps(4);
    assert!(tab(&h, "Style") && !tab(&h, "Publish"));

    let menu = |h: &mut Harness| {
        h.get_by_label("Setup Lesson 1").click();
        h.run_steps(4);
    };
    for shown in [true, false] {
        menu(&mut h);
        h.get_by_label("Show Everything").click();
        h.run_steps(4);
        assert_eq!(tab(&h, "Publish"), shown);
    }
    menu(&mut h);
    h.get_by_label("Leave This Setup").click();
    h.run_steps(4);
    assert!(tab(&h, "Publish") && h.query_by_label("Setup Lesson 1").is_none());
}

/// Save Setup's tree of tabs and groups makes the setup's ribbon, and leaves the app's own as it is.
#[test]
fn save_setup_writes_the_tabs_and_groups_chosen_there() {
    use egui::accesskit::Role;
    use std::sync::{Arc, Mutex};
    let offered: Arc<Mutex<Vec<Vec<u8>>>> = Default::default();
    let log = offered.clone();
    let app = empty_app().with_services(rustgis_ui_egui::Services {
        download: Some(Box::new(move |_, bytes| {
            log.lock().unwrap().push(bytes.to_vec());
            Ok(())
        })),
        ..Default::default()
    });
    let mut h = harness(app);
    h.state_mut().run("ui.setup", json!({"save": true})).unwrap();
    h.run_steps(4);
    h.get_by_label("Choose the tabs and groups").click();
    h.run_steps(30);
    h.get_by_role_and_label(Role::CheckBox, "Data").click();
    h.run_steps(2);
    h.get_by_label("Groups of Home").click();
    h.run_steps(30);
    h.get_by_role_and_label(Role::CheckBox, "Inspect").click();
    h.run_steps(2);
    h.get_by_label("Save…").click();
    h.run_steps(4);
    let file: serde_json::Value = serde_json::from_slice(&offered.lock().unwrap()[0]).unwrap();
    let tabs = file["interface"]["tabs"].as_array().unwrap();
    assert!(tabs.iter().any(|t| t == "Home") && !tabs.iter().any(|t| t == "Data"), "{tabs:?}");
    assert_eq!(file["interface"]["groups"], json!({"Home": ["Project", "Navigate", "Add", "Selection"]}));
    let ui = &h.state().ui;
    assert!(ui.hidden_tabs.is_empty() && ui.hidden_groups.is_empty(), "the ribbon is as it was");
}

/// Save Setup lists the parts and writes the ticked ones.
#[test]
fn save_setup_writes_the_ticked_parts() {
    use std::sync::{Arc, Mutex};
    let offered: Arc<Mutex<Vec<(String, Vec<u8>)>>> = Default::default();
    let log = offered.clone();
    let mut app = empty_app().with_services(rustgis_ui_egui::Services {
        download: Some(Box::new(move |name, bytes| {
            log.lock().unwrap().push((name.to_string(), bytes.to_vec()));
            Ok(())
        })),
        ..Default::default()
    });
    app.ui.tab = "Settings".into();
    let mut h = harness(app);
    h.state_mut().run("ui.setup", json!({"save": true})).unwrap();
    h.run_steps(4);
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "Language").click();
    h.run_steps(2);
    // A name with no letter still gives a file with one, not a hidden file.
    h.get_by_label("Name").focus();
    h.run_steps(2);
    h.get_by_label("Name").type_text("...");
    h.run_steps(2);
    h.get_by_label("Save…").click();
    h.run_steps(4);
    assert!(h.query_by_label("Save…").is_none(), "the window closed");
    let offered = offered.lock().unwrap();
    let (name, bytes) = &offered[0];
    assert_eq!(name, "Setup.rgissetup");
    let file: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert!(file["settings"]["language"].is_null() && file["settings"]["scale"].is_null());
    assert_eq!(file["settings"]["units"], "metric");
    assert!(file["interface"]["tabs"].as_array().is_some_and(|t| t.iter().any(|t| t == "Publish")));
}

/// In the narrowest window the setup's name gives way, not the Project button or the tabs.
#[test]
fn a_long_setup_name_leaves_the_project_button_and_the_tabs_clear() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long.rgissetup");
    std::fs::write(&path, json!({"format": "rustgis-setup", "version": 1, "name": "W".repeat(60)}).to_string()).unwrap();
    let mut app = empty_app().with_services(Default::default());
    app.run("ui.setup", json!({"open": path})).unwrap();
    app.session.tool = Tool::Measure;
    let mut h = harness(app);
    for width in [360.0, 450.0, 600.0, 1366.0] {
        h.set_size(egui::vec2(width, 400.0));
        h.run_steps(4);
        let project = h.get_by_role_and_label(egui::accesskit::Role::Button, "Project").rect();
        // In the narrowest, with a tool active, there may be no room even for its arrow.
        let setup = h.query_by_label(&format!("Setup {}", "W".repeat(60))).map(|n| n.rect());
        assert!(setup.is_some() || width < 600.0, "{width}: not drawn");
        let Some(setup) = setup else { continue };
        assert!(setup.left() >= project.right() + 60.0 && setup.right() <= width, "{width}: {setup} over {project}");
    }
}

/// A setup's menu stays in reach where its name doesn't fit on the tab row.
#[test]
fn a_setups_menu_is_on_the_settings_tab_in_the_narrowest_window() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lesson.rgissetup");
    std::fs::write(&path, json!({"format": "rustgis-setup", "version": 1, "name": "Lesson 1"}).to_string()).unwrap();
    let mut app = empty_app().with_services(Default::default());
    app.run("ui.setup", json!({"open": path})).unwrap();
    app.session.tool = Tool::Measure;
    app.ui.tab = "Settings".into();
    let mut h = harness(app);
    h.set_size(egui::vec2(360.0, 400.0));
    h.run_steps(4);
    assert!(h.query_by_label("Setup Lesson 1").is_none(), "no room for the name");
    h.get_by_label_contains("Setup in Use").scroll_to_me();
    h.run_steps(6);
    let mut pick = |item: &str| {
        h.get_by_label_contains("Setup in Use").click();
        h.run_steps(3);
        assert!(h.query_by_label("Keep as My Default").is_some(), "every action of the setup is here");
        h.get_by_label(item).click();
        h.run_steps(3);
        let app = h.state_mut();
        app.run("ui.setup", json!({})).unwrap()
    };
    assert_eq!(pick("Show Everything")["everything"], true);
    assert!(pick("Leave This Setup")["name"].is_null());
}
