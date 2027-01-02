use std::panic::{AssertUnwindSafe, catch_unwind};

use egui_kittest::Harness;
use rustgis_engine::{
    Project, Session,
    data::{error::ErrorCode, incident},
};
use serde_json::{Value, json};

use super::ui_command_ids;
use crate::{RustGisApp, cache};

#[test]
fn ui_commands_handle_hostile_params() {
    // STAC presets may fetch on dispatch. Take the same turn as the other cache tests.
    let _turn = crate::fetching::turn();
    cache::set_fetcher(|_, done| done(Err("offline UI dispatch test".into())));

    let mut app = RustGisApp::new(Session::new(Project::default()));
    for (id, params, detail) in [
        ("ui.noSuchCommand", json!({}), "unknown command 'ui.noSuchCommand'"),
        ("ui.stac.noSuchPreset", json!({}), "unknown command 'ui.stac.noSuchPreset'"),
        ("ui.quickAccess", json!({"command": "noSuchCommand"}), "unknown command 'noSuchCommand'"),
    ] {
        let error = app.run_ui(id, &params).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::UnknownCommand), "{error}");
        assert_eq!(error, ErrorCode::UnknownCommand.message(detail));
    }

    let common = [
        json!({}),
        Value::Null,
        json!([false]),
        json!({"on": [], "name": {}, "layer": [], "url": false, "path": [], "format": {}, "command": []}),
    ];
    let bad_toggle = [json!({"on": []})];
    let bad_stop = [json!({"stop": []}), json!({"stop": true})];
    let bad_port = [json!({"port": []})];
    let bad_start = [
        json!({}),
        Value::Null,
        json!({"basemap": [1]}),
        json!({"basemap": "x".repeat(100_000)}),
        json!({"basemap": "blank", "color": 7}),
        json!({"basemap": "blank", "color": "é".repeat(100_000)}),
    ];
    let bad_group = [
        json!({}),
        Value::Null,
        json!({"tab": "Home", "group": [1]}),
        json!({"tab": "Home", "group": "x".repeat(100_000)}),
        json!({"tab": [], "group": "Add"}),
    ];
    let bad_setup = [
        json!({}),
        Value::Null,
        json!([true]),
        json!({"open": 7}),
        json!({"open": "x".repeat(100_000)}),
        json!({"save": [], "name": 1}),
        json!({"save": true, "name": {}}),
        json!({"save": true, "parts": ["ribbon", 3]}),
        json!({"save": true, "parts": "x".repeat(100_000)}),
        json!({"keep": false}),
        json!({"everything": "on"}),
        json!({"leave": true, "keep": true}),
        json!({"builtIn": ["explore"]}),
        json!({"mine": "theme"}),
        json!({"mine": [null, "x".repeat(100_000)]}),
        json!({"save": true, "tabs": 5}),
        json!({"save": true, "groups": {"Style": [7]}}),
    ];
    for id in ui_command_ids() {
        let cases = match id {
            // The native folder chooser bypasses the unit-test picker.
            "ui.addFolder" => continue,
            // This reads the user's installed theme files.
            "ui.themeReload" => continue,
            // Default arguments change process-wide settings or start the loopback listener.
            "ui.datumGrids" | "ui.sharpTiles" => &bad_toggle[..],
            "ui.mcpRelay" => &bad_port[..],
            // Any others start (or download) JupyterLab.
            "ui.jupyterLab" => &bad_stop[..],
            "ui.customizeRibbon" => &bad_group[..],
            "ui.startup" => &bad_start[..],
            "ui.setup" => &bad_setup[..],
            _ => &common[..],
        };
        let mut app = RustGisApp::new(Session::new(Project::default()));
        app.session.view_size = (64.0, 64.0);
        if id == "ui.installPlugin" {
            // This command otherwise calls a native picker outside the unit-test picker.
            app.services.open_async = Some(Box::new(|_| {}));
        }
        if id == "ui.printMap" {
            // Receive the bytes in memory instead of opening the system's print viewer.
            app.services.download = Some(Box::new(|_, _| Ok(())));
        }
        // Set up a frame context without pumping deferred effects such as quit, Open URL and
        // Check for Updates. Synchronous file open/save dialogs already cancel in unit tests.
        let mut h = Harness::builder().build_ui_state(|ui, app: &mut RustGisApp| app.frame_ctx = Some(ui.ctx().clone()), app);
        for params in cases {
            let outcome = catch_unwind(AssertUnwindSafe(|| h.state_mut().run_ui(id, params))).unwrap_or_else(|_| {
                panic!("{id} panicked with {params}. Handle malformed parameters without panicking and add a regression test")
            });
            if let Err(error) = outcome {
                assert!(
                    !error.starts_with("unknown command ") && ErrorCode::from_message(&error) != Some(ErrorCode::UnknownCommand),
                    "{id} with {params}: {error}. Wire the registered id into run_ui or correct its registration"
                );
                assert!(incident::named(&error).is_none(), "{id} with {params}: {error}. Fix the caught panic and add a regression test");
            }
        }
    }
}
