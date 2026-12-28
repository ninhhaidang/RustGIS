//! Zoom To Layer, Full Extent and Zoom Frame on a layer read in place with a definition query
//! (#4301): a database that applies the query measures the extent of the features it shows; a
//! file isn't read whole to find them, and is zoomed to whole with a notice.

use rustgis_data::source::{Batch, FeatureSource, Narrowed, Request, SourceInfo};
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
use serde_json::json;
use std::borrow::Cow;

use crate::{Project, Session};

/// A database read in place: it applies a definition query exactly as it reads, and measures the
/// extent of the rows it keeps.
struct Database(Box<dyn FeatureSource>);
impl FeatureSource for Database {
    fn info(&self) -> &SourceInfo {
        self.0.info()
    }
    fn read(&self, req: &Request) -> rustgis_data::Result<Batch> {
        self.0.read(req)
    }
    fn measured_extent(&self) -> Option<rustgis_data::Result<rustgis_geom::Extent>> {
        Some(Ok(self.0.info().extent))
    }
    fn narrowed(&self, query: &rustgis_data::query::Expr, fields: &[Field]) -> Option<Narrowed> {
        let mut all = Dataset::new("db", self.0.info().geometry_type, fields.to_vec());
        all.features = self.0.read(&Request::all()).ok()?.features.into();
        let mut kept = Dataset::new("db", self.0.info().geometry_type, fields.to_vec());
        for r in (0..all.features.len()).filter(|&r| rustgis_data::query::eval(query, &all, r)) {
            let f = all.features.row(r)?;
            kept.push(f.geometry().map(Cow::into_owned), (0..fields.len()).map(|i| f.value(i).to_value()).collect());
        }
        let source = rustgis_data::source::open_bytes("kept.fgb", rustgis_data::source::fgb::write(&kept).ok()?, None).ok()?;
        Some(Narrowed { source: Box::new(Database(source)), applied: rustgis_data::source::Applied::Exactly })
    }
}

/// Five sites 0 to 40 east, site 3 at 30.
fn sites() -> Dataset {
    let mut ds = Dataset::new("sites", GeometryType::Point, vec![Field::new("site", FieldType::Integer)]);
    for i in 0..5 {
        ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(f64::from(i) * 10.0, 5.0))), vec![Cell::Int(i64::from(i))]);
    }
    ds
}

/// Adds the sites as layer `name`, read in place from a [`Database`] (`database`) or a file:
/// its id.
pub(super) fn sites_in_place(s: &mut Session, name: &str, database: bool) -> u32 {
    let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&sites()).unwrap());
    let file = rustgis_data::source::open_shared("sites.fgb", bytes.clone(), None).unwrap();
    let handle: Box<dyn FeatureSource> = if database { Box::new(Database(file)) } else { file };
    let source = rustgis_map::source::SourceLayer::from_bytes("sites.fgb", bytes, None, handle);
    let id = s.map().layers.iter().map(|l| l.id).max().unwrap_or(0) + 1;
    let mut layer = rustgis_map::Layer::new_streamed(id, source);
    layer.name = name.into();
    s.map_mut().layers.push(layer);
    id
}

#[test]
fn zooms_to_a_layer_read_in_place_follow_its_definition_query() {
    // Said of the layer, by its name.
    let said = |s: &Session, mark, id: u32| {
        let name = &s.map().layer(id).unwrap().name;
        let about = format!("{name}: zoomed to the whole layer, not only the features its definition query shows");
        s.notices_since(mark).iter().filter(|n| n.text.starts_with(&about)).count()
    };
    for database in [true, false] {
        let mut s = Session::new(Project::default());
        let id = sites_in_place(&mut s, "sites", database);
        let whole = s.map().layer(id).unwrap().extent();
        s.run("layer.definitionQuery", &json!({"layer": id, "where": "site = 3"})).unwrap();
        let mark = s.notice_mark();
        s.run("layer.zoomTo", &json!({"layer": id})).unwrap();
        let shown = s.map().layer(id).unwrap().shown_extent();
        if database {
            assert_eq!(shown, rustgis_geom::Extent::new(30.0, 5.0, 30.0, 5.0));
            assert!((s.map().center_lonlat().x - 30.0).abs() < 1e-6, "{:?}", s.map().center_lonlat());
            assert_eq!(said(&s, mark, id), 0);
        } else {
            assert_eq!(shown, whole);
            assert_eq!(said(&s, mark, id), 1, "a file is zoomed to whole, and says so");
        }
        // The page's frame too, measuring for itself: another query of the same site.
        s.run("layer.definitionQuery", &json!({"layer": id, "where": "site = 3 OR site = 9"})).unwrap();
        s.run("layout.new", &json!({"page": "a4", "orientation": "portrait", "template": "map"})).unwrap();
        let mark = s.notice_mark();
        s.run("layout.frameZoom", &json!({"to": "layer", "layer": id})).unwrap();
        let Some(rustgis_map::layout::ElementKind::MapFrame { center, .. }) =
            s.project.layouts[0].first_frame().and_then(|f| s.project.layouts[0].element(f)).map(|e| e.kind.clone())
        else {
            panic!("no frame")
        };
        if database {
            assert!((center.x - 30.0).abs() < 1e-6, "{center:?}");
        }
        assert_eq!(said(&s, mark, id), usize::from(!database));
        // A query nothing passes leaves nothing to zoom to.
        s.run("layer.definitionQuery", &json!({"layer": id, "where": "site = 9"})).unwrap();
        assert_eq!(s.run("layer.zoomTo", &json!({"layer": id})).is_err(), database);
    }
}

/// A zoom that asks a database for an extent reaches the network: a caller refused it can't zoom
/// to that layer with any of the three zooms, but still can to a file, which isn't read for it.
#[test]
fn a_zoom_that_asks_a_database_needs_the_network() {
    use crate::policy::{AgentAccess, Call, Effect, Effects, Outcome, Revocation, Scope};
    struct LocalOnly;
    impl Revocation for LocalOnly {
        fn allows(&self, effects: Effects) -> bool {
            !effects.contains(Effect::Network)
        }
    }
    let scope = Scope::agent(AgentAccess::Allow, false, "shown-extent-network", None, std::sync::Arc::new(LocalOnly));
    let review = |s: &Session, command: &str, p: serde_json::Value| s.review(&scope, &Call::command(command, p));
    for database in [true, false] {
        let mut s = Session::new(Project::default());
        let id = sites_in_place(&mut s, "sites", database);
        // Its source by a web address, which the network reaches (as a database's is).
        s.map_mut().layer_mut(id).unwrap().source.as_mut().unwrap().path = Some("https://sites.invalid/sites.fgb".into());
        s.run("layer.definitionQuery", &json!({"layer": id, "where": "site = 3"})).unwrap();
        s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
        for (command, p) in
            [("layer.zoomTo", json!({"layer": id})), ("map.zoomFull", json!({})), ("layout.frameZoom", json!({"to": "layer", "layer": id}))]
        {
            let outcome = review(&s, command, p);
            if database {
                assert!(matches!(outcome, Outcome::Refused(_)), "{command} asks the database without the network");
            } else {
                assert!(matches!(outcome, Outcome::Allowed), "{command} reads nothing of a file");
            }
        }
    }
}

/// A zoom run on the desktop's window thread (a task or script) doesn't ask the database there:
/// what was measured before is forgotten, as the rows may have changed since, and the layer is
/// zoomed to whole with a notice saying why.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_zoom_on_the_window_thread_forgets_what_was_measured() {
    let mut s = Session::new(Project::default());
    let id = sites_in_place(&mut s, "sites", true);
    s.run("layer.definitionQuery", &json!({"layer": id, "where": "site = 3"})).unwrap();
    s.run("layer.zoomTo", &json!({"layer": id})).unwrap();
    assert_eq!(s.map().layer(id).unwrap().shown_extent(), rustgis_geom::Extent::new(30.0, 5.0, 30.0, 5.0));
    s.statistics_window_thread = Some(std::thread::current().id());
    let mark = s.notice_mark();
    s.run("layer.zoomTo", &json!({"layer": id})).unwrap();
    let l = s.map().layer(id).unwrap();
    assert_eq!(l.shown_extent(), l.extent());
    let said = s.notices_since(mark).iter().filter(|n| n.text.contains("measuring it here would hold the window")).count();
    assert_eq!(said, 1);
}
