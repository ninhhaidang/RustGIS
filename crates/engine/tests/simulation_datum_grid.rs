//! Points simulated ahead for a project whose system waits for a datum grid are added at the first
//! asking, and refused when a grid comes after they were made (#5622). Its own test binary: grids
//! are process-wide.
#![expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]

use rustgis_analysis::control::Control;
use rustgis_data::raster::{Crs, crs};
use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
use rustgis_engine::cmd::reads::{Read, read_ahead, read_land};
use rustgis_engine::{Project, Session};
use serde_json::json;

#[test]
fn a_simulation_that_waited_for_a_grid_is_added() {
    // Every wait brings a grid.
    crs::set_grid_waiter(Some(|_, _| crs::grids_changed()));
    let mut project = Project::default();
    project.coordinate_system = Some(Crs::Epsg(32040));
    let mut s = Session::new(project);
    let ring = [(-99.0, 29.0), (-98.0, 29.0), (-98.0, 30.0), (-99.0, 30.0), (-99.0, 29.0)].map(|(x, y)| Coord::new(x, y)).to_vec();
    let mut ds = Dataset::new("Parcels", GeometryType::Polygon, vec![]);
    ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
    rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
    let made = |s: &mut Session| -> Read {
        let ahead = read_ahead(s, "analysis.simulate", &json!({"layer": "Parcels", "count": 3, "name": "Dots"})).unwrap();
        std::thread::spawn(move || ahead.run_waiting_for_grids(&Control::new())).join().unwrap().unwrap()
    };
    let before = crs::grid_generation();
    let read = made(&mut s);
    assert!(crs::grid_generation() > before, "nothing waited for a grid");
    read_land(&mut s, read).unwrap();
    let dots = &s.map().layer_by_name("Dots").unwrap().dataset;
    assert_eq!((dots.features.len(), dots.held_in), (3, Crs::Epsg(32040)));
    let read = made(&mut s);
    crs::grids_changed();
    let refused = read_land(&mut s, read).unwrap_err();
    assert!(refused.contains("ask again"), "{refused}");
}
