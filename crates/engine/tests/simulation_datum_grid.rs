//! Points simulated ahead for a project whose system waits for a datum grid are added at the first
//! asking, also when another grid comes after they were made, and refused when one comes between the
//! polygons' conversion and theirs (#5622). Its own test binary: grids are process-wide.
#![expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]

use rustgis_analysis::control::Control;
use rustgis_data::raster::{Crs, crs};
use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
use rustgis_engine::cmd::reads::{read_ahead, read_land};
use rustgis_engine::{Project, Session};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

/// A session with Parcels, held in `held`, in a project in EPSG:32040 (NAD27, which takes a grid).
fn parcels(held: Crs) -> Session {
    let mut project = Project::default();
    project.coordinate_system = Some(Crs::Epsg(32040));
    let mut s = Session::new(project);
    let ring = [(-99.0, 29.0), (-98.0, 29.0), (-98.0, 30.0), (-99.0, 30.0), (-99.0, 29.0)].map(|(x, y)| Coord::new(x, y)).to_vec();
    let mut ds = Dataset::new("Parcels", GeometryType::Polygon, vec![]);
    ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
    ds.hold_as(held, Some(held)).unwrap();
    rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
    s
}

/// A grid that comes from elsewhere when the run first looks at Cancel, which is as it scans the
/// polygons, before it makes the points.
#[derive(Default)]
struct Arriving(AtomicBool);

impl rustgis_data::progress::Probe for Arriving {
    fn cancelled(&self) -> bool {
        if !self.0.swap(true, Ordering::Relaxed) {
            crs::grids_changed();
        }
        false
    }
    fn begin(&self, _: u64) {}
    fn advance(&self, _: u64) {}
}

#[test]
fn a_simulation_is_refused_only_for_a_grid_that_comes_between_its_conversions() {
    let asked = json!({"layer": "Parcels", "count": 3, "name": "Dots"});
    // Every wait brings a grid. Parcels in EPSG:4267 (NAD27) are converted, and so are their points.
    crs::set_grid_waiter(Some(|_, _| crs::grids_changed()));
    for held in [Crs::LonLat, Crs::Epsg(4267)] {
        let mut s = parcels(held);
        let ahead = read_ahead(&mut s, "analysis.simulate", &asked).unwrap();
        let before = crs::grid_generation();
        let read = std::thread::spawn(move || ahead.run_waiting_for_grids(&Control::new())).join().unwrap().unwrap();
        assert!(crs::grid_generation() > before, "{held:?}: nothing waited for a grid");
        // A later line of a script waits for a grid of its own.
        crs::grids_changed();
        read_land(&mut s, read).unwrap();
        let dots = &s.map().layer_by_name("Dots").unwrap().dataset;
        assert_eq!((dots.features.len(), dots.held_in), (3, Crs::Epsg(32040)), "{held:?}");
    }
    for held in [Crs::LonLat, Crs::Epsg(4267)] {
        let mut s = parcels(held);
        let arriving = std::sync::Arc::new(Arriving::default());
        let _probe = rustgis_data::progress::install(Some(arriving.clone()));
        let made = s.run("analysis.simulate", &asked);
        assert!(arriving.0.load(Ordering::Relaxed), "{held:?}: no grid came");
        if held == Crs::LonLat {
            assert_eq!(made.unwrap()["points"], 3, "the points are converted once, with the grid");
        } else {
            assert!(made.as_ref().is_err_and(|e| e.contains("a datum grid arrived") && e.contains("ask again")), "{made:?}");
        }
    }
}
