//! Every control on the phone's surfaces can be reached, in a long language, upright and on its
//! side: the map with nothing raised, each sheet, and the views the Layers sheet opens. The check
//! is the desktop's (`rustgis_ui_egui::layout_reach`).

use super::*;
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
        sheet_surface("phone layers", Vec::new(), Sheet::Layers),
        // With a layout, the sheet lists the project's views too.
        sheet_surface("phone layers, views", vec![layout], Sheet::Layers),
        sheet_surface("phone more", Vec::new(), Sheet::More),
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
            app.logic(&ctx);
            app.ui(ui);
            keep_frame(&ctx);
        },
        app("bare"),
    );
    let suite = Suite { sizes: SIZES.to_vec(), known: KNOWN, min_controls: MIN_CONTROLS, app };
    run(&mut Phone(harness), &suite, surfaces());
}
