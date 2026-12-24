//! A Shapefile written in another system while datum grids arrive is refused, as its parts would
//! describe some rows by one conversion and others by another (it converts each row as it writes
//! it, after sizing its columns). Its own test binary: grids are process-wide.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rustgis_data::raster::{Crs, crs};
use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};

/// Says grids arrived at its `at`th look at Cancel (counted from 1; 0 for never), and keeps the
/// order of its looks and of the bars begun: the write begins its bar once its columns are sized,
/// before it encodes the rows.
struct Arrives {
    at: usize,
    looks: AtomicUsize,
    /// Each bar begun, by the looks before it.
    begun: Mutex<Vec<usize>>,
}

impl Arrives {
    fn at(at: usize) -> Arc<Self> {
        Arc::new(Self { at, looks: AtomicUsize::new(0), begun: Mutex::new(Vec::new()) })
    }
}

impl rustgis_data::progress::Probe for Arrives {
    fn cancelled(&self) -> bool {
        if self.looks.fetch_add(1, Ordering::SeqCst) + 1 == self.at {
            crs::grids_changed();
        }
        false
    }
    fn begin(&self, _: u64) {
        self.begun.lock().unwrap().push(self.looks.load(Ordering::SeqCst));
    }
    fn advance(&self, _: u64) {}
}

#[test]
fn a_shapefile_written_as_grids_arrive_is_refused_and_leaves_the_destination() {
    let dir = tempfile::tempdir().unwrap();
    let nad27 = Crs::Epsg(4267);
    // Lines, as a point layer is written from a converted copy.
    let mut ds = Dataset::new("lines", GeometryType::Polyline, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..5_000i32 {
        let x = -100.0 + f64::from(i) * 1e-4;
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(x, 40.0), Coord::new(x, 40.001)]])), vec![Value::Int(i64::from(i))]);
    }
    (ds.held_in, ds.crs) = (nad27, Some(nad27));
    let path = dir.path().join("out.shp");
    // Where the write looks: its last bar begins once the columns are sized, so the look after it
    // is the first as the rows are encoded.
    let counted = Arrives::at(0);
    {
        let _probe = rustgis_data::progress::install(Some(counted.clone()));
        rustgis_data::io::write_path_in(&ds, &dir.path().join("counted.shp"), Crs::LonLat).unwrap();
    }
    let sizing = *counted.begun.lock().unwrap().last().unwrap();
    let looks = counted.looks.load(Ordering::SeqCst);
    assert!(0 < sizing && sizing < looks, "{sizing} looks sizing, of {looks}");
    // Grids arriving as the columns are sized, then at the first look as the rows are encoded.
    for at in [sizing / 2 + 1, sizing + 1] {
        std::fs::write(&path, b"before").unwrap();
        let written = {
            let _probe = rustgis_data::progress::install(Some(Arrives::at(at)));
            rustgis_data::io::write_path_in(&ds, &path, Crs::LonLat)
        };
        let Err(e) = written else { panic!("look {at} of {looks}, {sizing} sizing: written") };
        let e = e.to_string();
        assert!(e.contains("datum grids became available"), "look {at}: {e}");
        assert_eq!(std::fs::read(&path).unwrap(), b"before", "look {at}");
    }
    // With no grid arriving, it is written.
    rustgis_data::io::write_path_in(&ds, &path, Crs::LonLat).unwrap();
    assert_ne!(std::fs::read(&path).unwrap(), b"before");
}
