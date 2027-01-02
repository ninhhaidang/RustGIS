//! The desktop window's surfaces: each ribbon tab, Workflows section, listed pane, dialog and main
//! view, and the start page.

use super::*;
use crate::{LeftPane, RightPane};
use serde_json::json;

/// A laptop's window, then the desktop app's smallest (`with_min_inner_size` in `apps/rustgis`).
const SIZES: [Vec2; 2] = [vec2(1280.0, 720.0), vec2(900.0, 560.0)];
/// The surfaces are tested in this many parts, side by side.
const PARTS: usize = 4;

/// Problems there are today, as [`problems`] names them. Only take lines out: a new problem is
/// fixed, not listed, and a line whose problem is gone fails the test.
const KNOWN: &[&str] = &[];

/// The command that opens each pane. A new pane doesn't compile until it has one here, or `None`
/// where it needs what the sample project hasn't got.
fn pane_command(pane: RightPane) -> Option<&'static str> {
    Some(match pane {
        RightPane::Geoprocessing => "ui.pane.geoprocessing",
        RightPane::Symbology => "ui.pane.symbology",
        RightPane::History => "ui.pane.history",
        RightPane::Editing => "ui.pane.editing",
        RightPane::Annotation => "ui.pane.annotation",
        RightPane::Design => "ui.pane.design",
        RightPane::Script => "ui.pane.script",
        RightPane::Tasks => "ui.pane.tasks",
        RightPane::Jobs => "ui.pane.jobs",
        RightPane::Profile => "ui.pane.profile",
        RightPane::TimeSeries => "ui.pane.timeSeries",
        RightPane::Diagnostics => "ui.pane.diagnostics",
        RightPane::DiagnosticLog => "ui.pane.diagnosticLog",
        RightPane::Infographics => "ui.pane.infographics",
        RightPane::Report => "ui.pane.report",
        RightPane::Presentation => "ui.pane.presentation",
        RightPane::Notebook => "ui.pane.notebook",
        RightPane::Assistant => "ui.pane.assistant",
        RightPane::Shares => "ui.pane.shares",
        RightPane::Sql => "ui.pane.sql",
        RightPane::Directions => "ui.pane.directions",
        RightPane::Bookmarks => "ui.pane.bookmarks",
        RightPane::Format => "ui.pane.format",
        RightPane::Labeling => "ui.pane.labeling",
        RightPane::LayerProperties => "ui.pane.layerProperties",
        RightPane::GeoLens => "ui.pane.geolens",
        // Opened by section, by service and by a plugin: the first two are surfaces of their own.
        RightPane::Workflows | RightPane::WebData | RightPane::Plugin => return None,
    })
}

const PANES: [RightPane; 26] = [
    RightPane::Geoprocessing,
    RightPane::Symbology,
    RightPane::History,
    RightPane::Editing,
    RightPane::Annotation,
    RightPane::Design,
    RightPane::Script,
    RightPane::Tasks,
    RightPane::Jobs,
    RightPane::Profile,
    RightPane::TimeSeries,
    RightPane::Diagnostics,
    RightPane::DiagnosticLog,
    RightPane::Infographics,
    RightPane::Report,
    RightPane::Presentation,
    RightPane::Notebook,
    RightPane::Assistant,
    RightPane::Shares,
    RightPane::Sql,
    RightPane::Directions,
    RightPane::Bookmarks,
    RightPane::Format,
    RightPane::Labeling,
    RightPane::LayerProperties,
    RightPane::GeoLens,
];

/// The dialogs that open on the sample project. Natural Earth isn't one: it downloads as it opens.
const DIALOGS: &[&str] = &[
    "selectByAttributes",
    "goToXY",
    "createPointXY",
    "bookmark",
    "addField",
    "calculateField",
    "calculateGeometry",
    "renameLayer",
    "renameMap",
    "projectProperties",
    "defineProjection",
    "addShapefile",
    "camera",
    "addTiles",
    "basemap",
    "body",
    "addSample",
    "layerTemplate",
    "addPolyline",
    "addCsv",
    "addDxf",
    "findPlace",
    "geocode",
    "addUrl",
    "addService",
    "addDatabase",
    "zarr",
    "exportLayer",
    "saveProject",
    "exportOrbit",
    "publicationWizard",
    "opendata",
    "sourcecoop",
];

/// The start page's pages tested.
const START_PAGES: [&str; 2] = ["open", "about"];

/// Every surface tested.
fn surfaces() -> Vec<Surface> {
    let cities = ("layer.select", json!({"layer": "Cities"}));
    let mut all: Vec<Surface> = Vec::new();
    // The Imagery extension's tab too: it is on by default.
    let imagery = rustgis_engine::extensions::tab_id("imagery");
    for tab in crate::ribbon::TABS.into_iter().map(String::from).chain([imagery]) {
        let name = format!("ribbon {}", tab.trim_start_matches("extension:"));
        // Home is the tab the bare window shows.
        let home = tab == crate::ribbon::TABS[0];
        let surface = Surface::new(name, vec![("ui.tab", json!({"tab": tab.clone()}))], move |a, _| a.ui.tab == tab);
        all.push(if home { surface.bare() } else { surface.whole() });
    }
    // View with terrain on and a block cut to a box: the Terrain button's menu (a block's controls), which
    // the sample's flat map leaves disabled. Over elevation tiles, so no DEM layer is needed.
    let terrain = json!({"tiles": "https://example.com/{z}/{x}/{y}.png", "exaggeration": 2,
        "block": {"extent": [-8412303, 692092, -8403954, 697691], "depth": 400}});
    all.push(
        Surface::new("ribbon View, terrain block", vec![("ui.tab", json!({"tab": "View"})), ("map.terrain", terrain)], |a, _| {
            a.ui.tab == "View" && a.session.map().view.terrain.as_ref().is_some_and(|t| t.block.is_some())
        })
        .whole()
        // The terrain command's own notice is not this surface's, but a refused command is: say it, then clear.
        .then(|app, _| {
            assert!(!app.session.notices.iter().any(|n| n.error), "the terrain surface's commands were refused");
            app.session.notices.clear();
        }),
    );
    for pane in PANES {
        let commands = pane_command(pane).map(|id| vec![cities.clone(), (id, Value::Null)]).unwrap_or_default();
        all.push(Surface::new(format!("pane {pane:?}"), commands, move |a, _| a.ui.right == Some(pane)));
    }
    all.push(Surface::new("error toast", vec![], |a, _| !a.map.toasts.is_empty()).then(|app, _| {
        // Longer than History keeps, for its Copy whole message.
        let context = "original workspace details ".repeat(100);
        app.session.notify(format!("[error.memory-budget-exceeded] {TOAST}\n\n{context}"), true);
    }));
    // A command's own failure: what it left, and its fix (Select By Attributes…) beside Show in Messages.
    all.push(
        Surface::new("failed command toast with its fix", vec![], |a, _| a.map.toasts.iter().any(|toast| toast.failed.is_some())).then(
            |app, _| {
                let _ = app.run("select.zoomTo", json!({}));
            },
        ),
    );
    all.push(
        Surface::new("Messages, History with a failed command's entry open", vec![("ui.pane.diagnosticLog", Value::Null)], |a, _| {
            a.ui.right == Some(RightPane::DiagnosticLog)
                && a.ui.messages_tab == Some(crate::diagnosticlog::Tab::History)
                && a.session.diagnostics.records().iter().any(|r| r.failed.is_some())
        })
        .then(|app, _| {
            let _ = app.run("select.zoomTo", json!({}));
            app.map.toasts.clear();
            app.ui.messages_tab = Some(crate::diagnosticlog::Tab::History);
            app.ui.history_focus = app.session.notices.iter().rev().find(|n| n.failed().is_some()).and_then(|n| n.record());
        }),
    );
    all.push(
        Surface::new("Messages, History tab", vec![("ui.pane.diagnosticLog", Value::Null)], |a, _| {
            a.ui.right == Some(RightPane::DiagnosticLog) && a.ui.messages_tab == Some(crate::diagnosticlog::Tab::History)
        })
        .then(|app, _| app.ui.messages_tab = Some(crate::diagnosticlog::Tab::History)),
    );
    all.push(
        Surface::new("Messages, Needs attention tab with a missing source", vec![("ui.pane.diagnosticLog", Value::Null)], |a, _| {
            a.ui.right == Some(RightPane::DiagnosticLog)
                && a.ui.messages_tab == Some(crate::diagnosticlog::Tab::NeedsAttention)
                && rustgis_engine::attention::sources(&a.session.project).count() == 1
        })
        .then(|app, _| {
            app.ui.messages_tab = Some(crate::diagnosticlog::Tab::NeedsAttention);
            let Some(layer) = app.session.map_mut().layers.first_mut() else { return };
            let mut source = rustgis_engine::map::source::SourceLayer::default();
            source.path = Some("missing.geojson".into());
            source.error = Some("File is missing".into());
            layer.source = Some(source);
        }),
    );
    // A layer Check Geometry flagged, its features listed with their own buttons and pager.
    all.push(
        Surface::new("Messages, Needs attention tab with invalid geometry listed", vec![("ui.pane.diagnosticLog", Value::Null)], |a, _| {
            a.ui.right == Some(RightPane::DiagnosticLog)
                && a.ui.messages_tab == Some(crate::diagnosticlog::Tab::NeedsAttention)
                && rustgis_engine::attention::geometry::rows(&a.session.project, &a.session.geometry_checks, a.session.opened).count() == 1
        })
        .then(|app, _| {
            app.ui.messages_tab = Some(crate::diagnosticlog::Tab::NeedsAttention);
            let layer = crate::diagnosticlog::flag_invalid_parcels(app, 25);
            app.ui.resolved_attention.geometry_open.insert(layer);
        }),
    );
    // Excluding: the row's reason field open, some features excluded (Show excluded) and a layer
    // with exclusions not checked since the project opened.
    all.push(
        Surface::new("Messages, Needs attention tab excluding with a reason", vec![("ui.pane.diagnosticLog", Value::Null)], |a, _| {
            a.ui.right == Some(RightPane::DiagnosticLog)
                && a.ui.messages_tab == Some(crate::diagnosticlog::Tab::NeedsAttention)
                && a.ui.resolved_attention.excluding.is_some()
        })
        .then(|app, _| {
            app.ui.messages_tab = Some(crate::diagnosticlog::Tab::NeedsAttention);
            let layer = crate::diagnosticlog::flag_invalid_parcels(app, 25);
            crate::diagnosticlog::exclude_some(app, layer, 5);
            app.ui.resolved_attention.geometry_open.insert(layer);
            app.ui.resolved_attention.excluded_open = true;
            app.ui.resolved_attention.excluding =
                Some(crate::diagnosticlog::Excluding::new(layer, crate::diagnosticlog::ExcludeTarget::Row));
        }),
    );
    for tab in ["general", "source", "display", "query", "time"] {
        let topic = crate::layerprops::Topic::parse(tab);
        all.push(Surface::new(
            format!("layer properties {tab}"),
            vec![cities.clone(), ("ui.pane.layerProperties", json!({"tab": tab}))],
            move |a, _| a.ui.right == Some(RightPane::LayerProperties) && Some(a.ui.layer_properties_tab) == topic,
        ));
    }
    for (section, _) in crate::analysispane::SECTIONS {
        all.push(Surface::new(
            format!("workflows {section}"),
            vec![cities.clone(), ("ui.pane.workflows", json!({"section": section}))],
            move |a, _| a.ui.right == Some(RightPane::Workflows) && a.workflow.section == *section,
        ));
    }
    for name in DIALOGS {
        let commands = vec![cities.clone(), ("ui.dialog", json!({"name": name, "layer": "Cities"}))];
        // A Web Data service opens in the right pane.
        all.push(match crate::panes::web_data_name(name) {
            Some(service) => Surface::new(format!("dialog {name}"), commands, move |a, _| {
                a.ui.right == Some(RightPane::WebData) && a.ui.web_data == service
            }),
            None => Surface::new(format!("dialog {name}"), commands, move |a, _| a.dialogs.open == Some(*name)),
        });
    }
    // Export Features' rows for a PostGIS table, with no database connected.
    let postgis = vec![cities.clone(), ("ui.dialog", json!({"name": "pgExportLayer"}))];
    all.push(Surface::new("dialog exportLayer, PostGIS", postgis, |a, _| {
        a.dialogs.open == Some("exportLayer") && a.dialogs.mode == "postgis"
    }));
    // The STAC Index menu's Custom formula dialog, a window of its own, open for a listed item with bands.
    all.push(
        Surface::new("stac custom formula", vec![], |_, ctx| {
            ctx.memory(|m| m.area_rect(Id::unique("stac_formula")).is_some())
        })
        .then(|app, _| {
            use rustgis_engine::render::rustgis_tiles::stac;
            let assets: serde_json::Map<String, Value> = ["red", "green", "nir"]
                .iter()
                .map(|b| {
                    let asset = json!({"href": format!("https://scene.invalid/{b}.tif"), "type": "image/tiff; application=geotiff; profile=cloud-optimized",
                        "eo:bands": [{"common_name": b}]});
                    (b.to_string(), asset)
                })
                .collect();
            let feature = json!({"type": "Feature", "id": "scene", "bbox": [0, 0, 1, 1], "properties": {"datetime": "2024-06-01T00:00:00Z"}, "assets": assets});
            if let Some(item) = stac::item_from_json(&feature, None) {
                app.ui.stac.chosen = vec![item.pick(None).map(|a| a.key.clone()).unwrap_or_default()];
                app.ui.stac.items = vec![item];
                // A saved formula, shown in the fields, so the Saved list and an enabled Delete are drawn too.
                let saved = ("Green ratio".to_string(), "green / red".to_string());
                app.ui.stac.formulas = Some(Ok(vec![saved.clone()]));
                app.ui.stac.formula = Some(crate::stacformula::Dialog {
                    item: 0,
                    id: "scene".into(),
                    name: saved.0.clone(),
                    text: saved.1.clone(),
                    picked: Some(saved),
                });
            }
        }),
    );
    // Add Data's question for a GeoParquet with nested columns (#3889): copy or link, and the columns to read.
    let parquet = "places.parquet";
    all.push(
        Surface::new("add data, GeoParquet with nested columns", vec![], move |_, ctx| {
            ctx.memory(|m| m.area_rect(Id::unique(("choose_layers", parquet))).is_some())
        })
        .then(move |app, _| {
            let columns: Vec<Value> =
                ["names", "names.primary", "names.common", "categories", "brand", "sources", "addresses", "socials", "websites"]
                    .iter()
                    .map(|p| json!({"path": p, "kind": if p.contains('.') { "value" } else { "list" }}))
                    .collect();
            let listing = json!({"count": 1, "layers": ["places"], "link": {"linked": true, "copy": true}, "columns": columns});
            app.ui.choosing.push(crate::layerchooser::Chooser::landed(app.session.opened, parquet, listing));
        }),
    );
    let table = ("table.open", json!({"layer": "Cities"}));
    let layout = ("layout.new", json!({"page": "a4", "template": "map"}));
    let designer = ("ui.modelDesigner", Value::Null);
    let symbology = ("ui.pane.symbology", Value::Null);
    let with_pane = |a: &RustGisApp| a.ui.right.is_some();
    // A script longer than the pane: the box grows to the buttons, which must stay in reach.
    all.push(Surface::new("pane Script, long script", vec![("ui.pane.script", Value::Null)], |a, _| a.ui.right == Some(RightPane::Script)));
    all.push(Surface::new("Script window", vec![("ui.script.window", json!({"detached": true}))], |a, _| a.workflow.script_window.out));
    all.push(Surface::new("table window", vec![table.clone(), ("ui.table.window", json!({"detached": true}))], |a, _| a.table.window.out));
    all.push(Surface::new("Save Setup window", vec![("ui.setup.save", Value::Null)], |_, ctx| {
        ctx.memory(|m| m.area_rect(Id::unique("save_setup_window")).is_some())
    }));
    all.push(Surface::new("Label Weights window", vec![("ui.labelWeights", Value::Null)], |a, _| a.ui.label_weights));
    all.push(Surface::new("Visibility Ranges window", vec![("ui.scaleRanges", Value::Null)], |a, _| a.ui.scale_ranges.is_some()));
    // A right pane in a window of its own: the Symbology pane, one of the fullest.
    let symbology_out = ("ui.pane.window", json!({"pane": "Symbology", "detached": true}));
    all.push(Surface::new("Symbology window", vec![cities.clone(), symbology.clone(), symbology_out], |a, _| {
        a.ui.pane_out(RightPane::Symbology)
    }));
    // The Symbology pane on a Shaded Relief, whose settings are sliders with a value box each (#3999), with flat-area
    // detail on so its size row is drawn too.
    all.push(
        Surface::new("pane Symbology, Shaded Relief", vec![symbology.clone()], |a, _| {
            use rustgis_engine::map::RasterRenderer;
            // Drawn as a Shaded Relief: the active layer's own rows are the ones this surface is for.
            let relief =
                a.session.active_layer.and_then(|id| a.session.map().layer(id)).and_then(|l| l.raster.as_ref()).map(|r| &r.style.renderer);
            a.ui.right == Some(RightPane::Symbology) && matches!(relief, Some(RasterRenderer::ShadedRelief { .. }))
        })
        .then(|app, _| {
            use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
            // The relief alone in the map: opening the Contents list's menus at the first size selects the
            // layers they are on, and the pane would show another layer's rows at the second.
            app.session.map_mut().layers.clear();
            let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
            let cells = vec![vec![0.0, 1.0, 2.0, 3.0]];
            // A failed setup leaves the surface unreached, which the test reports, rather than panicking.
            let Ok(dem) = Raster::new("dem", 2, 2, cells, gt, Crs::LonLat, None, ColorHint::Gray, "Float32") else { return };
            let id = app.session.map_mut().add_raster("dem", rustgis_engine::map::RasterLayer::from_path(dem, "dem.tif"));
            app.session.active_layer = Some(id);
            let _ = app.run("raster.symbology", json!({"layer": id, "type": "shadedRelief", "flats": {"amount": 0.5}}));
        }),
    );
    // The side-by-side view's second map in a window of its own: the map and its Attach.
    let second_map = vec![("map.new", json!({"name": "Other"})), ("ui.splitView", json!({"window": true}))];
    all.push(Surface::new("second map window", second_map, |a, _| a.ws.split_window.out && crate::splitwindow::other(a).is_some()));
    all.push(Surface::new("layout window", vec![layout.clone(), ("ui.layout.window", json!({"detached": true}))], |a, _| {
        a.layout.window.out && a.session.active_layout.is_some()
    }));
    // The window's Format pane, beside the sheet, on a legend: its rows, as in the right pane below.
    let out = ("ui.layout.window", json!({"detached": true}));
    let legend_steps = vec![("layout.new", json!({"page": "a4", "template": "blank"})), ("layout.addFrame", json!({})), out];
    all.push(
        Surface::new("layout window, legend format", legend_steps, |a, _| a.layout.window.out && a.layout.selected.is_some())
            .then(select_legend),
    );
    let open_assistant = || vec![("ui.pane.assistant", Value::Null)];
    all.push(Surface::new("assistant model and agents menu", open_assistant(), |a, _| {
        a.ui.right == Some(RightPane::Assistant) && !crate::agentthreads::in_pane(a)
    }));
    all.push(
        Surface::new("assistant agent conversation", open_assistant(), |a, _| {
            a.ui.right == Some(RightPane::Assistant) && crate::agentthreads::in_pane(a)
        })
        .then(|app, _| crate::agentthreads::pane_fixture(app)),
    );
    all.push(Surface::new("assistant connect", vec![("ui.pane.assistant", json!({"connect": true}))], |a, _| {
        a.ui.right == Some(RightPane::Assistant) && a.connect.view
    }));
    for (name, detailed) in [("assistant connect, agents let in", false), ("assistant connect, detailed instructions", true)] {
        all.push(
            Surface::new(name, open_assistant(), move |a, _| {
                a.ui.right == Some(RightPane::Assistant) && a.connect.view && a.connect.detailed == detailed && a.relay.is_some()
            })
            .then(move |app, _| crate::connectui::page_fixture(app, detailed)),
        );
    }
    all.push(
        Surface::new("assistant choices", open_assistant(), |a, _| {
            a.ui.right == Some(RightPane::Assistant) && a.assistant.start.shown && !a.connect.view
        })
        .then(|app, _| crate::assistantstart::show_choices(app)),
    );
    // One signed in to, one with a key, and what is in use.
    for (name, provider) in
        [("assistant sign-in page", Some("chatgpt")), ("assistant key page", Some("anthropic")), ("assistant settings", None)]
    {
        all.push(
            Surface::new(name, open_assistant(), move |a, _| {
                a.ui.right == Some(RightPane::Assistant)
                    && a.assistant.settings
                    && crate::assistantstart::shows_provider(a) == provider.is_some()
            })
            .then(move |app, _| crate::assistantstart::page_fixture(app, provider)),
        );
    }
    // A box's coordinate systems window has no command: the globe beside the box opens it, which the
    // fixture does as that box would. The map's own is opened by `coordinateSystem` below.
    all.push(
        Surface::new("coordinate systems window", vec![cities.clone(), ("ui.dialog", json!({"name": "projectProperties"}))], |_, ctx| {
            crate::crsexplorer::is_open(ctx)
        })
        .then(|_, ctx| crate::crsexplorer::open_for(ctx, "projectProperties", crate::crspicker::Offer::All, "EPSG:2056")),
    );
    // Home › Coordinate System opens the same window, for the map's own system.
    all.push(Surface::new("coordinate systems window for the map", vec![("ui.dialog", json!({"name": "coordinateSystem"}))], |_, ctx| {
        crate::crsexplorer::is_open(ctx)
    }));
    all.push(
        Surface::new("connected agent approval", vec![], |_, ctx| {
            ctx.memory(|m| m.area_rect(Id::unique("connected_agent_approval")).is_some())
        })
        .then(|app, ctx| {
            use rustgis_engine::policy::{Call, Effects, Outcome, Revocation, Scope};
            struct Live;
            impl Revocation for Live {
                fn allows(&self, _: Effects) -> bool {
                    true
                }
            }
            let scope = Scope::assistant(1, std::sync::Arc::new(Live));
            // A full path: with the sample unsaved, a relative one is refused rather than asked (#3390).
            let call = Call::command("share.exportLayer", json!({"layer":"Cities","path":std::env::temp_dir().join("output.geojson")}));
            if let Outcome::NeedsApproval(pending) = app.session.review(&scope, &call) {
                ctx.data_mut(|d| d.insert_temp(Id::unique("connected_agent_approval_fixture"), pending.review().clone()));
            }
        }),
    );
    all.push(
        Surface::new("recovery progress", vec![], |app, _| crate::autosave::replay_in_progress(app))
            .then(|app, _| crate::autosave::show_replay_progress_for_layout_test(app)),
    );
    all.push(Surface::new("recovery result", vec![], |app, _| app.autosave.replay_summary.is_some()).then(|app, _| {
        app.autosave.replay_summary = Some("Changes before “Add Feature” are back. Do that step and any after it again.".into());
    }));
    // The control points in the dock under the map, a tab beside an attribute table that is open (#6340).
    all.push(
        Surface::new("georeference points in the dock", vec![("table.open", json!({"layer": "Cities"}))], |app, _| app.table.points_seen)
            .then(|app, _| {
                use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
                let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
                let Ok(r) = Raster::new("scan", 2, 2, vec![vec![0.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32") else {
                    return;
                };
                let id = app.session.map_mut().add_raster("scan", rustgis_engine::map::RasterLayer::from_path(r, "x.tif"));
                let _ = app.run_ui("ui.georeference", &json!({"layer": id}));
                app.workflow.georef.push((true, ["1".into(), "2".into(), "3".into(), "4".into()]));
                app.workflow.georef.push((true, ["5".into(), "6".into(), "7".into(), "8".into()]));
            }),
    );
    all.push(Surface::new("confirm georeference", vec![], |app, _| app.workflow.georef_asking()).then(|app, _| {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let mut add = |name: &str| {
            let Ok(r) = Raster::new(name, 2, 2, vec![vec![0.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32") else {
                return None;
            };
            Some(app.session.map_mut().add_raster(name, rustgis_engine::map::RasterLayer::from_path(r, "x.tif")))
        };
        let (Some(a), Some(b)) = (add("scan A"), add("scan B")) else { return };
        let _ = app.run_ui("ui.georeference", &json!({"layer": a}));
        app.workflow.georef.push((true, ["1".into(), "2".into(), "3".into(), "4".into()]));
        let _ = app.run_ui("ui.georeference", &json!({"layer": b}));
        // Switch away from Contents and close Workflows behind the modal so layout_reach checks
        // the modal itself without trying to right-click layer rows blocked by the modal backdrop.
        app.ui.left = Some(LeftPane::Sources);
        app.ui.right = None;
    }));
    all.push(Surface::new("confirm points system", vec![], |app, _| app.workflow.georef_asking()).then(|app, _| {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let Ok(r) = Raster::new("scan A", 2, 2, vec![vec![0.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32") else { return };
        let a = app.session.map_mut().add_raster("scan A", rustgis_engine::map::RasterLayer::from_path(r, "x.tif"));
        let _ = app.run_ui("ui.georeference", &json!({"layer": a}));
        // Points typed in the map's system (Web Mercator), then asked for in degrees.
        app.workflow.transform = "Affine".into();
        app.workflow.georef.push((true, ["1".into(), "2".into(), "-412305".into(), "4926696".into()]));
        crate::analysispane::request_points_crs(app, Crs::LonLat);
        app.ui.left = Some(LeftPane::Sources);
        app.ui.right = None;
    }));
    all.push(Surface::new("confirm points file", vec![], |app, _| app.workflow.georef_asking()).then(|app, _| {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let Ok(r) = Raster::new("scan A", 2, 2, vec![vec![0.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32") else { return };
        let a = app.session.map_mut().add_raster("scan A", rustgis_engine::map::RasterLayer::from_path(r, "x.tif"));
        let _ = app.run_ui("ui.georeference", &json!({"layer": a}));
        let point = (true, ["1", "2", "3", "4"].map(String::from));
        app.workflow.georef.push(point.clone());
        crate::analysispane::ask_about_points_file(app, "control-points-of-a-long-file-name.points", vec![point]);
        app.ui.left = Some(LeftPane::Sources);
        app.ui.right = None;
    }));
    all.push(Surface::new("assistant offer", vec![("ui.pane.assistant", Value::Null)], |a, _| {
        a.ui.right == Some(RightPane::Assistant) && a.connect.detected.as_ref().is_some_and(|names| !names.is_empty())
    }));
    all.push(Surface::new("left catalog", vec![("ui.pane.catalog", Value::Null)], |a, _| a.ui.left == Some(LeftPane::Catalog)));
    all.push(Surface::new("left sources", vec![("ui.pane.sources", Value::Null)], |a, _| a.ui.left == Some(LeftPane::Sources)));
    all.push(Surface::new("view table", vec![table.clone()], |a, _| a.session.table_layer.is_some()));
    // Filtered to nothing: the count after the box, and the line under the column names (#5414).
    all.push(Surface::new("view table, filtered", vec![table.clone()], |a, _| a.session.table_layer.is_some()).then(|app, _| {
        let layer = app.session.table_layer.and_then(|id| app.session.map().layer(id)).expect("the table's layer");
        app.table.seed_view_for_tests(app.session.opened, layer.instance_id());
        app.table.seed_filter_for_tests("zzz");
    }));
    all.push(Surface::new("view table, pane", vec![table, cities.clone(), symbology.clone()], move |a, _| {
        a.session.table_layer.is_some() && with_pane(a)
    }));
    all.push(Surface::new("view layout", vec![layout.clone()], |a, _| a.session.active_layout.is_some()));
    all.push(Surface::new("view layout, pane", vec![layout, ("ui.pane.format", Value::Null)], move |a, _| {
        a.session.active_layout.is_some() && with_pane(a)
    }));
    // An element selected, so its Format rows are checked: a legend, whose Fit, Sizes and level
    // weight lists show the value chosen, here the longest of each (#3757).
    let blank = ("layout.new", json!({"page": "a4", "template": "blank"}));
    let frame = ("layout.addFrame", json!({}));
    all.push(
        Surface::new("view layout, legend format", vec![blank, frame, ("ui.pane.format", Value::Null)], |a, _| {
            a.ui.right == Some(RightPane::Format) && a.layout.selected.is_some()
        })
        .then(select_legend),
    );
    // A text with a background and a shadow (#3458), so its Background and Shadow rows are checked.
    let blank = ("layout.new", json!({"page": "a4", "template": "blank"}));
    all.push(
        Surface::new("view layout, shadow format", vec![blank, ("ui.pane.format", Value::Null)], |a, _| {
            a.ui.right == Some(RightPane::Format) && a.layout.selected.is_some()
        })
        .then(select_shadowed_text),
    );
    all.push(Surface::new("view designer", vec![designer.clone()], |a, _| a.mb.shown()));
    all.push(Surface::new("view designer, pane", vec![designer, cities, symbology], move |a, _| a.mb.shown() && with_pane(a)));
    for page in START_PAGES {
        let surface = Surface::new(format!("start {page}"), vec![("ui.backstage", json!({"open": true}))], move |a, _| {
            a.ui.backstage && a.ui.backstage_page == page
        });
        // Two Recent Projects rows, one with a long folder, so their layout is tried too.
        all.push(surface.whole().then(move |a, _| {
            a.ui.backstage_page = page;
            a.ui.recent_projects =
                vec!["/home/user/maps/city.rgis".into(), format!("/home/user/{}/survey.rgis", "a-long-folder-name/".repeat(8))];
        }));
    }
    all.push(Surface::new(
        "dialog extractTiles",
        vec![
            ("map.addTiles", json!({"url":"https://tiles.invalid/world.pmtiles","id":"atlas","name":"Atlas","visible":false})),
            ("ui.dialog", json!({"name":"extractTiles"})),
        ],
        |a, _| a.dialogs.open == Some("extractTiles"),
    ));
    all
}

type Harness<'a> = egui_kittest::Harness<'a, RustGisApp>;

impl Window for Harness<'_> {
    fn ctx(&self) -> &egui::Context {
        &self.ctx
    }

    fn app(&mut self) -> &mut RustGisApp {
        self.state_mut()
    }

    fn run_steps(&mut self, steps: usize) {
        egui_kittest::Harness::run_steps(self, steps);
    }

    fn event(&mut self, event: Event) {
        egui_kittest::Harness::event(self, event);
    }

    fn set_size(&mut self, size: Vec2) {
        egui_kittest::Harness::set_size(self, size);
    }
}

/// The error the toast surface shows; its toast is kept while the check probes it.
const TOAST: &str = "The output grid is too large.";

/// The app's window, keeping what the check reads of each frame.
fn harness() -> Harness<'static> {
    let mut h: Harness = egui_kittest::Harness::builder().with_size(SIZES[0]).with_step_dt(0.25).build_ui_state(
        |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            for toast in app.map.toasts.iter_mut().filter(|toast| toast.text == TOAST || toast.failed.is_some()) {
                toast.at = ctx.input(|i| i.time);
            }
            app.logic(&ctx);
            app.ui(ui);
            if let Some(review) = ctx.data(|d| d.get_temp::<rustgis_engine::policy::Review>(Id::unique("connected_agent_approval_fixture")))
            {
                crate::connectui::show_approval(&ctx, &app.session.registry, &[review], 1, egui::IdSalt::new(("bridge", 0)));
            }
            keep_frame(&ctx);
        },
        app("bare"),
    );
    h.run_steps(6);
    h
}

/// Where the desktop's surfaces are tested.
fn suite() -> Suite {
    Suite { sizes: SIZES.to_vec(), known: KNOWN, min_controls: MIN_CONTROLS, app }
}

/// Adds a legend and selects it, so its Format rows are checked: its Fit, Sizes and level weight
/// lists show the value chosen, here the longest of each (#3757).
fn select_legend(app: &mut RustGisApp, _: &egui::Context) {
    let legend = json!({"kind": "legend", "fit": "adjustColumnsAndSize", "sizes": "nested",
        "wrapWidth": 22.5, "titleBold": false, "layerNameBold": false, "labelBold": false});
    let added = app.run("layout.addElement", legend).expect("a legend is added");
    app.layout.selected = added["element"].as_u64().map(|id| id as u32);
}

/// Adds a text with a background and a shadow and selects it, so its Shadow rows are checked
/// (#3458).
fn select_shadowed_text(app: &mut RustGisApp, _: &egui::Context) {
    let text = json!({"kind": "text", "text": "Title", "background": {}, "shadow": {}});
    let added = app.run("layout.addElement", text).expect("a text is added");
    app.layout.selected = added["element"].as_u64().map(|id| id as u32);
}

/// Tests every [`PARTS`]th surface.
fn check(part: usize) {
    run(&mut harness(), &suite(), surfaces().into_iter().skip(part).step_by(PARTS).collect());
}

/// The fewest controls read on a surface, on average: a map with a pane open shows more.
const MIN_CONTROLS: usize = 60;

/// The sample project's app, with what differs between machines or costs time taken out.
fn app(surface: &str) -> RustGisApp {
    let mut app = RustGisApp::with_sample();
    // Drawing the map is half the time, and no control is in it. Infographics reads the layers shown.
    if surface != format!("pane {:?}", RightPane::Infographics) {
        for layer in &mut app.session.map_mut().layers {
            layer.visible = false;
        }
        app.session.map_mut().basemap = Default::default();
    } else {
        // Its labels are the map's, placed by the labeling engine.
        for layer in &mut app.session.map_mut().layers {
            layer.labels.enabled = false;
        }
    }
    let agent_menu = matches!(surface, "assistant model and agents menu" | "assistant agent conversation");
    app.assistant.agents_found = Some(if agent_menu { crate::agentthreads::installed_fixture() } else { Default::default() });
    if surface == "pane Script, long script" {
        app.workflow.script = (0..80).map(|i| format!("map.zoomIn {{\"step\": {i}}}\n")).collect();
    }
    let found = if surface == "assistant offer" { vec!["Claude Code", "Codex"] } else { Vec::new() };
    app.connect.detected = Some(found);
    // A configured provider keeps settings from opening over the menu and connection offer.
    if agent_menu || surface == "assistant offer" {
        let config = rustgis_assistant::Config { model: "m".into(), ..rustgis_assistant::Config::from_env("custom") };
        app.assistant.agent = Some(rustgis_assistant::Agent::new(config, &app.session));
        app.assistant.loaded = true;
    }
    app.ui.left = Some(LeftPane::Contents);
    app.ui.language = "en".into();
    app
}

#[test]
fn every_control_can_be_reached_0() {
    check(0);
}

#[test]
fn every_control_can_be_reached_1() {
    check(1);
}

#[test]
fn every_control_can_be_reached_2() {
    check(2);
}

#[test]
fn every_control_can_be_reached_3() {
    check(3);
}

/// Every surface is named once, so [`KNOWN`] lines mean one thing, and every line names one.
#[test]
fn known_problems_name_surfaces() {
    let names: Vec<String> = surfaces().into_iter().map(|s| s.name).collect();
    assert_eq!(names.iter().collect::<BTreeSet<_>>().len(), names.len());
    for line in KNOWN {
        assert!(
            names.iter().any(|n| SIZES.iter().any(|s| line.starts_with(&format!("{n} at {}: ", s.x)))),
            "{line}: no such surface. Remove the stale KNOWN entry"
        );
    }
    assert!(PANES.iter().all(|p| pane_command(*p).is_some()), "Give each pane in PANES an opening command in pane_command");
}

/// The test sees a problem of each kind, and a surface that doesn't open, so a test that stopped
/// seeing them doesn't pass.
#[test]
fn problems_are_seen() {
    let draw = |add: fn(&mut egui::Ui)| {
        let mut h: Harness = egui_kittest::Harness::builder().with_size(vec2(300.0, 400.0)).build_ui_state(
            move |ui, _: &mut RustGisApp| {
                add(ui);
                keep_frame(ui.ctx());
            },
            RustGisApp::with_sample(),
        );
        h.run_steps(3);
        problems(&mut h, "start test", true, &Bare::default())
    };
    const LABELS: [&str; 3] = ["A first long label", "A second long label", "A third long label"];
    let wide = |ui: &mut egui::Ui| {
        ui.horizontal(|ui| LABELS.map(|l| ui.button(l)));
    };
    assert_eq!(draw(wide), ["start test at 300: cut off Button \"A third long label\""]);
    // The same row is fine where it scrolls.
    let scrolled = |ui: &mut egui::Ui| {
        egui::ScrollArea::horizontal().show(ui, |ui| ui.horizontal(|ui| LABELS.map(|l| ui.button(l))));
    };
    assert_eq!(draw(scrolled), Vec::<String>::new());
    let on_top = |ui: &mut egui::Ui| {
        ui.put(Rect::from_min_size(egui::pos2(20.0, 20.0), vec2(120.0, 30.0)), egui::Button::new("Under"));
        ui.put(Rect::from_min_size(egui::pos2(90.0, 20.0), vec2(120.0, 30.0)), egui::Button::new("Over"));
        // A small button wholly on another is still on it.
        ui.put(Rect::from_min_size(egui::pos2(20.0, 80.0), vec2(120.0, 30.0)), egui::Button::new("Wide"));
        ui.put(Rect::from_min_size(egui::pos2(40.0, 86.0), vec2(16.0, 16.0)), egui::Button::new("x"));
    };
    // Two pairs of the same names: two lines.
    let twice = |ui: &mut egui::Ui| {
        for y in [20.0, 80.0] {
            ui.put(Rect::from_min_size(egui::pos2(20.0, y), vec2(120.0, 30.0)), egui::Button::new("Delete"));
            ui.put(Rect::from_min_size(egui::pos2(90.0, y), vec2(120.0, 30.0)), egui::Button::new("Rename"));
        }
    };
    assert_eq!(
        draw(twice),
        [
            "start test at 300: overlap Button \"Delete\" and Button \"Rename\"",
            "start test at 300: overlap Button \"Delete\" and Button \"Rename\" (2)"
        ]
    );
    // Named as a tab and its close button, but not one on the other's end: still on each other.
    let named = |ui: &mut egui::Ui| {
        ui.put(Rect::from_min_size(egui::pos2(20.0, 20.0), vec2(120.0, 30.0)), egui::Button::new("Project"));
        ui.put(Rect::from_min_size(egui::pos2(90.0, 20.0), vec2(120.0, 30.0)), egui::Button::new("Close Project"));
    };
    assert_eq!(draw(named), ["start test at 300: overlap Button \"Project\" and Button \"Close Project\""]);
    assert_eq!(
        draw(on_top),
        ["start test at 300: overlap Button \"Under\" and Button \"Over\"", "start test at 300: overlap Button \"Wide\" and Button \"x\""]
    );
    // Two buttons on each other below the scrolled-to part of a list, and a control taller than
    // the list beside a short one further down: both found once scrolled to.
    let list = |ui: &mut egui::Ui| {
        egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
            ui.add_space(400.0);
            let at = ui.cursor().min;
            ui.put(Rect::from_min_size(at, vec2(120.0, 30.0)), egui::Button::new("Lower"));
            ui.put(Rect::from_min_size(at + vec2(60.0, 0.0), vec2(120.0, 30.0)), egui::Button::new("Upper"));
            ui.add_space(40.0);
        });
    };
    assert_eq!(draw(list), ["start test at 300: overlap Button \"Lower\" and Button \"Upper\""]);
    // Two on each other between other rows below the visible part, which are the ones scrolled to.
    let middle = |ui: &mut egui::Ui| {
        egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
            ui.add_space(300.0);
            let at = ui.cursor().min;
            ui.put(Rect::from_min_size(at, vec2(120.0, 30.0)), egui::Button::new("First"));
            ui.put(Rect::from_min_size(at + vec2(60.0, 0.0), vec2(120.0, 30.0)), egui::Button::new("Second"));
            ui.add_space(40.0);
            let _ = ui.add_sized(vec2(120.0, 60.0), egui::Button::new("Tallest"));
            for _ in 0..3 {
                let _ = ui.button("Row");
            }
        });
    };
    assert_eq!(draw(middle), ["start test at 300: overlap Button \"First\" and Button \"Second\""]);
    let tall = |ui: &mut egui::Ui| {
        egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
            let _ = ui.add_sized(vec2(120.0, 300.0), egui::Button::new("Tall"));
            ui.add_space(40.0);
            let _ = ui.add_sized(vec2(120.0, 30.0), egui::Button::new("Short"));
        });
    };
    assert_eq!(draw(tall), ["start test at 300: cut off Button \"Tall\" and 1 more"]);
    // On a surface other than the ribbon's, a control the bare window hasn't got, or has
    // elsewhere, is checked wherever it is, at the top too.
    let mut h: Harness = egui_kittest::Harness::builder().with_size(vec2(300.0, 400.0)).build_ui_state(
        |ui, _: &mut RustGisApp| {
            ui.horizontal(|ui| LABELS.map(|l| ui.button(l)));
            keep_frame(ui.ctx());
        },
        RustGisApp::with_sample(),
    );
    h.run_steps(3);
    assert_eq!(problems(&mut h, "pane test", false, &Bare::default()), ["pane test at 300: cut off Button \"A third long label\""]);
    let bare = Bare::of(&h);
    assert_eq!(
        problems(&mut h, "pane test", false, &bare),
        Vec::<String>::new(),
        "what the bare window shows is left to the ribbon's surfaces"
    );
    // A control of the surface on one of the window's, which stays where it was, is on it.
    let mut h: Harness = egui_kittest::Harness::builder().with_size(vec2(300.0, 400.0)).build_ui_state(
        |ui, on: &mut RustGisApp| {
            ui.put(Rect::from_min_size(egui::pos2(20.0, 20.0), vec2(120.0, 30.0)), egui::Button::new("Window's"));
            if on.ui.backstage {
                ui.put(Rect::from_min_size(egui::pos2(90.0, 20.0), vec2(120.0, 30.0)), egui::Button::new("Surface's"));
            }
            keep_frame(ui.ctx());
        },
        RustGisApp::with_sample(),
    );
    h.run_steps(3);
    let bare = Bare::of(&h);
    h.state_mut().ui.backstage = true;
    h.run_steps(3);
    assert_eq!(problems(&mut h, "pane test", false, &bare), ["pane test at 300: overlap Button \"Window's\" and Button \"Surface's\""]);
    // And one it lies on only once scrolled to: a control of the window over the middle of a list.
    let mut h: Harness = egui_kittest::Harness::builder().with_size(vec2(300.0, 400.0)).build_ui_state(
        |ui, on: &mut RustGisApp| {
            let top = ui.cursor().min;
            if on.ui.backstage {
                egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                    ui.add_space(400.0);
                    let _ = ui.add_sized(vec2(120.0, 30.0), egui::Button::new("Deep"));
                    ui.add_space(400.0);
                });
            }
            ui.put(Rect::from_min_size(top + vec2(0.0, 85.0), vec2(120.0, 30.0)), egui::Button::new("Window's"));
            keep_frame(ui.ctx());
        },
        RustGisApp::with_sample(),
    );
    h.run_steps(3);
    let bare = Bare::of(&h);
    h.state_mut().ui.backstage = true;
    h.run_steps(3);
    assert_eq!(
        problems(&mut h, "pane test", false, &bare),
        ["pane test at 300: text \"Window's\" on text \"Deep\"", "pane test at 300: overlap Button \"Deep\" and Button \"Window's\""],
        "their labels too, once scrolled to"
    );
    // Text painted on text, with no control: a caption run into the next.
    let painted = |ui: &mut egui::Ui| {
        let font = egui::FontId::proportional(14.0);
        ui.painter().text(egui::pos2(20.0, 20.0), egui::Align2::LEFT_TOP, "First caption", font.clone(), egui::Color32::WHITE);
        ui.painter().text(egui::pos2(70.0, 22.0), egui::Align2::LEFT_TOP, "Second caption", font, egui::Color32::WHITE);
    };
    assert_eq!(draw(painted), ["start test at 300: text \"First caption\" on text \"Second caption\""]);
    // Captions on each other in a row of a list out of view, which no probe scrolls to: compared
    // whole, as they are in the same scrolled area.
    let hidden = |ui: &mut egui::Ui| {
        egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
            ui.add_space(300.0);
            let at = ui.cursor().min;
            let font = egui::FontId::proportional(14.0);
            ui.painter().text(at, egui::Align2::LEFT_TOP, "Hidden first", font.clone(), egui::Color32::WHITE);
            ui.painter().text(at + vec2(40.0, 2.0), egui::Align2::LEFT_TOP, "Hidden second", font, egui::Color32::WHITE);
            ui.add_space(300.0);
        });
    };
    assert_eq!(draw(hidden), ["start test at 300: text \"Hidden first\" on text \"Hidden second\""]);
    // A menu longer than the window, and a context menu with two items on each other: each found
    // once it is opened.
    let menu = |add: fn(&mut egui::Ui)| {
        let mut h: Harness = egui_kittest::Harness::builder().with_size(vec2(300.0, 400.0)).build_ui_state(
            move |ui, _: &mut RustGisApp| {
                add(ui);
                keep_frame(ui.ctx());
            },
            RustGisApp::with_sample(),
        );
        h.run_steps(3);
        menus(&mut h, "pane test", false, &Bare::default())
    };
    let long = |ui: &mut egui::Ui| {
        let button = ui.button("Long menu");
        egui::Popup::menu(&button).show(|ui| {
            for i in 0..40 {
                let _ = ui.button(format!("Item {i}"));
            }
        });
    };
    let found = menu(long);
    assert!(
        !found.is_empty()
            && found.iter().all(|f| f.starts_with("pane test at 300: in the menu of Button \"Long menu\": cut off Button \"Item ")),
        "{found:?}"
    );
    let context = |ui: &mut egui::Ui| {
        let _ = ui.button("Row").context_menu(|ui| {
            let at = ui.cursor().min;
            ui.put(Rect::from_min_size(at, vec2(120.0, 24.0)), egui::Button::new("Rename"));
            ui.put(Rect::from_min_size(at + vec2(60.0, 0.0), vec2(120.0, 24.0)), egui::Button::new("Delete"));
        });
    };
    assert_eq!(menu(context), ["pane test at 300: in the menu of Button \"Row\": overlap Button \"Rename\" and Button \"Delete\""]);
    // A command that succeeds without showing what it should.
    let mut h = harness();
    let unopened = Surface::new("pane Tools", vec![("ui.tab", json!({"tab": "Data"}))], |a, _| a.ui.right.is_some());
    assert_eq!(open(&mut h, &suite(), &unopened), Err("pane Tools: not shown".into()));
}
