//! Every control on the phone's surfaces can be reached, in a long language, upright and on its
//! side: the map with nothing raised, each sheet, and the views the Layers sheet opens. The check
//! is the desktop's (`rustgis_ui_egui::layout_reach`).

use super::*;
use egui_kittest::kittest::Queryable;
use rustgis_ui_egui::layout_reach::{Suite, Surface, Window, keep_frame, run};

/// A small phone upright, and on its side.
const SIZES: [Vec2; 2] = [Vec2::new(360.0, 760.0), Vec2::new(800.0, 360.0)];

/// Problems there are today, as the check names them. Only take lines out.
const KNOWN: &[&str] = &[];

/// The fewest controls read on a surface, on average: the bar and the map's buttons, and a sheet's.
const MIN_CONTROLS: usize = 6;

/// The sample project in the touch interface, its map not drawn: no control is in it.
fn app(_surface: &str) -> RustGisApp {
    let mut app = RustGisApp::with_sample();
    app.chrome = Some(chrome);
    for layer in &mut app.session.map_mut().layers {
        layer.visible = false;
    }
    app.session.map_mut().basemap = Default::default();
    app.ui.language = "en".into();
    app
}

/// `name`: the sheet `shown` raised after `commands`.
fn sheet_surface(name: &str, commands: Vec<(&'static str, Value)>, shown: Sheet) -> Surface {
    Surface::new(name, commands, move |_, ctx| sheet(ctx) == shown).then(move |_, ctx| set_sheet(ctx, shown))
}

/// Every surface of the phone tested.
fn surfaces() -> Vec<Surface> {
    let layout = ("layout.new", json!({"page": "a4", "template": "map"}));
    vec![
        Surface::new("phone map", Vec::new(), |_, ctx| sheet(ctx) == Sheet::None).bare(),
        Surface::new("phone coded error", Vec::new(), |a, _| !a.map.toasts.is_empty()).then(|app, _| {
            app.session.notify("[error.memory-budget-exceeded] The output grid is too large.\n\noriginal workspace details", true);
        }),
        Surface::new("phone coded error, details", Vec::new(), |a, _| !a.map.toasts.is_empty()).then(|app, ctx| {
            app.session.notify("[error.memory-budget-exceeded] The output grid is too large.\n\noriginal workspace details", true);
            ctx.data_mut(|d| d.insert_temp(egui::Id::unique("expand toast details"), true));
        }),
        sheet_surface("phone layers", Vec::new(), Sheet::Layers),
        // With a layout, the sheet lists the project's views too.
        sheet_surface("phone layers, views", vec![layout], Sheet::Layers),
        sheet_surface("phone more", Vec::new(), Sheet::More),
        // A missing file and a geometry check's row, each with its actions and Details.
        sheet_surface("phone needs attention", Vec::new(), Sheet::Attention).then(|app, ctx| {
            crate::tests::needing_attention(app);
            set_sheet(ctx, Sheet::Attention);
        }),
        // Exclude asking for its reason, in a box that opens the system's text field.
        Surface::new("phone needs attention, excluding", Vec::new(), |app, ctx| sheet(ctx) == Sheet::Attention && app.exclude_form_open())
            .then(|app, ctx| {
                crate::tests::needing_attention(app);
                app.services.enter_text = Some(Box::new(|_| Ok(())));
                app.open_exclude_form("Parcels");
                set_sheet(ctx, Sheet::Attention);
            }),
        // The position's rows, shown while it is.
        sheet_surface("phone more, position", Vec::new(), Sheet::More).then(|app, ctx| {
            app.locate = true;
            set_sheet(ctx, Sheet::More);
        }),
        sheet_surface("phone capture point", vec![("layer.select", json!({"layer": "Cities"}))], Sheet::Capture),
        sheet_surface("phone capture polygon", vec![("layer.select", json!({"layer": "Countries"}))], Sheet::Capture),
        // Until a provider is set up, its settings.
        Surface::new("phone assistant", Vec::new(), |_, ctx| sheet(ctx) == Sheet::Assistant)
            .then(|_, ctx| assistant::raise(ctx, assistant::Height::Full)),
        Surface::new("phone designer", vec![("ui.modelDesigner", Value::Null)], |app, _| app.mb.shown()),
    ]
}

/// The phone's window: the app in the touch interface, run a frame at a time.
struct Phone(egui_kittest::Harness<'static, RustGisApp>);

impl Window for Phone {
    fn ctx(&self) -> &egui::Context {
        &self.0.ctx
    }

    fn app(&mut self) -> &mut RustGisApp {
        self.0.state_mut()
    }

    fn run_steps(&mut self, steps: usize) {
        self.0.run_steps(steps);
        if self.0.ctx.data_mut(|d| d.remove_temp::<bool>(egui::Id::unique("expand toast details"))).unwrap_or(false) {
            self.0.get_by_label(rustgis_ui_egui::i18n::t("Technical details")).click();
            self.0.run_steps(4);
        }
    }

    fn event(&mut self, event: egui::Event) {
        self.0.event(event);
    }

    fn set_size(&mut self, size: Vec2) {
        self.0.set_size(size);
    }
}

#[test]
fn every_control_can_be_reached_on_a_phone() {
    let harness = egui_kittest::Harness::builder().with_size(SIZES[0]).with_step_dt(0.25).build_ui_state(
        |ui, app: &mut RustGisApp| {
            let ctx = ui.ctx().clone();
            // Keep transient controls present on all surfaces while every widget is probed.
            for toast in &mut app.map.toasts {
                toast.at = ctx.input(|i| i.time);
            }
            app.logic(&ctx);
            app.ui(ui);
            keep_frame(&ctx);
        },
        app("bare"),
    );
    let suite = Suite { sizes: SIZES.to_vec(), known: KNOWN, min_controls: MIN_CONTROLS, app };
    run(&mut Phone(harness), &suite, surfaces());
}
