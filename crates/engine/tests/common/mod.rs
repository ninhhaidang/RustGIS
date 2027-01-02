#![allow(dead_code, reason = "shared test helpers; each integration crate uses a subset")]

use rustgis_engine::{Project, Session, cmd};
use serde_json::{Value, json};

pub mod block_fixture;
pub mod credit_fixture;
pub mod export_files_fixture;
#[cfg(not(target_arch = "wasm32"))]
pub mod gpkg_regression_fixture;
pub mod layer_fixtures;
pub mod layout_notices;
pub mod mesh_fixture;
pub mod picture_fixture;
pub mod raster_fixture;
pub mod scaled_raster_fixture;
pub mod session_fixtures;
pub mod temp_dir;

pub static NO_CLASS_LABELS: rustgis_map::layout::ClassLabels = rustgis_map::layout::ClassLabels::NONE;
pub static NO_HIDDEN_CLASSES: rustgis_map::layout::HiddenClasses = rustgis_map::layout::HiddenClasses::NONE;

/// Keeps tests away from the computer they run on, as the engine's unit tests are under
/// `cfg(test)`: the user's installed plugins (and what they remember, kept in the plugins folder),
/// the Shapefile index and worldview caches, and the system's worldview.
pub fn isolate() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let dir = std::env::temp_dir().join(format!("rustgis-test-plugins-{}", std::process::id()));
        rustgis_plugins::store::set_dir(Some(dir));
        #[cfg(not(target_arch = "wasm32"))]
        rustgis_data::source::shp::use_temporary_index_dir();
        rustgis_engine::sample::keep_downloads(false);
        rustgis_engine::sample::detect_worldview(false);
    });
}

/// A session on `project`, kept away from the computer ([`isolate`]). Tests here open sessions
/// through this, never `Session::new`, as nothing else runs before them. Isolation starts at this
/// call: setup before it that reads one of those places calls [`isolate`] first.
pub fn new_session(project: Project) -> Session {
    isolate();
    Session::new(project)
}

pub fn world() -> Session {
    let mut s = new_session(Project::default());
    s.run("project.sample", &Value::Null).unwrap();
    s
}

/// [`world`] with only its cities, rivers, lakes and countries, for tests of how layers are ordered,
/// grouped or listed, which the sample's disputed areas would only lengthen.
pub fn four_layer_world() -> Session {
    let mut s = world();
    let id = s.map().layer_by_name("Disputed areas").unwrap().id;
    s.map_mut().remove_layers(&[id]);
    s
}

/// Adds a `map` template layout whose credits leave out `{date}`: the clock's date, so whole pages
/// drawn either side of midnight would differ (#4020).
pub fn map_layout(s: &mut Session) {
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let mut dropped = 0;
    for e in &mut s.project.layouts.last_mut().unwrap().elements {
        if let rustgis_map::layout::ElementKind::Text { text, .. } = &mut e.kind
            && text.contains(" · {date}")
        {
            *text = text.replace(" · {date}", "");
            dropped += 1;
        }
    }
    // A changed credit would leave `{date}` in and bring the midnight flake back unnoticed.
    assert_eq!(dropped, 1, "the `map` template's credit no longer ends ` · {{date}}`");
}

/// 64-bit FNV-1a over one byte slice.
#[cfg(not(target_arch = "wasm32"))]
pub fn fnv_bytes(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// A layer of points read from GeoJSON, one for each value given, in that order: the integer
/// field `n` holds it, the text field `code` its digits, the text field `name` "h" and them.
pub fn numbered_points(values: &[i64]) -> Session {
    let feats: Vec<Value> = values
        .iter()
        .enumerate()
        .map(|(i, n)| {
            json!({"type": "Feature", "geometry": {"type": "Point", "coordinates": [i as f64 * 0.1, 0.0]},
                "properties": {"n": n, "code": n.to_string(), "name": format!("h{n}")}})
        })
        .collect();
    let text = json!({"type": "FeatureCollection", "features": feats}).to_string();
    let (ds, _) = rustgis_data::io::read_geojson(&text, "Herds").unwrap();
    let ty = |f: &str| ds.fields[ds.field_index(f).unwrap()].ty;
    assert_eq!(
        (ty("n"), ty("code"), ty("name")),
        (rustgis_data::FieldType::Integer, rustgis_data::FieldType::Text, rustgis_data::FieldType::Text)
    );
    let mut s = new_session(Project::default());
    let id = s.map_mut().add_dataset(ds);
    s.active_layer = Some(id);
    s
}

/// Removes the file when dropped.
#[cfg(not(target_arch = "wasm32"))]
pub fn scopeguard_remove(path: &std::path::Path) -> impl Drop + use<'_> {
    struct Remove(std::path::PathBuf);
    impl Drop for Remove {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    Remove(path.to_path_buf())
}

/// Checks the severity of a notice recorded by an already-isolated session.
pub fn is_warning(s: &Session, notice: &rustgis_engine::Notice) -> bool {
    use rustgis_data::diagnostics::Severity;
    s.diagnostics.records().iter().any(|r| Some(r.id) == notice.record() && r.severity == Severity::Warning)
}
