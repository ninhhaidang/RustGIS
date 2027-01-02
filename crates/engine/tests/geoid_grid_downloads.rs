//! The geoid models and datum grids a conversion of heights needs, downloaded when the user turns
//! that on (#2032 phase D): the conversion waits for them, a refusal names those it lacks, and one
//! that went on with a less accurate model says so. Its own test binary: grids are process-wide. No
//! network: the "server" hands out the grids in `rustgis-data`'s test data, cut from PROJ's.
//!
//! References: PROJ 9.9.1, network off, with the same files (`cs2cs --3d -d 12`):
//! `EPSG:4979 EPSG:4326+5773 <<< "47.25 8.5 600"`: 552.627593994141;
//! `EPSG:4269 EPSG:4269+5703 <<< "39 -89 200"`: 231.798491462148, and 231.779570695548 without
//! `us_noaa_g1999u07.tif`.

use rustgis_data::crs_block::CrsBlock;
use rustgis_data::raster::{Crs, crs};
use rustgis_data::source::edits::{Edits, HeldIn};
use rustgis_data::source::gpkg;
use rustgis_data::{Coord, Dataset, Geometry, GeometryType, Shape, Zm, ZmDrops};
use rustgis_engine::{Project, Session, grids};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

/// The grids asked for of the server.
static ASKED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The grid the server doesn't have now.
static WITHOUT: Mutex<&str> = Mutex::new("");

/// PROJ's grid server, as far as these grids go.
fn server(url: &str, _max: usize, _timeout: std::time::Duration) -> Result<Vec<u8>, String> {
    let name = url.strip_prefix("https://cdn.proj.org/").ok_or_else(|| format!("not PROJ's grid server: {url}"))?;
    ASKED.lock().unwrap().push(name.to_string());
    if *WITHOUT.lock().unwrap() == name {
        return Err("HTTP 404".to_string());
    }
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../data/tests/data/geoid-grids/");
    std::fs::read(format!("{dir}{name}")).map_err(|_| "HTTP 404".to_string())
}

/// Removes a test's folder when dropped, a failed assertion included.
struct Scratch(std::path::PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn asked() -> Vec<String> {
    let mut asked = std::mem::take(&mut *ASKED.lock().unwrap());
    asked.sort();
    asked
}

/// Points in `crs` with heights above its ellipsoid.
fn layer(crs: Crs, places: &[(f64, f64, f64)]) -> Dataset {
    let mut ds = Dataset::new("heights", GeometryType::Point, vec![]);
    ds.held_in = crs;
    ds.crs_block = Some(CrsBlock::ellipsoidal());
    for (i, &(x, y, z)) in places.iter().enumerate() {
        let g = Geometry::Point(Coord::new(x, y));
        ds.push(Some(g.clone()), vec![]);
        let shape = Shape::with_zm(g, Zm::new(Some(vec![z]), None).unwrap()).unwrap();
        ds.features.set_shape(i, Some(shape), &mut ZmDrops::default());
    }
    ds
}

fn height(ds: &Dataset, row: usize) -> f64 {
    ds.features.rows().nth(row).unwrap().zm().unwrap().z().unwrap()[0]
}

/// On a thread that may wait for grids, as a background command's.
fn convert(ds: &mut Dataset, to: u32) -> Result<(), String> {
    crs::waiting_for_grids(|| ds.convert_heights(&CrsBlock::of_epsg(to).unwrap()))
}

/// Downloads off and on again, so this run's failures are tried again.
fn turn_on_again() {
    grids::set_enabled(false);
    grids::set_enabled(true);
}

/// What the session says of grids after a command.
fn said(s: &mut Session) -> Vec<String> {
    s.run("info.project", &serde_json::Value::Null).unwrap();
    let lost = |n: &&rustgis_engine::Notice| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedTransformation);
    s.notices.iter().filter(lost).filter(|n| n.text.contains("geoid model")).map(|n| n.text.clone()).collect()
}

/// Whether the wait after a conversion ends by a Cancel, and whether each look at Cancel finds that
/// another grid has arrived.
static CANCELLED: AtomicBool = AtomicBool::new(false);
static ARRIVING: AtomicBool = AtomicBool::new(false);

struct Control;

impl rustgis_data::progress::Probe for Control {
    fn cancelled(&self) -> bool {
        if ARRIVING.load(SeqCst) {
            crs::grids_changed();
        }
        CANCELLED.load(SeqCst)
    }
    fn begin(&self, _total: u64) {}
    fn advance(&self, _n: u64) {}
}

#[test]
fn heights_wait_for_the_grids_they_need() {
    let root = std::env::temp_dir().join(format!("rustgis-geoid-grids-{}", std::process::id()));
    // What a run with this process id that panicked may have left; and gone however the test ends.
    let _ = std::fs::remove_dir_all(&root);
    let _scratch = Scratch(root.clone());
    // Only a folder of the test's own: none from this computer (PROJ's).
    crs::set_grid_folders(vec![root.join("datum-grids")]);
    grids::set_download(server);
    let mut s = Session::new(Project::default());
    s.offers_grid_downloads = true;

    // Off (as it starts): refused, naming the grid, and nothing is asked of the server.
    let swiss = || layer(Crs::Epsg(4326), &[(8.5, 47.25, 600.0)]);
    let mut ds = swiss();
    let e = convert(&mut ds, 5773).unwrap_err();
    assert!(e.contains("it needs the grid us_nga_egm96_15.tif, which RustGIS doesn't have"), "{e}");
    assert!(!e.contains("can't download"), "{e}");
    assert_eq!((height(&ds, 0), asked()), (600.0, vec![]));
    assert!(ds.crs_block.as_ref().unwrap().is_ellipsoidal());

    // On, but off a thread that may wait (the window's): refused as before.
    grids::set_enabled(true);
    ds.convert_heights(&CrsBlock::of_epsg(5773).unwrap()).unwrap_err();
    assert_eq!(asked(), Vec::<String>::new());

    // On: it waits for the grid, and gives PROJ's height. Nothing to say of it.
    convert(&mut ds, 5773).unwrap();
    assert!((height(&ds, 0) - 552.627_593_994_141).abs() < 1e-6, "{}", height(&ds, 0));
    assert_eq!(asked(), ["us_nga_egm96_15.tif"]);
    assert_eq!(said(&mut s), Vec::<String>::new());

    // The best model isn't to be had: the next one's grids come, and that it was used is said once.
    *WITHOUT.lock().unwrap() = "us_noaa_g1999u07.tif";
    // Two heights at one place, so that only one of them is asked about before converting.
    let illinois = || layer(Crs::Epsg(4269), &[(-89.0, 39.0, 200.0), (-89.0, 39.0, 200.0)]);
    let mut ds = illinois();
    crs::register_grid(
        "us_noaa_geoid03_conus.tif",
        server("https://cdn.proj.org/us_noaa_geoid03_conus.tif", 0, Default::default()).unwrap(),
    );
    let harn_fbn = "us_noaa_nadcon5_nad83_harn_nad83_fbn_conus.tif";
    crs::register_grid(harn_fbn, server(&format!("https://cdn.proj.org/{harn_fbn}"), 0, Default::default()).unwrap());
    asked();
    convert(&mut ds, 5703).unwrap();
    assert!((height(&ds, 0) - 231.779_570_695_548).abs() < 1e-6, "{}", height(&ds, 0));
    // Beside NAD83's own, for its places in WGS 84.
    let asked_for = asked();
    for name in ["us_noaa_g1999u07.tif", "us_noaa_nadcon5_nad83_1986_nad83_harn_conus.tif"] {
        assert_eq!(asked_for.iter().filter(|n| *n == name).count(), 1, "{asked_for:?}");
    }
    let notes = said(&mut s);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0]
            .contains("Heights converted (2 of 2 in heights, heights above the ellipsoid to NAVD88 height): the most accurate geoid model"),
        "{notes:?}"
    );
    // Not in full again for the same conversion.
    convert(&mut illinois(), 5703).unwrap();
    assert_eq!(said(&mut s).len(), 1);

    // Heights edited in a layer and saved to a table in another vertical system: said too, once
    // they are saved, and only those written.
    let path = root.join("wells.gpkg");
    let mut table = layer(Crs::Epsg(4269), &[(-89.0, 39.0, 231.779_570_695_548)]);
    (table.name, table.crs_block) = ("wells".into(), CrsBlock::of_epsg(5703));
    std::fs::create_dir_all(&root).unwrap();
    gpkg::write_in(&table, &path, Crs::Epsg(4269)).unwrap();
    let table = gpkg::edit::EditTable::open(&path, "wells").unwrap();
    let new = illinois();
    let save = |edits: Edits| {
        let read = table.read_editable(10).unwrap();
        table.save(&edits, &table.info().fields, [1].into_iter(), &read.revision, HeldIn::of(&new)).unwrap().unwrap()
    };
    save(Edits { inserts: new.features.iter().take(1).cloned().collect(), ..Default::default() });
    let notes = said(&mut s);
    assert!(
        notes.len() == 2
            && notes[1].contains("Heights converted (1 of 1 in wells, heights above the ellipsoid to NAVD88 height): the most accurate"),
        "{notes:?}"
    );
    let stored = table.read_editable(10).unwrap().features;
    let stored = stored.last().unwrap().zm().unwrap().z().unwrap()[0];
    assert!((stored - 231.779_570_695_548).abs() < 1e-6, "{stored}");
    save(Edits { deletes: vec![(1, table.read_editable(10).unwrap().versions[0].1)], ..Default::default() });
    assert_eq!(said(&mut s).len(), 2, "no height was written");

    // Cancelled in the wait for the grid that heights already converted lacked: nothing changes.
    static WAITS: AtomicUsize = AtomicUsize::new(0);
    // Not in the wait for its systems' own grids, before its heights are converted.
    crs::set_grid_waiter(Some(|of, _| {
        if matches!(of, crs::GridsOf::Heights(_)) {
            CANCELLED.store(WAITS.fetch_add(1, SeqCst) == 1, SeqCst);
        }
    }));
    let mut ds = layer(Crs::Epsg(4269), &[(-89.0, 39.0, 200.0), (-89.01, 39.01, 200.0)]);
    let installed = rustgis_data::progress::install(Some(std::sync::Arc::new(Control)));
    let cancelled = convert(&mut ds, 5703);
    assert_eq!((WAITS.load(SeqCst), cancelled.is_err(), height(&ds, 0)), (2, true, 200.0), "{cancelled:?}");
    CANCELLED.store(false, SeqCst);
    // Grids arriving in every round: which heights went by the next model can't be counted.
    ARRIVING.store(true, SeqCst);
    let e = convert(&mut ds, 5703).unwrap_err();
    ARRIVING.store(false, SeqCst);
    assert!(e.contains("datum grids kept arriving"), "{e}");
    assert_eq!(height(&ds, 0), 200.0);
    drop(installed);

    // Turned on again, with the grid there now: the session asks for it, whose note it said, and the
    // next conversion takes the best model.
    *WITHOUT.lock().unwrap() = "";
    turn_on_again();
    assert!(s.want_grids_in_use().contains(&"us_noaa_g1999u07.tif".to_string()));
    let mut ds = illinois();
    convert(&mut ds, 5703).unwrap();
    assert!((height(&ds, 0) - 231.798_491_462_148).abs() < 1e-6, "{}", height(&ds, 0));

    // A place its look over the layer didn't ask about (one of each cell, and a stray vertex makes
    // them wide) has its grids asked for when its height is refused, by name.
    asked();
    let mut ds = layer(Crs::Epsg(4269), &[(-89.0, 39.0, 200.0), (-150.0, 62.0, 100.0), (1.0e5, 1.0e5, 0.0)]);
    let e = convert(&mut ds, 5703).unwrap_err();
    assert!(e.contains("feature ") && e.contains("alaska"), "{e}");
    assert!(asked().iter().any(|n| n.contains("alaska")));
    assert_eq!(height(&ds, 0), 200.0, "nothing changes");
    grids::set_enabled(false);
}
