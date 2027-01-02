//! A large tiled GeoTIFF on this computer is read in place (#2761): the map reads the part in view
//! at the level the view needs instead of drawing one overview at every zoom, geoprocessing tools
//! read the file, and a project keeps it as the file it is. A file that fits, or one with a
//! sidecar the in-place reader wouldn't apply, is held whole as before.

use super::*;
use crate::cmd::raster::HELD_WHOLE;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};

/// A directory of its own for one test's files, removed when it goes, whether the test passed.
struct Dir(std::path::PathBuf);

impl std::ops::Deref for Dir {
    type Target = std::path::Path;
    fn deref(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(name: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("rustgis-2761-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

/// Holds files whole up to `max` samples on this thread while it lives, then as before.
pub(super) struct HeldWhole;

impl HeldWhole {
    pub(super) fn at(max: usize) -> HeldWhole {
        HELD_WHOLE.with(|c| c.set(Some(max)));
        HeldWhole
    }
}

impl Drop for HeldWhole {
    fn drop(&mut self) {
        HELD_WHOLE.with(|c| c.set(None));
    }
}

/// A 1024-pixel RGB cloud-optimised GeoTIFF over 10°–11° E, 45°–46° N in tiles of 512, with its
/// 512 overview: 3.1 million samples. Its red band is a checkerboard of single pixels (200 and
/// 20), which an overview averages away; green and blue climb across and down it.
pub(super) fn checkerboard(dir: &std::path::Path) -> String {
    const N: u32 = 1024;
    let at = |f: fn(u32, u32) -> f32| (0..N * N).map(|i| f(i % N, i / N)).collect::<Vec<f32>>();
    let bands = vec![at(|x, y| if (x + y) % 2 == 0 { 200.0 } else { 20.0 }), at(|x, _| (x / 4) as f32), at(|_, y| (y / 4) as f32)];
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 1.0 / f64::from(N), pixel_height: -1.0 / f64::from(N) };
    let r = Raster::new("checks", N, N, bands, gt, Crs::LonLat, None, ColorHint::Rgb { alpha: false }, "UInt8").unwrap();
    let path = dir.join("checks.tif");
    let info = rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    assert_eq!(info.levels, vec![(N, N), (N / 2, N / 2)], "the fixture's levels");
    path.display().to_string()
}

/// The notices given since `mark`, as text.
fn said(s: &Session, mark: u64) -> Vec<String> {
    s.notices_since(mark).iter().map(|n| n.text.clone()).collect()
}

/// The raster layer named `name`.
fn raster<'a>(s: &'a Session, name: &str) -> &'a rustgis_map::raster::RasterLayer {
    s.map().layer_by_name(name).and_then(|l| l.raster.as_ref()).unwrap()
}

/// The map zoomed in on 80 of the file's pixels a side, drawn 320 pixels a side: each of its
/// pixels four of the export's.
fn zoomed_in(s: &mut Session) -> tiny_skia::Pixmap {
    s.run("map.basemap", &json!({"name": "blank"})).unwrap();
    let side = 80.0 / 1024.0;
    s.run("map.zoomToExtent", &json!({"extent": [10.4, 45.4, 10.4 + side, 45.4 + side]})).unwrap();
    let png = crate::cmd::share::map_png(s, Some(320.0), Some(320.0), None).unwrap();
    crate::render::decode_png(&png).unwrap()
}

/// The mean difference of two drawings' red values, pixel for pixel.
fn red_difference(a: &tiny_skia::Pixmap, b: &tiny_skia::Pixmap) -> f64 {
    assert_eq!((a.width(), a.height()), (b.width(), b.height()));
    let total: u64 = a.pixels().iter().zip(b.pixels()).map(|(p, q)| u64::from(p.demultiply().red().abs_diff(q.demultiply().red()))).sum();
    total as f64 / a.pixels().len() as f64
}

/// Added past the size held whole, the file is read in place: the layer holds the 512 overview,
/// says so (and that geoprocessing tools, Line Of Sight, Export Raster and the commands that make a raster read the
/// file), and draws zoomed in as the file held whole
/// does, its single-pixel checks and all; drawn from the overview it holds, the checks are gone.
#[test]
fn a_large_local_tiled_geotiff_draws_its_full_image_zoomed_in() {
    let d = dir("draw");
    let path = checkerboard(&d);
    // Held whole (the file fits): the full image, drawn from the pixels held.
    let mut whole = Session::new(Project::default());
    whole.run("layer.addData", &json!({"path": path})).unwrap();
    assert!(!raster(&whole, "checks").tiled, "a file that fits is held whole");
    let full = raster(&whole, "checks").data.as_ref().and_then(rustgis_data::raster::LayerPixels::whole);
    assert_eq!(full.map(|r| (r.width, r.overview)), Some((1024, None)));
    let reference = zoomed_in(&mut whole);
    // Past the size held whole: read in place.
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    {
        let _held = HeldWhole::at(1_000_000);
        s.run("layer.addData", &json!({"path": path})).unwrap();
    }
    let rl = raster(&s, "checks");
    assert!(rl.tiled && !rl.in_place, "read in place as a file");
    assert!(rl.data.as_ref().unwrap().whole().is_none(), "the preview cannot be read as a whole raster");
    assert_eq!(rl.preview_ok("test fixture").map(|r| (r.width, r.height, r.overview)), Some((512, 512, Some((1024, 1024)))));
    let notes = said(&s, mark);
    assert!(
        notes.iter().any(|n| n.starts_with("checks: read in place: the map draws its 1024 × 1024 pixels")
            && n.contains("geoprocessing tools, Line Of Sight (except in the app from a script, the Assistant or an attached agent), Export Raster and the commands that make a raster read the file")
            && n.contains("the Profile pane")
            && n.contains("Polygons to Raster's template grid")
            && n.contains("read a 512 × 512 overview")),
        "{notes:?}"
    );
    assert!(!notes.iter().any(|n| n.contains("showing a")), "not said as an overview shown at every zoom: {notes:?}");
    let in_place = zoomed_in(&mut s);
    let near = red_difference(&in_place, &reference);
    assert!(near < 2.0, "zoomed in, the full image is drawn: {near}");
    // Drawn from the overview the layer holds (as before #2761), the checks average away.
    s.map_mut().layers.iter_mut().filter_map(|l| l.raster.as_mut()).for_each(|rl| rl.tiled = false);
    let held = zoomed_in(&mut s);
    let far = red_difference(&held, &reference);
    assert!(far > 40.0, "the overview drawn instead differs: {far}");
}

#[test]
fn adding_the_same_tiff_preserves_only_the_current_shared_header() {
    use crate::render::rustgis_tiles::cog;
    use rustgis_data::raster::cog::example;
    let d = dir("header");
    let path = checkerboard(&d);
    let mut s = Session::new(Project::default());
    let params = json!({"path": path});
    {
        let _held = HeldWhole::at(1_000_000);
        s.run("layer.addData", &params).unwrap();
    }
    assert!(raster(&s, "checks").tiled);

    // An unchanged file can be held on a later add (for example after a memory-budget change).
    // Keep no reference to the header during that add: the first layer addresses it by path.
    let landed = cog::info_landed(&path).unwrap();
    let original = std::sync::Arc::downgrade(&landed);
    drop(landed);
    s.run("layer.addData", &params).unwrap();
    assert!(!raster(&s, "checks (2)").tiled);
    let landed = cog::info_landed(&path).expect("the first layer's header is still in the cache");
    assert!(std::sync::Weak::ptr_eq(&original, &std::sync::Arc::downgrade(&landed)));

    // Replacing the TIFF at that path must not reuse the first layer's header.
    std::fs::remove_file(&path).unwrap();
    std::fs::write(&path, example(64, 16)).unwrap();
    let _held = HeldWhole::at(1);
    s.run("layer.addData", &params).unwrap();
    let replaced = cog::info_landed(&path).unwrap();
    assert!(!std::sync::Arc::ptr_eq(&replaced, &landed));
    assert_eq!(replaced.layout.levels.first().unwrap().width, 64);
    assert!(raster(&s, "checks (3)").tiled);

    // A failed probe of a broken replacement cannot delay re-adding its repaired file.
    std::fs::write(&path, b"not a TIFF").unwrap();
    s.run("layer.addData", &params).unwrap_err();
    std::fs::write(&path, example(128, 16)).unwrap();
    s.run("layer.addData", &params).unwrap();
    assert_eq!(cog::info_landed(&path).unwrap().layout.levels.first().unwrap().width, 128);
    assert!(raster(&s, "checks (4)").tiled);
}

#[test]
fn read_ahead_does_not_land_a_retired_tiff_header() {
    use crate::cmd::reads::{read_ahead, read_land};
    use crate::render::rustgis_tiles::cog;
    use rustgis_data::raster::cog::example;

    let d = dir("retired-header");
    let path = d.join("grid.tif");
    let path = path.to_str().unwrap();
    std::fs::write(path, example(64, 16)).unwrap();
    let params = json!({"path": path});
    let mut s = Session::new(Project::default());
    let _held = HeldWhole::at(1);
    let read = |s: &mut Session| read_ahead(s, "layer.addData", &params).unwrap().run(&rustgis_analysis::control::Control::new()).unwrap();

    let finished = read(&mut s);
    assert!(cog::info_landed(path).is_some());
    cog::forget_local_file(path);
    let error = read_land(&mut s, finished).unwrap_err();
    assert!(error.contains("the verified TIFF header is no longer current"), "{error}");
    assert!(s.map().layers.is_empty());

    let finished = read(&mut s);
    read_land(&mut s, finished).unwrap();
    assert!(raster(&s, "grid").tiled);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn add_data_does_not_fall_back_after_the_tiff_or_pam_changes_during_the_hold() {
    use rustgis_data::progress::{self, Probe};
    use std::io::Write;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    struct ChangeSource {
        image: std::path::PathBuf,
        sidecar: bool,
        changed: AtomicBool,
    }
    impl Probe for ChangeSource {
        fn cancelled(&self) -> bool {
            false
        }
        fn begin(&self, _: u64) {}
        fn advance(&self, _: u64) {
            if !self.changed.swap(true, Ordering::Relaxed) {
                if self.sidecar {
                    std::fs::write(self.image.with_extension("tif.aux.xml"), "<PAMDataset/>").unwrap();
                } else {
                    std::fs::OpenOptions::new().append(true).open(&self.image).unwrap().write_all(&[0]).unwrap();
                }
            }
        }
    }

    let folder = dir("change-during-hold");
    let _held = HeldWhole::at(1);
    for (name, sidecar) in [("pam", true), ("tiff", false)] {
        let image = folder.join(format!("{name}.tif"));
        std::fs::write(&image, rustgis_data::raster::cog::example(32, 16)).unwrap();
        let probe = Arc::new(ChangeSource { image: image.clone(), sidecar, changed: AtomicBool::new(false) });
        let mut session = Session::new(Project::default());
        let params = json!({"path":image});
        let result = {
            let _probe = progress::install(Some(probe.clone()));
            session.run("layer.addData", &params)
        };
        assert!(probe.changed.load(Ordering::Relaxed));
        let error = result.unwrap_err();
        assert!(error.contains("Use Reload Data, then retry"), "{error}");
        assert!(session.map().layers.is_empty());
        session.run("layer.addData", &params).unwrap();
        assert!(raster(&session, name).tiled);
        crate::render::rustgis_tiles::cog::forget_local_file(image.to_str().unwrap());
    }
}

/// A project keeps the file as a file (nothing says it is read in place), and reads it in place
/// again as it opens, as long as it is still too large to hold whole.
#[test]
fn a_project_keeps_a_tiled_file_as_a_file_and_reads_it_in_place_again() {
    let d = dir("project");
    let path = checkerboard(&d);
    let _held = HeldWhole::at(1_000_000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path})).unwrap();
    let project = d.join("checks.rgis");
    s.run("project.save", &json!({"path": project.display().to_string()})).unwrap();
    let text = std::fs::read_to_string(&project).unwrap();
    assert!(!text.contains("in_place") && !text.contains("tiled"), "saved as a file: {text}");
    let mut opened = Session::new(Project::default());
    opened.run("project.open", &json!({"path": project.display().to_string()})).unwrap();
    let rl = raster(&opened, "checks");
    assert!(rl.tiled, "read in place again");
    assert_eq!(rl.preview_ok("test fixture").map(|r| (r.width, r.overview)), Some((512, Some((1024, 1024)))));
    // Reload Data reads it in place again too, not whole.
    opened.run("layer.reloadData", &json!({"layer": "checks"})).unwrap();
    let rl = raster(&opened, "checks");
    assert!(rl.tiled, "reloaded in place");
    assert_eq!(rl.preview_ok("test fixture").map(|r| (r.width, r.overview)), Some((512, Some((1024, 1024)))));
}

/// Reload Data reads a tiled file in place by another route than opening a project does; its
/// session log entry lists the file and its sidecar all the same (#5265).
#[test]
fn reload_data_lists_a_tiled_file_in_the_session_log() {
    let d = dir("reload-log");
    let path = checkerboard(&d);
    std::fs::write(d.join("checks.tif.aux.xml"), "<PAMDataset></PAMDataset>").unwrap();
    let _held = HeldWhole::at(1_000_000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path})).unwrap();
    s.run("layer.reloadData", &json!({"layer": "checks"})).unwrap();
    assert!(raster(&s, "checks").tiled, "reloaded in place");
    let entry = s.log.entries().filter(|e| e.command == "layer.reloadData").last().unwrap();
    // The log may shorten the folder (`Session::redacted`).
    for name in ["checks.tif", "checks.tif.aux.xml"] {
        let listed: Vec<_> = entry.inputs.iter().filter(|i| i.path.ends_with(name)).collect();
        assert!(listed.len() == 1 && listed[0].size.is_some(), "{name}: {:?}", entry.inputs);
    }
}

/// A geoprocessing tool reads the file, not the overview the layer holds: Zonal Statistics over
/// the whole image counts each of its 1024 × 1024 pixels.
#[test]
fn a_tool_reads_a_tiled_file_at_its_full_size() {
    let d = dir("tool");
    let path = checkerboard(&d);
    let _held = HeldWhole::at(1_000_000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path})).unwrap();
    assert!(raster(&s, "checks").tiled);
    let zone = d.join("zone.geojson");
    std::fs::write(
        &zone,
        r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"id": 1},
            "geometry": {"type": "Polygon", "coordinates": [[[9.9, 44.9], [11.1, 44.9], [11.1, 46.1], [9.9, 46.1], [9.9, 44.9]]]}}]}"#,
    )
    .unwrap();
    s.run("layer.addData", &json!({"path": zone.display().to_string(), "name": "zone"})).unwrap();
    let r = s.run("gp.run", &json!({"tool": "zonalStats", "params": {"raster": "checks", "polygons": "zone", "output": "stats"}})).unwrap();
    let out = &s.map().layer_by_name("stats").unwrap_or_else(|| panic!("{r}")).dataset;
    let names: Vec<&str> = out.fields.iter().map(|f| f.name.as_str()).collect();
    let count = names.iter().position(|n| n.ends_with("_count")).unwrap_or_else(|| panic!("{names:?}"));
    assert_eq!(out.value(0, count), &rustgis_data::Value::Int(1024 * 1024), "every pixel of the file, not of its overview: {names:?}");
}

/// A tiled layer whose pixels are gone (its read failed) refuses a tool by its name and the read's
/// error, not in words naming neither.
#[test]
fn a_tool_over_a_tiled_layer_without_pixels_says_which_and_why() {
    let d = dir("tool-gone");
    let path = checkerboard(&d);
    let _held = HeldWhole::at(1_000_000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path})).unwrap();
    let id = s.map().layer_by_name("checks").unwrap().id;
    let rl = s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap();
    rl.data = None;
    rl.error = Some("the disk went away".into());
    let zone = d.join("zone.geojson");
    std::fs::write(
        &zone,
        r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"id": 1},
            "geometry": {"type": "Polygon", "coordinates": [[[9.9, 44.9], [11.1, 44.9], [11.1, 46.1], [9.9, 46.1], [9.9, 44.9]]]}}]}"#,
    )
    .unwrap();
    s.run("layer.addData", &json!({"path": zone.display().to_string(), "name": "zone"})).unwrap();
    let e =
        s.run("gp.run", &json!({"tool": "zonalStats", "params": {"raster": "checks", "polygons": "zone", "output": "stats"}})).unwrap_err();
    assert!(e.contains("checks") && e.contains("the disk went away"), "{e}");
}

/// A file that fits is held whole. A larger file can read its PAM metadata in place.
#[test]
fn a_file_that_fits_is_held_whole_and_a_larger_file_can_use_pam_in_place() {
    let d = dir("whole");
    let path = checkerboard(&d);
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path})).unwrap();
    assert!(!raster(&s, "checks").tiled);
    assert!(!said(&s, mark).iter().any(|n| n.contains("read in place")), "{:?}", said(&s, mark));
    std::fs::write(
        format!("{path}.aux.xml"),
        r#"<PAMDataset><PAMRasterBand band="1"><Description>Checks</Description></PAMRasterBand></PAMDataset>"#,
    )
    .unwrap();
    let _held = HeldWhole::at(1_000_000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path})).unwrap();
    let layer = raster(&s, "checks");
    assert!(layer.tiled);
    assert_eq!(layer.preview_ok("test fixture").unwrap().bands[0].name, "Checks");
}

/// A large tiled file whose header reports a loss (here a geographic system without an EPSG
/// code, read as WGS 84) is held whole, not read in place, and says its loss; the clean case is
/// `a_large_local_tiled_geotiff_draws_its_full_image_zoomed_in`.
#[test]
fn a_large_tiled_file_with_a_lossy_header_is_held_whole_and_says_so() {
    use rustgis_data::raster::cog::{Example, example_with};
    let d = dir("lossy");
    let path = d.join("lossy.tif");
    std::fs::write(&path, example_with(&Example { size: 1024, tile: 512, no_epsg: true, ..Example::default() })).unwrap();
    let _held = HeldWhole::at(1_000_000);
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    assert!(!raster(&s, "lossy").tiled, "a lossy header keeps it whole");
    let said = said(&s, mark);
    assert!(!said.iter().any(|n| n.contains("read in place")), "{said:?}");
    assert!(said.iter().any(|n| n.contains("read as longitude/latitude on WGS 84")), "{said:?}");
}

/// A large tiled file whose band is said to be continuous (`LAYER_TYPE` `athematic`, as the USGS
/// 1 m elevation tiles say) loses nothing, so it is read in place; one said to hold classes, which
/// isn't read, is held whole and says so.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_large_tiled_file_said_to_be_continuous_is_read_in_place() {
    let folder = dir("layer-type");
    let _held = HeldWhole::at(512);
    for (kind, tiled) in [("athematic", true), ("thematic", false)] {
        let path = folder.join(format!("{kind}.tif"));
        std::fs::write(&path, rustgis_data::raster::cog::example(32, 16)).unwrap();
        std::fs::write(
            path.with_extension("tif.aux.xml"),
            format!("<PAMDataset><PAMRasterBand band=\"1\"><Metadata><MDI key=\"LAYER_TYPE\">{kind}</MDI></Metadata></PAMRasterBand></PAMDataset>"),
        )
        .unwrap();
        let mut s = Session::new(Project::default());
        let mark = s.notice_mark();
        s.run("layer.addData", &json!({"path": path})).unwrap();
        assert_eq!(raster(&s, kind).tiled, tiled, "{kind}");
        let lost = s.notices_since(mark).iter().filter(|n| n.text.contains("band metadata item(s) not read")).count();
        assert_eq!(lost, usize::from(!tiled), "{kind}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pam_band_records_are_reported_before_admission() {
    let folder = dir("unsupported-pam-band");
    let _held = HeldWhole::at(512);
    let code = rustgis_data::loss::LossCode::DroppedValue;
    for (name, interpretation, tiled, expected_loss) in [
        ("unsupported", "Unrecognized", false, Some("unsupported PAM band record")),
        ("supported", "Gray", true, None),
        ("mismatch", "Alpha", true, Some("colour interpretation")),
    ] {
        let path = folder.join(format!("{name}.tif"));
        std::fs::write(&path, rustgis_data::raster::cog::example(32, 16)).unwrap();
        std::fs::write(
            path.with_extension("tif.aux.xml"),
            format!(
                "<PAMDataset><PAMRasterBand band=\"1\"><Description>Height</Description><ColorInterp>{interpretation}</ColorInterp></PAMRasterBand></PAMDataset>"
            ),
        )
        .unwrap();
        let mut session = Session::new(Project::default());
        let mark = session.notice_mark();
        session.run("layer.addData", &json!({"path":path})).unwrap();
        let layer = raster(&session, name);
        assert_eq!(layer.tiled, tiled, "{name}");
        assert_eq!(layer.preview_ok("test fixture").unwrap().bands[0].name, "Height");
        let notices = session.notices_since(mark);
        assert_eq!(notices.iter().filter(|n| n.loss() == Some(code)).count(), usize::from(expected_loss.is_some()), "{name}");
        if let Some(text) = expected_loss {
            assert!(notices.iter().any(|n| n.loss() == Some(code) && n.text.contains(text)), "{notices:?}");
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn cog_window_applies_the_local_sidecar() {
    use crate::cmd::layer::{WindowAsked, read_window_raster};
    use rustgis_data::raster::{
        RgbChannel,
        cog::{Example, example_with},
    };
    let folder = dir("window-pam");
    let path = folder.join("scene.tif");
    std::fs::write(&path, example_with(&Example { size: 64, tile: 16, bands: 4, wavelengths: true, ..Example::default() })).unwrap();
    std::fs::write(path.with_extension("tif.aux.xml"), r#"<PAMDataset>
        <PAMRasterBand band="1"><Description>Near infrared</Description><Metadata domain="IMAGERY"><MDI key="CENTRAL_WAVELENGTH_UM">0.81</MDI></Metadata></PAMRasterBand>
        <PAMRasterBand band="2"><ColorInterp>Blue</ColorInterp></PAMRasterBand>
        <PAMRasterBand band="3"><ColorInterp>Red</ColorInterp></PAMRasterBand>
        <PAMRasterBand band="4"><ColorInterp>Green</ColorInterp></PAMRasterBand>
    </PAMDataset>"#).unwrap();
    let read =
        read_window_raster(&WindowAsked::of(path.to_str().unwrap(), [10.0, 45.0, 10.5, 45.5], None, 4), &Default::default()).unwrap();
    let whole = rustgis_data::raster::read_path(&path).unwrap();
    let band_metadata = |r: &Raster| r.bands.iter().map(|b| (b.name.clone(), b.wavelength, b.rgb_channel)).collect::<Vec<_>>();
    assert_eq!(band_metadata(&read.raster), band_metadata(&whole), "window uses the same band metadata as the whole file");
    assert_eq!(read.raster.bands[0].name, "Near infrared");
    assert_eq!(read.raster.bands[0].wavelength, Some(810.0));
    assert_eq!(read.raster.bands[1].rgb_channel, Some(RgbChannel::Blue));
}

/// How each kind of run reads a raster layer read in place from its file: a built-in tool's run
/// reads the file, and a plugin's reads the overview the layer holds and says so. A layer held
/// whole is read as it is, with nothing said. A suite tool's: below.
#[test]
fn each_kind_of_run_reads_a_tiled_file_as_it_says() {
    use crate::cmd::gp::{Tiled, tiled_inputs};
    let d = dir("kinds");
    let path = checkerboard(&d);
    let spec = rustgis_analysis::TOOLS.iter().find(|t| t.id == "zonalStats").unwrap();
    let params = json!({"raster": "checks", "polygons": "zone"});
    let read = |s: &Session, tiled: Tiled| {
        let mut messages = Vec::new();
        let read = tiled_inputs(s.map(), Some(spec), &params, tiled, &mut messages, &mut Vec::new(), &mut Vec::new()).unwrap();
        (read.get("checks").map(|r| (r.width, r.overview)), messages)
    };
    let mut s = Session::new(Project::default());
    {
        let _held = HeldWhole::at(1_000_000);
        s.run("layer.addData", &json!({"path": path})).unwrap();
    }
    assert_eq!(read(&s, Tiled::File), (Some((1024, None)), Vec::new()), "the full image, as it fits");
    let (none, said) = read(&s, Tiled::Overview);
    assert_eq!(none, None, "the layer's own overview is read");
    assert_eq!(
        said,
        [
            "read as the layer holds it, as plugin tools don't read a raster read in place from its file: checks at the 512 × 512 overview of the 1024 × 1024 raster it holds"
        ]
    );
    // Held whole: nothing read again, nothing said.
    let mut whole = Session::new(Project::default());
    whole.run("layer.addData", &json!({"path": path})).unwrap();
    assert_eq!(read(&whole, Tiled::Overview), (None, Vec::new()));
}

/// A suite tool (`geolibre`), which stages a raster layer read in place by its file's path,
/// neither reads it nor says anything; it would stage the held overview of a file no longer
/// there, so that is refused.
#[cfg(feature = "geolibre")]
#[test]
fn a_suite_tool_stages_a_tiled_file_by_its_path_and_refuses_one_no_longer_there() {
    use crate::cmd::gp::{Tiled, tiled_inputs};
    // The suite's tools are global: loaded in a process of its own.
    if isolate_process_test("tests::tiled_files::a_suite_tool_stages_a_tiled_file_by_its_path_and_refuses_one_no_longer_there") {
        return;
    }
    let d = dir("suite");
    let path = checkerboard(&d);
    let mut s = Session::new(Project::default());
    {
        let _held = HeldWhole::at(1_000_000);
        s.run("layer.addData", &json!({"path": path})).unwrap();
    }
    crate::cmd::gp::external_load_manifests(
        &json!([{"id": "staging", "display_name": "Staging", "params": [
            {"name": "raster", "io_role": "input", "data_kind": "raster"},
            {"name": "output", "io_role": "output", "data_kind": "raster"}
        ]}])
        .to_string(),
    )
    .unwrap();
    let spec = rustgis_analysis::tool("geolibre:staging").unwrap();
    let staged = |s: &Session, layer: &str, messages: &mut Vec<String>| {
        tiled_inputs(s.map(), Some(spec), &json!({"raster": layer}), Tiled::ByPath, messages, &mut Vec::new(), &mut Vec::new())
    };
    let mut said = Vec::new();
    assert!(staged(&s, "checks", &mut said).unwrap().is_empty() && said.is_empty(), "{said:?}");
    let moved = d.join("moved.tif");
    std::fs::rename(&path, &moved).unwrap();
    let e = staged(&s, "checks", &mut Vec::new()).unwrap_err();
    assert!(e.starts_with("checks: its file") && e.contains("is no longer there"), "{e}");
    std::fs::rename(&moved, &path).unwrap();

    // A mosaic with an explicit asset is held like a subdataset, so GeoLibre's `RasterInput`
    // would hide its path. ByPath staging refuses it before the suite can receive its overview.
    let list = d.join("mosaic.json");
    std::fs::write(&list, r#"{"type":"FeatureCollection","features":[]}"#).unwrap();
    let pixels = raster(&s, "checks").preview_ok("test fixture").map(std::sync::Arc::as_ref).unwrap().clone();
    let mut mosaic = rustgis_map::RasterLayer::from_path(pixels, list.display().to_string());
    mosaic.subdataset = Some("data".into());
    s.map_mut().add_raster("mosaic", mosaic);
    assert_eq!(
        staged(&s, "mosaic", &mut Vec::new()).unwrap_err(),
        "mosaic: a raster mosaic's path is its tile list, not a raster file: join its downloaded tile GeoTIFFs with Analyze › Workflows › Mosaic Rasters (raster.mosaic), or run the tool on one tile; Export Raster writes the held overview when the layer is one"
    );
}

/// A batch of zonal statistics reads full-resolution blocks for each item without caching
/// a whole raster for the batch.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_batch_over_a_tiled_file_reads_blocks_not_the_whole_file() {
    let d = dir("batch");
    let path = checkerboard(&d);
    let _held = HeldWhole::at(1_000_000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path})).unwrap();
    assert!(raster(&s, "checks").tiled);
    let box_around = r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"id": 1},
        "geometry": {"type": "Polygon", "coordinates": [[[9.9, 44.9], [11.1, 44.9], [11.1, 46.1], [9.9, 46.1], [9.9, 44.9]]]}}]}"#;
    for name in ["one", "two"] {
        let zone = d.join(format!("{name}.geojson"));
        std::fs::write(&zone, box_around).unwrap();
        s.run("layer.addData", &json!({"path": zone.display().to_string(), "name": name})).unwrap();
    }
    let reads = || crate::cmd::gp::TILED_READS.with(std::cell::Cell::get);
    let before = reads();
    let p = json!({"tool": "zonalStats", "inputs": ["one", "two"], "param": "polygons", "params": {"raster": "checks"}, "outputPattern": "{input}_stats"});
    let r = s.run("gp.batch", &p).unwrap();
    assert_eq!(reads(), before, "no whole-file read for the batch");
    assert!(!crate::cmd::gp::batch_reads_kept(), "nothing kept once the batch ends");
    // Standalone runs likewise read blocks.
    let before = reads();
    for out in ["again_1", "again_2"] {
        s.run("gp.run", &json!({"tool": "zonalStats", "params": {"raster": "checks", "polygons": "one", "output": out}})).unwrap();
    }
    assert_eq!(reads(), before);
    for name in ["one_stats", "two_stats"] {
        let out = &s.map().layer_by_name(name).unwrap_or_else(|| panic!("no {name}: {r}")).dataset;
        let count = out.fields.iter().position(|f| f.name.ends_with("_count")).unwrap();
        assert_eq!(out.value(0, count), &rustgis_data::Value::Int(1024 * 1024), "{name}");
    }
}

/// Original image grids read a tiled file's own grid, as for a file held whole: its overview
/// records the file's revision, which the grid read is checked against, and a file written again
/// since is refused.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_original_image_grid_reads_a_tiled_files_grid() {
    let d = dir("grid");
    let path = checkerboard(&d);
    let _held = HeldWhole::at(1_000_000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path})).unwrap();
    assert!(raster(&s, "checks").tiled);
    crate::image_grid::read(raster(&s, "checks")).unwrap();
    // Written again (the same bytes, a new file): the revision the overview came from is gone.
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::write(&path, bytes).unwrap();
    let e = crate::image_grid::read(raster(&s, "checks")).err().unwrap_or_default();
    assert!(e.contains("changed since its pixels were loaded"), "{e}");
}

/// A command that makes a raster reads the file, not the overview the layer holds, as it runs
/// where the caller waits and as the app runs it on another thread: an index over the file has
/// its 1024 × 1024 pixels, and a resample by 2 of it 512 × 512. Two criteria of a suitability on
/// the same layer read its file once. The full image fits, so nothing is said of an overview.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_command_that_makes_a_raster_reads_a_tiled_file_at_its_full_size() {
    use crate::cmd::workflows::{raster_land, raster_start};
    let d = dir("made");
    let path = checkerboard(&d);
    let _held = HeldWhole::at(1_000_000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path})).unwrap();
    assert!(raster(&s, "checks").tiled);
    let size = |s: &Session, name: &str| raster(s, name).preview_ok("test fixture").map(|r| (r.width, r.height, r.overview));
    let mark = s.notice_mark();
    s.run("raster.index", &json!({"layer": "checks", "index": "ndvi", "red": 1, "nir": 2, "name": "index"})).unwrap();
    assert_eq!(size(&s, "index"), Some((1024, 1024, None)), "where the caller waits");
    // As the app runs it: started here, made by the run (on its own thread in the app; on this
    // one here), added when run again.
    let p = json!({"layer": "checks", "operation": "resample", "factor": 2, "name": "halved"});
    let run = raster_start(&mut s, "raster.process", &p).unwrap();
    let id = run.id;
    let made = run.run(&rustgis_analysis::control::Control::new()).unwrap();
    assert!(raster_land(&mut s, id, made).unwrap());
    s.run("raster.process", &json!({"ran": id})).unwrap();
    assert_eq!(size(&s, "halved"), Some((512, 512, None)), "made by the run");
    let reads = || crate::cmd::gp::TILED_READS.with(std::cell::Cell::get);
    let before = reads();
    let criterion = json!({"layer": "checks", "ranges": [[0, 255, 1]]});
    s.run("analysis.suitability", &json!({"criteria": [criterion, criterion], "name": "suits"})).unwrap();
    assert_eq!(reads() - before, 1, "the file read once for the run");
    assert_eq!(size(&s, "suits"), Some((1024, 1024, None)));
    let notes = said(&s, mark);
    assert!(!notes.iter().any(|n| n.contains("finest level") || n.contains("rounded")), "{notes:?}");
}

/// A run whose work panics leaves nothing of its reads behind: on the same thread afterwards, a
/// command's input outside a run is the overview the layer holds, not its file.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_run_that_panics_reads_no_file_after_it() {
    use crate::cmd::workflows::{Input, reading_files};
    let d = dir("panic");
    let path = checkerboard(&d);
    let _held = HeldWhole::at(1_000_000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path})).unwrap();
    let input = Input::of(&s, "checks").unwrap();
    let mut within = 0;
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        reading_files("Indices", || {
            within = input.read().unwrap().width;
            panic!("the work failed");
        })
    }));
    assert!(ran.is_err());
    assert_eq!(within, 1024, "the file, within the run");
    assert_eq!(input.read().unwrap().width, 512, "the overview the layer holds, after the run");
}

/// A 1000-pixel RGB tiled GeoTIFF over 10°–11° E, 45°–46° N, its pixels a thousandth of a degree
/// (which binary fractions don't hold exactly, so a window found from another origin can round
/// another way), with its 500 overview: values vary across, down, and pixel by pixel.
fn thousandths(dir: &std::path::Path) -> String {
    const N: u32 = 1000;
    let at = |f: fn(u32, u32) -> f32| (0..N * N).map(|i| f(i % N, i / N)).collect::<Vec<f32>>();
    let bands = vec![at(|x, y| ((x * 7 + y * 13) % 256) as f32), at(|x, _| (x / 4) as f32), at(|_, y| (y / 4) as f32)];
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.001, pixel_height: -0.001 };
    let r = Raster::new("checks", N, N, bands, gt, Crs::LonLat, None, ColorHint::Rgb { alpha: false }, "UInt8").unwrap();
    let path = dir.join("checks.tif");
    let info = rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    assert_eq!(info.levels, vec![(N, N), (N / 2, N / 2)], "the fixture's levels");
    path.display().to_string()
}

/// Clip by extent of a layer read in place reads only the part of its file under the extent
/// (#2865): the clip is the one made of the file held whole, to the pixel, and the file isn't
/// read whole for it. Reloading a replaced file admits its new grid before clipping it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_clip_by_extent_reads_only_its_part_of_a_tiled_file() {
    let d = dir("clip");
    let path = thousandths(&d);
    let clip = |extent: [f64; 4]| json!({"layer": "checks", "operation": "clip", "extent": extent, "name": "clip"});
    // The same clip of the file held whole, as a file this size is.
    let whole = |extent: [f64; 4]| {
        // Held whole, whatever limit this thread has set meanwhile.
        let limit = HELD_WHOLE.with(|c| c.replace(None));
        let mut whole = Session::new(Project::default());
        whole.run("layer.addData", &json!({"path": path})).unwrap();
        assert!(!raster(&whole, "checks").tiled);
        whole.run("raster.process", &clip(extent)).unwrap();
        HELD_WHOLE.with(|c| c.set(limit));
        raster(&whole, "clip").preview_ok("test fixture").cloned().unwrap()
    };
    let _held = HeldWhole::at(1_000_000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path})).unwrap();
    assert!(raster(&s, "checks").tiled);
    let reads = || crate::cmd::gp::TILED_READS.with(std::cell::Cell::get);
    let extents =
        [[10.3, 45.55, 10.42, 45.9], [10.123, 45.456, 10.789, 45.9], [10.007, 45.003, 10.509, 45.611], [10.25, 45.5, 10.5, 45.75]];
    for extent in extents {
        let (before, mark) = (reads(), s.notice_mark());
        s.run("layer.remove", &json!({"layer": "clip"})).ok();
        s.run("raster.process", &clip(extent)).unwrap();
        assert_eq!(reads(), before, "the file isn't read whole");
        let (got, want) = (raster(&s, "clip").preview_ok("test fixture").cloned().unwrap(), whole(extent));
        assert_eq!(got.overview, None, "{extent:?}: at the file's full size");
        assert_eq!((got.width, got.height, got.transform), (want.width, want.height, want.transform), "{extent:?}");
        for (g, w) in got.bands.iter().zip(&want.bands) {
            assert!(g.data == w.data, "{extent:?}: band {}", g.name);
        }
        let notes = said(&s, mark);
        assert!(!notes.iter().any(|n| n.contains("finest level")), "{notes:?}");
    }
    // A window too large for one read is streamed at the same resolution.
    s.path = Some(d.join("Survey.rgis"));
    let extent = [10.3, 45.55, 10.42, 45.9];
    crate::cmd::gp::PART_SAMPLES.with(|c| c.set(Some(40_000)));
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer": "clip"})).ok();
    let result = s.run("raster.process", &clip(extent));
    crate::cmd::gp::PART_SAMPLES.with(|c| c.set(None));
    let result = result.unwrap();
    let got = rustgis_data::raster::read_path(std::path::Path::new(result["path"].as_str().unwrap())).unwrap();
    let want = whole(extent);
    assert_eq!((got.width, got.height, got.transform), (want.width, want.height, want.transform));
    assert!(got.bands.iter().zip(&want.bands).all(|(g, w)| g.data == w.data));
    let notes = said(&s, mark);
    assert!(notes.iter().any(|n| n.contains("clipped in blocks at full resolution")), "{notes:?}");
    assert!(!notes.iter().any(|n| n.contains("finest level")), "{notes:?}");
    // An externally replaced source requires reload before clipping the new file.
    const N: u32 = 1000;
    let band = (0..N * N).map(|i| (i % 251) as f32).collect::<Vec<_>>();
    let shifted = Raster::new(
        "checks",
        N,
        N,
        vec![band.clone(), band.clone(), band],
        GeoTransform { origin_x: 10.05, origin_y: 46.0, pixel_width: 0.001, pixel_height: -0.001 },
        Crs::LonLat,
        None,
        ColorHint::Rgb { alpha: false },
        "UInt8",
    )
    .unwrap();
    rustgis_data::raster::cogwrite::write_file(&shifted, 0, std::path::Path::new(&path)).unwrap();
    let extent = [10.3, 45.55, 10.42, 45.9];
    s.run("layer.remove", &json!({"layer": "clip"})).ok();
    let before = reads();
    let error = s.run("raster.process", &clip(extent)).unwrap_err();
    assert!(error.contains("Reload Data"), "{error}");
    assert_eq!(reads(), before);
    assert!(s.map().layer_by_name("clip").is_none());
    s.run("layer.reloadData", &json!({"layer":"checks"})).unwrap();
    s.run("raster.process", &clip(extent)).unwrap();
    let (got, want) = (raster(&s, "clip").preview_ok("test fixture").cloned().unwrap(), whole(extent));
    assert_eq!((got.width, got.height, got.transform), (want.width, want.height, want.transform));
    assert!(got.bands[0].data == want.bands[0].data, "the clip is of the file as it is now");
}

/// Clip by polygons of a layer read in place reads only the part of its file under them: the clip
/// is the one made of the file held whole, cell for cell, and never of an overview of a file whose
/// part fits at its full size.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_clip_by_polygons_reads_only_its_part_of_a_tiled_file() {
    use rustgis_data::raster::cog::{Example, example_with};
    let d = dir("clip-polygon");
    let write = |name: &str, e: Example| {
        let path = d.join(format!("{name}.tif"));
        std::fs::write(&path, example_with(&e)).unwrap();
        path.display().to_string()
    };
    // 500 km a side in UTM zone 32 north, where parallels bow.
    const N: u32 = 1000;
    let gt = GeoTransform { origin_x: 250_000.0, origin_y: 6_900_000.0, pixel_width: 500.0, pixel_height: -500.0 };
    let band = (0..N * N).map(|i| ((i % N) * 7 + (i / N) * 13) as f32).collect();
    let utm = Raster::new("utm", N, N, vec![band], gt, Crs::from_epsg(32632).unwrap(), Some(-1.0), ColorHint::Gray, "Float32").unwrap();
    let utm_path = d.join("utm.tif");
    rustgis_data::raster::cogwrite::write_file(&utm, 0, &utm_path).unwrap();
    let hole =
        json!([[[10.2, 45.3], [10.6, 45.31], [10.4, 45.7], [10.2, 45.3]], [[10.35, 45.4], [10.45, 45.4], [10.4, 45.5], [10.35, 45.4]]]);
    let cases = [
        ("hole", thousandths(&d), vec![hole.clone()]),
        // Narrower than a pixel of the overview, which has no centre in it.
        ("sliver", thousandths(&d), vec![json!([[[10.3002, 45.2], [10.3009, 45.2], [10.3009, 45.4], [10.3002, 45.4], [10.3002, 45.2]]])]),
        // Far apart, one partly off the raster, and one wholly.
        (
            "apart",
            thousandths(&d),
            vec![
                json!([[[9.9, 45.9], [10.1, 45.95], [10.05, 46.2], [9.9, 45.9]]]),
                json!([[[10.9, 45.1], [10.95, 45.1], [10.95, 45.2], [10.9, 45.1]]]),
                json!([[[20.0, 45.1], [20.1, 45.1], [20.1, 45.2], [20.0, 45.1]]]),
            ],
        ),
        ("utm", utm_path.display().to_string(), vec![json!([[[6.0, 60.0], [9.0, 60.2], [12.0, 60.0], [11.0, 61.0], [6.0, 60.0]]])]),
        // No overview, and a size its every-k-th pixel's grid passes.
        ("odd", write("odd", Example { size: 1021, no_overviews: true, ..Example::default() }), vec![hole]),
        // From 0 to 360 degrees: across 180, and across the grid's own edge.
        (
            "globe",
            write("globe", Example { global: Some(0.0), ..Example::default() }),
            vec![json!([[[170.0, 10.0], [190.0, 10.0], [185.0, 30.0], [170.0, 10.0]]])],
        ),
        (
            "edge",
            write("edge", Example { global: Some(0.0), ..Example::default() }),
            vec![json!([[[-10.0, 10.0], [10.0, 10.0], [5.0, 30.0], [-10.0, 10.0]]])],
        ),
    ];
    let reads = || crate::cmd::gp::TILED_READS.with(std::cell::Cell::get);
    // The clip, and what was said as it was made, of the file held whole or read in place.
    let clip = |case: &str, path: &str, polygons: &[Value], held: Option<usize>| {
        let mut s = Session::new(Project::default());
        // Before the raster, whose system the project takes: its places stay longitude/latitude.
        s.run("layer.template", &json!({"template": "polygons", "name": "Area"})).unwrap();
        for rings in polygons {
            s.run("edit.addFeature", &json!({"layer": "Area", "geometry": {"type": "Polygon", "coordinates": rings}})).unwrap();
        }
        HELD_WHOLE.with(|c| c.set(held));
        let added = s.run("layer.addData", &json!({"path": path}));
        HELD_WHOLE.with(|c| c.set(None));
        added.unwrap();
        let layer = std::path::Path::new(path).file_stem().unwrap().to_str().unwrap();
        assert_eq!(raster(&s, layer).tiled, held.is_some(), "{case}");
        let (before, mark) = (reads(), s.notice_mark());
        // Of all of them: the last one added is selected.
        let p = json!({"layer": layer, "operation": "clip", "polygon": "Area", "selectedOnly": false, "name": "clip"});
        s.run("raster.process", &p).unwrap_or_else(|e| panic!("{case}: {e}"));
        assert_eq!(reads(), before, "{case}: the file isn't read whole");
        (raster(&s, "clip").preview_ok("test fixture").cloned().unwrap(), said(&s, mark))
    };
    for (case, path, polygons) in &cases {
        let (want, _) = clip(case, path, polygons, None);
        let (got, notes) = clip(case, path, polygons, Some(100_000));
        assert_eq!(got.overview, None, "{case}: at the file's full size");
        assert_eq!((got.width, got.height, got.transform), (want.width, want.height, want.transform), "{case}");
        assert_eq!((got.nodata, &got.color, got.bands.len()), (want.nodata, &want.color, want.bands.len()), "{case}");
        for (g, w) in got.bands.iter().zip(&want.bands) {
            assert!(g.data.iter().map(|v| v.to_bits()).eq(w.data.iter().map(|v| v.to_bits())), "{case}: band {}", g.name);
        }
        assert!(!notes.iter().any(|n| n.contains("finest level")), "{case}: {notes:?}");
    }
    // Within a third of what a run holds, but all of it for a part over more of the file than that,
    // which a third could read coarser than the whole file is read.
    {
        let _held = HeldWhole::at(1_000_000);
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": cases[0].1})).unwrap();
        let input = crate::cmd::workflows::Input::of(&s, "checks").unwrap();
        let square = |side: f64| {
            let c = |x: f64, y: f64| rustgis_geom::Coord::new(10.01 + x * side, 45.01 + y * side);
            vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(1.0, 1.0), c(0.0, 1.0), c(0.0, 0.0)]]
        };
        let part = |side: f64| crate::cmd::imagery::polygon_part(&input, Crs::LonLat, &[square(side)]).unwrap().unwrap();
        assert_eq!((part(0.5).1, part(0.6).1), (3, 1));
        // A part that doesn't hold the polygons' window says so with no mask made.
        let ran = crate::cmd::workflows::reading_files("Process", || {
            let read = input.read_part(part(0.1).0, 3).unwrap();
            let window = |side: f64| crate::cmd::imagery::polygon_window(&read, Crs::LonLat, &[square(side)], &mut Vec::new());
            assert!(matches!(window(0.1), Ok(Some((Some(_), mask))) if mask.len() == 100 * 100));
            assert!(matches!(window(0.6), Ok(Some((None, mask))) if mask.is_empty()));
            Err("done".into())
        });
        assert_eq!(ran.err().as_deref(), Some("done"));
    }
}

/// Holds files whole for a cell-by-cell command up to `max` samples on this thread while it
/// lives ([`crate::cmd::in_blocks::BLOCKS_PAST`]), then as before.
struct BlocksPast;

impl BlocksPast {
    fn at(max: usize) -> BlocksPast {
        crate::cmd::in_blocks::BLOCKS_PAST.with(|c| c.set(Some(max)));
        BlocksPast
    }
}

impl Drop for BlocksPast {
    fn drop(&mut self) {
        crate::cmd::in_blocks::BLOCKS_PAST.with(|c| c.set(None));
    }
}

/// Whole-file runs still budget their distinct reads together.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn band_math_whole_file_reads_share_one_budget() {
    let d = dir("bandmath-extras");
    let path = thousandths(&d);
    let mut s = Session::new(Project::default());
    let add = |s: &mut Session, name: &str, path: &str| {
        let r = rustgis_data::raster::read_path(std::path::Path::new(path)).unwrap();
        s.map_mut().add_raster(name, rustgis_map::RasterLayer::tiled_file(r, path));
    };
    add(&mut s, "checks", &path);
    add(&mut s, "other", &path);
    // The other layers, read whole and kept for the run, must fit together before the first is
    // read, counting layers that share one cached file buffer once: four aliases of the same TIFF
    // share one 3M-sample buffer and fit under 6M, while three distinct 3M files (9M) are refused.
    let _blocks = BlocksPast::at(6_000_000);
    add(&mut s, "third", &path);
    add(&mut s, "fourth", &path);
    s.run(
        "raster.function",
        &json!({"layer": "checks", "function": "bandMath", "expression": "'other' + 'third' + 'fourth'", "name": "shared"}),
    )
    .unwrap();
    assert!(s.map().layer_by_name("shared").is_some());

    let other_path = d.join("other.tif");
    let third_path = d.join("third.tif");
    let fourth_path = d.join("fourth.tif");
    std::fs::copy(&path, &other_path).unwrap();
    std::fs::copy(&path, &third_path).unwrap();
    std::fs::copy(&path, &fourth_path).unwrap();
    add(&mut s, "other_file", other_path.to_str().unwrap());
    add(&mut s, "third_file", third_path.to_str().unwrap());
    add(&mut s, "fourth_file", fourth_path.to_str().unwrap());
    let p = json!({"layer": "checks", "function": "bandMath", "expression": "'other_file' + 'third_file' + 'fourth_file'", "name": "out"});
    let e = s.run("raster.function", &p).unwrap_err();
    assert!(e.contains("the other layers this expression reads") && e.contains("clip"), "{e}");
    s.run("raster.function", &json!({"layer": "checks", "function": "bandMath", "expression": "b1 + 'other_file'", "name": "one"}))
        .unwrap();
    assert!(s.map().layer_by_name("one").is_some());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn band_math_blocks_same_grid_and_linked_result() {
    let d = dir("bandmath-blocks");
    let path = thousandths(&d);
    let other_path = d.join("other.tif");
    let source = rustgis_data::raster::read_path(std::path::Path::new(&path)).unwrap();
    let mut bands: Vec<_> = source.bands.iter().map(|b| b.data.clone()).collect();
    bands[1].iter_mut().for_each(|v| *v = 255.0 - *v);
    let other = Raster::new("other", source.width, source.height, bands, source.transform, source.crs, None, source.color.clone(), "UInt8")
        .unwrap();
    rustgis_data::raster::cogwrite::write_file(&other, 0, &other_path).unwrap();
    let project = d.join("Survey.rgis");
    let params = json!({"layer": "checks", "function": "bandMath", "expression": "'checks'.b1 + 'other'.b2 / 4", "name": "result"});
    let mut whole = Session::new(Project::default());
    whole.run("layer.addData", &json!({"path": path})).unwrap();
    whole.run("layer.addData", &json!({"path": other_path, "name": "other"})).unwrap();
    whole.run("raster.function", &params).unwrap();
    let want = raster(&whole, "result").preview_ok("whole band math").unwrap();

    for extra_held_whole in [false, true] {
        let mut blocks = Session::new(Project::default());
        blocks.path = Some(project.clone());
        {
            let _held = HeldWhole::at(1_000_000);
            blocks.run("layer.addData", &json!({"path": path})).unwrap();
            if !extra_held_whole {
                blocks.run("layer.addData", &json!({"path": other_path, "name": "other"})).unwrap();
            }
        }
        if extra_held_whole {
            blocks.run("layer.addData", &json!({"path": other_path, "name": "other"})).unwrap();
        }
        assert_eq!(raster(&blocks, "checks").preview_ok("primary").unwrap().overview, Some((1000, 1000)));
        assert_eq!(raster(&blocks, "other").preview_ok("extra").unwrap().overview.is_none(), extra_held_whole);

        let _blocks = BlocksPast::at(900_000);
        assert!(crate::cmd::in_blocks::writes_file(&blocks, "raster.function", &params));
        if !extra_held_whole {
            let run = crate::cmd::workflows::raster_start(&mut blocks, "raster.function", &params).unwrap();
            let control = rustgis_analysis::control::Control::cancelled_at_look(200);
            let id = run.id;
            let error = run.run(&control).map(|_| ()).unwrap_err();
            crate::cmd::workflows::raster_abandon(&mut blocks, id);
            assert!(error.contains("cancelled"), "{error}");
            assert!(!d.join("Survey.rgis.data").exists());

            let limit = crate::cmd::gp::PART_SAMPLES.with(|c| c.replace(Some(10)));
            let refused = blocks.run("raster.function", &params);
            crate::cmd::gp::PART_SAMPLES.with(|c| c.set(limit));
            let error = refused.unwrap_err();
            assert_eq!(rustgis_data::error::ErrorCode::from_message(&error), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded));
            assert!(!d.join("Survey.rgis.data").exists());
        }
        // A full strip exceeds this limit, but one tile at a time fits.
        let limit = crate::cmd::gp::PART_SAMPLES.with(|c| c.replace(Some(800_000)));
        let made = blocks.run("raster.function", &params);
        crate::cmd::gp::PART_SAMPLES.with(|c| c.set(limit));
        let made = made.unwrap();
        let file = std::path::PathBuf::from(made["path"].as_str().unwrap());
        let got = rustgis_data::raster::read_path(&file).unwrap();
        assert_eq!((got.width, got.height, got.transform, got.nodata), (want.width, want.height, want.transform, want.nodata));
        assert_eq!(got.bands[0].data, want.bands[0].data);
        blocks.run("project.save", &json!({"path": project})).unwrap();
        blocks.run("edit.undo", &Value::Null).unwrap();
        assert!(blocks.map().layer_by_name("result").is_none());
        assert!(file.exists());
        let mut reopened = Session::new(Project::default());
        reopened.run("project.open", &json!({"path": project})).unwrap();
        assert_eq!(raster(&reopened, "result").path.as_deref().map(std::path::Path::new), Some(file.as_path()));
    }
    let mut mixed = Session::new(Project::default());
    mixed.run("layer.addData", &json!({"path": path})).unwrap();
    let _held = HeldWhole::at(1_000_000);
    mixed.run("layer.addData", &json!({"path": other_path, "name": "other"})).unwrap();
    assert!(crate::cmd::in_blocks::writes_file(&mixed, "raster.function", &params));
    let made = mixed.run("raster.function", &params).unwrap();
    assert!(made.get("path").is_none());
    let got = raster(&mixed, "result").preview_ok("mixed band math").unwrap();
    assert_eq!(got.bands[0].data, want.bands[0].data);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn band_math_blocks_resample_onto_a_whole_primary() {
    use rustgis_data::loss::LossCode;
    let d = dir("bandmath-resampled");
    let primary_grid = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.002, pixel_height: -0.002 };
    let primary =
        Raster::new("primary", 520, 525, vec![vec![2.0; 520 * 525]], primary_grid, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();

    // Nine padded TIFF tiles put the full image past the local overview reader's budget.
    const SIDE: u32 = 1040;
    for (file, crs, grid) in [
        ("geographic.tif", Crs::LonLat, GeoTransform { origin_x: 10.2, origin_y: 46.0, pixel_width: 0.0015, pixel_height: -0.0015 }),
        (
            "mercator.tif",
            Crs::WebMercator,
            GeoTransform { origin_x: 1_135_000.0, origin_y: 5_790_000.0, pixel_width: 180.0, pixel_height: -180.0 },
        ),
    ] {
        let path = d.join(file);
        let values = (0..SIDE * SIDE).map(|i| if i % 41 == 0 { -9999.0 } else { ((i * 17 + i / SIDE * 59) % 101) as f32 / 3.0 }).collect();
        let extra = Raster::new("extra", SIDE, SIDE, vec![values], grid, crs, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
        rustgis_data::raster::cogwrite::write_file(&extra, 0, &path).unwrap();
        for method in ["nearest", "bilinear", "cubic"] {
            let params =
                json!({"layer":"primary", "function":"bandMath", "expression":"b1 + 'extra'", "resampling":method, "name":"result"});
            let run = |held: bool| {
                let mut s = Session::new(Project::default());
                s.map_mut().add_raster("primary", rustgis_map::RasterLayer::from_path(primary.clone(), "primary.tif"));
                let _limit = held.then(|| HeldWhole::at(110_000));
                s.run("layer.addData", &json!({"path":path, "name":"extra"})).unwrap();
                assert_eq!(raster(&s, "extra").preview_ok("input").unwrap().overview.is_some(), held);
                let mark = s.notice_mark();
                let made = s.run("raster.function", &params).unwrap();
                assert!(made.get("path").is_none());
                let notices = s.notices_since(mark).iter().filter_map(|n| n.loss().map(|code| (code, n.text.clone()))).collect::<Vec<_>>();
                (raster(&s, "result").preview_ok("result").unwrap().as_ref().clone(), notices)
            };
            let (want, expected) = run(false);
            let (got, notices) = run(true);
            assert_eq!((got.width, got.height, got.transform), (want.width, want.height, want.transform));
            let mismatch = got.bands[0].data.iter().zip(&want.bands[0].data).position(|(got, want)| got.to_bits() != want.to_bits());
            assert_eq!(mismatch, None, "{crs:?} {method}");
            assert!(expected.iter().any(|(code, _)| *code == LossCode::ApproximatedResampled));
            assert!(expected.iter().any(|(code, _)| *code == LossCode::DroppedOutsideInput));
            assert_eq!(notices, expected, "{crs:?} {method}");
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn band_math_blocks_refuse_striped_overviews_in_either_role() {
    let d = dir("bandmath-striped");
    let path = d.join("striped.tif");
    let grid = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.01, pixel_height: -0.01 };
    let full = Raster::new("whole", 100, 100, vec![vec![7.0; 10_000]], grid, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    std::fs::write(&path, rustgis_data::raster::geotiff::write(&full, 0).unwrap()).unwrap();
    let grid = GeoTransform { pixel_width: 0.02, pixel_height: -0.02, ..grid };
    let mut overview = Raster::new("striped", 50, 50, vec![vec![7.0; 2500]], grid, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    overview.overview = Some((100, 100));
    overview.set_embedded_source_revision(rustgis_data::raster::FileRevision::capture(&std::fs::metadata(&path).unwrap()).unwrap());
    let mut s = Session::new(Project::default());
    s.map_mut().add_raster("striped", rustgis_map::RasterLayer::tiled_file(overview, path.to_string_lossy()));
    s.map_mut().add_raster("whole", rustgis_map::RasterLayer::from_path(full, "whole.tif"));
    for (primary, extra) in [("striped", "whole"), ("whole", "striped")] {
        let p = json!({"layer":primary, "function":"bandMath", "expression":format!("b1 + '{extra}'"), "name":"result"});
        let err = s.run("raster.function", &p).unwrap_err();
        assert!(err.contains("striped: too large to read whole"), "{err}");
        assert!(s.map().layer_by_name("result").is_none());
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn gdal_reads_band_math_blocks_output() {
    if !rustgis_data::raster::gdal::test_runs().unwrap() {
        return;
    }
    let d = dir("bandmath-gdal");
    let path = thousandths(&d);
    let mut s = Session::new(Project::default());
    s.path = Some(d.join("Survey.rgis"));
    let _held = HeldWhole::at(1_000_000);
    let _blocks = BlocksPast::at(900_000);
    s.run("layer.addData", &json!({"path":path})).unwrap();
    s.run("layer.addData", &json!({"path":path, "name":"other"})).unwrap();
    let p = json!({"layer":"checks", "function":"bandMath", "expression":"b1 + 'other'.b2 / 4", "name":"result"});
    let out = s.run("raster.function", &p).unwrap();
    let file = out["path"].as_str().unwrap();
    let read = |program, args: &[&str]| {
        let output = std::process::Command::new(rustgis_data::source::gdal::program(program).unwrap()).args(args).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    };
    let info: Value = serde_json::from_str(&read("gdalinfo", &["-json", file])).unwrap();
    assert_eq!(info["size"], json!([1000, 1000]));
    assert_eq!(info["bands"][0]["type"], "Float32");
    assert_eq!(info["bands"][0]["overviews"][0]["size"], json!([500, 500]));
    let sample = read("gdal_translate", &["-q", "-ovr", "NONE", "-srcwin", "600", "400", "1", "1", "-of", "XYZ", file, "/vsistdout/"]);
    let value = sample.split_whitespace().last().unwrap().parse::<f32>().unwrap();
    assert_eq!(value, ((600 * 7 + 400 * 13) % 256) as f32 + 150.0 / 4.0);
}

/// A multi-input function chain (one with a step `input` or a `bandMath` reference beyond the
/// step's current input) never streams in blocks: over a file too large to read whole at its full
/// size, it refuses with advice to clip instead of reading an overview, and `in_blocks::writes_file`
/// agrees. A Band Math step whose only raster is the chain's primary layer (including a legacy
/// chain quoting the primary layer in a later step, which reads the previous output) stays
/// eligible for block processing and produces a full-resolution result.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn function_chain_multi_input_refuses_files_too_large_to_read_whole() {
    struct Live;
    impl crate::policy::Revocation for Live {
        fn allows(&self, _: crate::policy::Effects) -> bool {
            true
        }
    }
    let d = dir("chain-multi-input");
    let path = thousandths(&d);
    let _held = HeldWhole::at(1_000_000);
    let mut s = Session::new(Project::default());
    s.path = Some(d.join("Survey.rgis"));
    s.run("layer.addData", &json!({"path": path})).unwrap();
    s.run("layer.addData", &json!({"path": path, "name": "other"})).unwrap();
    let _blocks = BlocksPast::at(900_000);
    let scope = crate::policy::Scope::assistant(8, std::sync::Arc::new(Live));

    // A primary-only Band Math chain stays eligible for block processing at full resolution.
    let primary_only =
        json!({"layer": "checks", "steps": [{"function": "bandMath", "expression": "'checks' * 2"}], "name": "primary_only"});
    assert!(matches!(
        s.review(&scope, &crate::policy::Call::command("raster.functionChain", primary_only.clone())),
        crate::policy::Outcome::NeedsApproval(_)
    ));
    let res = s.run("raster.functionChain", &primary_only).unwrap();
    let written_path = std::path::PathBuf::from(res["path"].as_str().unwrap());
    let full = rustgis_data::raster::read_path(&written_path).unwrap();
    assert_eq!((full.width, full.height, full.overview), (1000, 1000, None));
    assert_eq!(full.bands[0].data[0], 0.0);
    assert_eq!(full.bands[0].data[1], 14.0);
    s.run("layer.remove", &json!({"layer": "primary_only"})).unwrap();

    // A legacy chain (no `id`/`input`) quoting the primary layer in a later step binds to the
    // previous step's output, so it stays eligible and streams in blocks at full resolution.
    let legacy_slope = json!({
        "layer": "checks",
        "steps": [{"function": "slope"}, {"function": "bandMath", "expression": "b1 + 'checks'"}],
        "name": "legacy_slope"
    });
    assert!(matches!(
        s.review(&scope, &crate::policy::Call::command("raster.functionChain", legacy_slope.clone())),
        crate::policy::Outcome::NeedsApproval(_)
    ));
    let res = s.run("raster.functionChain", &legacy_slope).unwrap();
    let written_path = std::path::PathBuf::from(res["path"].as_str().unwrap());
    let full = rustgis_data::raster::read_path(&written_path).unwrap();
    assert_eq!((full.width, full.height, full.overview), (1000, 1000, None));
    s.run("layer.remove", &json!({"layer": "legacy_slope"})).unwrap();

    let legacy_math = json!({
        "layer": "checks",
        "steps": [{"function": "bandMath", "expression": "b1 * 2"}, {"function": "bandMath", "expression": "'checks' + 1"}],
        "name": "legacy_math"
    });
    assert!(matches!(
        s.review(&scope, &crate::policy::Call::command("raster.functionChain", legacy_math.clone())),
        crate::policy::Outcome::NeedsApproval(_)
    ));
    let res = s.run("raster.functionChain", &legacy_math).unwrap();
    let written_path = std::path::PathBuf::from(res["path"].as_str().unwrap());
    let full = rustgis_data::raster::read_path(&written_path).unwrap();
    assert_eq!((full.width, full.height, full.overview), (1000, 1000, None));
    assert_eq!(full.bands[0].data[0], 1.0);
    assert_eq!(full.bands[0].data[1], 15.0);
    s.run("layer.remove", &json!({"layer": "legacy_math"})).unwrap();

    // Explicit `input` naming the previous step's `id` is single-input like the default, so it
    // streams in blocks at full resolution and gives the same cells as omitting `input`.
    let explicit_prev = json!({
        "layer": "checks",
        "steps": [
            {"function": "slope", "id": "s"},
            {"function": "bandMath", "input": "s", "expression": "b1 * 2"}
        ],
        "name": "explicit_prev"
    });
    let implicit_prev = json!({
        "layer": "checks",
        "steps": [
            {"function": "slope", "id": "s"},
            {"function": "bandMath", "expression": "b1 * 2"}
        ],
        "name": "implicit_prev"
    });
    assert!(matches!(
        s.review(&scope, &crate::policy::Call::command("raster.functionChain", explicit_prev.clone())),
        crate::policy::Outcome::NeedsApproval(_)
    ));
    let res_explicit = s.run("raster.functionChain", &explicit_prev).unwrap();
    let res_implicit = s.run("raster.functionChain", &implicit_prev).unwrap();
    let full_explicit = rustgis_data::raster::read_path(std::path::Path::new(res_explicit["path"].as_str().unwrap())).unwrap();
    let full_implicit = rustgis_data::raster::read_path(std::path::Path::new(res_implicit["path"].as_str().unwrap())).unwrap();
    assert_eq!((full_explicit.width, full_explicit.height, full_explicit.overview), (1000, 1000, None));
    assert_eq!(full_explicit.bands[0].data, full_implicit.bands[0].data);
    s.run("layer.remove", &json!({"layer": "explicit_prev"})).unwrap();
    s.run("layer.remove", &json!({"layer": "implicit_prev"})).unwrap();

    // Renaming a tiled layer leaves its held raster name (`checks`) unchanged: a legacy chain
    // quoting `'checks'` in step 1 or step 2 still routes through block streaming.
    s.run("layer.rename", &json!({"layer": "checks", "name": "elev_checks"})).unwrap();
    let legacy_renamed_step1 = json!({
        "layer": "elev_checks",
        "steps": [
            {"function": "bandMath", "expression": "'checks' * 2 + 1"}
        ],
        "name": "legacy_renamed_step1"
    });
    assert!(matches!(
        s.review(&scope, &crate::policy::Call::command("raster.functionChain", legacy_renamed_step1.clone())),
        crate::policy::Outcome::NeedsApproval(_)
    ));
    let res = s.run("raster.functionChain", &legacy_renamed_step1).unwrap();
    let full = rustgis_data::raster::read_path(std::path::Path::new(res["path"].as_str().unwrap())).unwrap();
    assert_eq!((full.width, full.height, full.overview), (1000, 1000, None));
    assert_eq!(full.bands[0].data[0], 1.0);
    assert_eq!(full.bands[0].data[1], 15.0);
    s.run("layer.remove", &json!({"layer": "legacy_renamed_step1"})).unwrap();

    let legacy_renamed = json!({
        "layer": "elev_checks",
        "steps": [
            {"function": "bandMath", "expression": "b1 * 2"},
            {"function": "bandMath", "expression": "'checks' + 1"}
        ],
        "name": "legacy_renamed"
    });
    assert!(matches!(
        s.review(&scope, &crate::policy::Call::command("raster.functionChain", legacy_renamed.clone())),
        crate::policy::Outcome::NeedsApproval(_)
    ));
    let res = s.run("raster.functionChain", &legacy_renamed).unwrap();
    let full = rustgis_data::raster::read_path(std::path::Path::new(res["path"].as_str().unwrap())).unwrap();
    assert_eq!((full.width, full.height, full.overview), (1000, 1000, None));
    assert_eq!(full.bands[0].data[0], 1.0);
    assert_eq!(full.bands[0].data[1], 15.0);
    s.run("layer.remove", &json!({"layer": "legacy_renamed"})).unwrap();
    s.run("layer.rename", &json!({"layer": "elev_checks", "name": "checks"})).unwrap();

    for p in [
        json!({"layer": "checks", "steps": [{"function": "slope", "id": "s"}, {"function": "bandMath", "input": "checks", "expression": "'s' + 'other'"}], "name": "out"}),
        json!({"layer": "checks", "steps": [{"function": "slope", "input": "other"}], "name": "out"}),
        json!({"layer": "checks", "steps": [{"function": "bandMath", "expression": "'other' * 2"}], "name": "out"}),
        json!({"layer": "checks", "steps": [{"function": "slope"}, {"function": "bandMath", "expression": "b1 + 'other'"}], "name": "out"}),
        json!({"layer": "checks", "steps": [{"function": "slope", "id": "s"}, {"function": "bandMath", "expression": "'s' + 'checks'"}], "name": "out"}),
    ] {
        // `in_blocks::writes_file` agrees: multi-input chains never stream to a file in blocks.
        assert!(matches!(
            s.review(&scope, &crate::policy::Call::command("raster.functionChain", p.clone())),
            crate::policy::Outcome::Allowed
        ));
        let e = s.run("raster.functionChain", &p).unwrap_err();
        assert!(
            e.contains("too large to read whole at its full size, which a chain that reads another layer or resamples onto one needs")
                && e.contains("clip"),
            "{e}"
        );
        assert!(s.map().layer_by_name("out").is_none());
    }
    drop(_blocks);

    // One 3M-sample TIFF opened under four names shares one read buffer and fits in 6M.
    let _blocks = BlocksPast::at(6_000_000);
    s.run("layer.addData", &json!({"path": path, "name": "third"})).unwrap();
    s.run("layer.addData", &json!({"path": path, "name": "fourth"})).unwrap();
    let shared_p = json!({
        "layer": "checks",
        "steps": [
            {"function": "bandMath", "id": "a", "input": "other", "expression": "b1"},
            {"function": "bandMath", "input": "checks", "expression": "'a' + 'third' + 'fourth'"}
        ],
        "name": "shared_fits"
    });
    s.run("raster.functionChain", &shared_p).unwrap();
    assert!(s.map().layer_by_name("shared_fits").is_some());

    // Distinct file-backed layers whose combined full size passes `holds(whole)` are refused before reading.
    let other_path = d.join("other.tif");
    let third_path = d.join("third.tif");
    std::fs::copy(&path, &other_path).unwrap();
    std::fs::copy(&path, &third_path).unwrap();
    s.run("layer.addData", &json!({"path": other_path, "name": "other_file"})).unwrap();
    s.run("layer.addData", &json!({"path": third_path, "name": "third_file"})).unwrap();
    let p = json!({
        "layer": "checks",
        "steps": [
            {"function": "bandMath", "id": "a", "input": "other_file", "expression": "b1"},
            {"function": "bandMath", "input": "checks", "expression": "'a' + 'third_file'"}
        ],
        "name": "too_many"
    });
    let e = s.run("raster.functionChain", &p).unwrap_err();
    assert!(e.contains("the layers this chain reads") && e.contains("clip"), "{e}");
    assert!(s.map().layer_by_name("too_many").is_none());

    // Peak check includes whole-read file-backed layers (`whole` = 6M, chain peak = 2M -> 8M total):
    // when the chain peak alone fits (2M <= 7M) and the files fit `whole_limit` (6M <= 6M), but
    // whole + peak (8M) exceeds `chain_sample_limit` (7M), the chain is refused.
    struct ChainLimitGuard;
    impl Drop for ChainLimitGuard {
        fn drop(&mut self) {
            crate::cmd::workflows::CHAIN_SAMPLE_LIMIT.with(|c| c.set(None));
        }
    }
    let fits_chain = json!({
        "layer": "checks",
        "steps": [
            {"function": "bandMath", "id": "a", "expression": "b1"},
            {"function": "bandMath", "input": "checks", "expression": "'a' + 'other_file'"}
        ],
        "name": "fits"
    });
    {
        let _limit_guard = ChainLimitGuard;
        crate::cmd::workflows::CHAIN_SAMPLE_LIMIT.with(|c| c.set(Some(7_000_000)));
        let e = s.run("raster.functionChain", &fits_chain).unwrap_err();
        assert!(e.contains("8000000") && e.contains("7000000") && e.contains("whole-read layers") && e.contains("project or clip"), "{e}");
        assert!(s.map().layer_by_name("fits").is_none());

        // At 8M (6M whole-read + 2M chain peak), the chain fits and succeeds.
        crate::cmd::workflows::CHAIN_SAMPLE_LIMIT.with(|c| c.set(Some(8_000_000)));
        s.run("raster.functionChain", &fits_chain).unwrap();
        assert!(s.map().layer_by_name("fits").is_some());

        // A single-input chain that uses `id` (so `full_res` is false) still keeps the cached
        // whole-file read in `RUN_READS` (3M) alongside step 1's output (1M) and step 2's output
        // (1M) = 5M total: under a 4M limit it is refused with the same error as the explicit
        // first-step `input` variant, while a legacy chain without `id`/`input` keeps its old
        // admission.
        let named_implicit = json!({
            "layer": "checks",
            "steps": [
                {"id": "s", "function": "bandMath", "expression": "b1"},
                {"function": "bandMath", "expression": "b1 + 1"}
            ],
            "name": "named_implicit"
        });
        let named_explicit = json!({
            "layer": "checks",
            "steps": [
                {"id": "s", "input": "checks", "function": "bandMath", "expression": "b1"},
                {"function": "bandMath", "expression": "b1 + 1"}
            ],
            "name": "named_explicit"
        });
        let legacy_same = json!({
            "layer": "checks",
            "steps": [
                {"function": "bandMath", "expression": "b1"},
                {"function": "bandMath", "expression": "b1 + 1"}
            ],
            "name": "legacy_same"
        });
        crate::cmd::workflows::CHAIN_SAMPLE_LIMIT.with(|c| c.set(Some(4_000_000)));
        let e_implicit = s.run("raster.functionChain", &named_implicit).unwrap_err();
        let e_explicit = s.run("raster.functionChain", &named_explicit).unwrap_err();
        assert_eq!(e_implicit, e_explicit);
        assert!(
            e_implicit.contains("5000000")
                && e_implicit.contains("4000000")
                && e_implicit.contains("whole-read layers")
                && e_implicit.contains("project or clip"),
            "{e_implicit}"
        );
        assert!(s.map().layer_by_name("named_implicit").is_none());
        s.run("raster.functionChain", &legacy_same).unwrap();
        assert!(s.map().layer_by_name("legacy_same").is_some());

        crate::cmd::workflows::CHAIN_SAMPLE_LIMIT.with(|c| c.set(Some(5_000_000)));
        s.run("raster.functionChain", &named_implicit).unwrap();
        assert!(s.map().layer_by_name("named_implicit").is_some());
    }
}

/// Multi-input function chains enforce the whole-read requirement on resample targets too:
/// individually, in the combined budget, and on the actual read so an overview fallback cannot
/// silently supply a coarser target grid, while a target that fits at full size works.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn function_chain_multi_input_checks_resample_targets_and_overview_fallback() {
    let d = dir("chain-resample-target");
    let path_a = thousandths(&d);
    let path_b = d.join("target_b.tif");
    let path_c = d.join("extra_c.tif");
    std::fs::copy(&path_a, &path_b).unwrap();
    std::fs::copy(&path_a, &path_c).unwrap();
    let _held = HeldWhole::at(1_000_000);
    let mut s = Session::new(Project::default());
    let small = Raster::new(
        "small",
        4,
        2,
        vec![vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]],
        GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.25, pixel_height: -0.5 },
        Crs::LonLat,
        Some(-9999.0),
        ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    s.map_mut().add_raster("small".to_string(), rustgis_map::raster::RasterLayer::from_path(small, "small.tif".to_string()));
    s.run("layer.addData", &json!({"path": path_a, "name": "target_a"})).unwrap();
    s.run("layer.addData", &json!({"path": path_b, "name": "target_b"})).unwrap();
    s.run("layer.addData", &json!({"path": path_c, "name": "extra_c"})).unwrap();

    // 1. Individual check: target_a (3M samples) fails under a 900k budget even though `small` is resident.
    let single_target = json!({
        "layer": "small",
        "steps": [
            {"function": "bandMath", "id": "a", "expression": "b1 * 2"},
            {"function": "resample", "input": "small", "target": "target_a"}
        ],
        "name": "out"
    });
    {
        let _blocks = BlocksPast::at(900_000);
        let e = s.run("raster.functionChain", &single_target).unwrap_err();
        assert!(e.contains("target_a") && e.contains("too large to read whole") && e.contains("clip"), "{e}");
        assert!(s.map().layer_by_name("out").is_none());
    }

    // 2. Combined check: three distinct 3M files (9M total) exceed a 6M budget when target_a is counted.
    let combined_target = json!({
        "layer": "extra_c",
        "steps": [
            {"function": "bandMath", "id": "a", "input": "target_b", "expression": "b1"},
            {"function": "bandMath", "input": "extra_c", "expression": "b1 + 'a'"},
            {"function": "resample", "target": "target_a"}
        ],
        "name": "out"
    });
    {
        let _blocks = BlocksPast::at(6_000_000);
        let e = s.run("raster.functionChain", &combined_target).unwrap_err();
        assert!(e.contains("the layers this chain reads") && e.contains("9000000") && e.contains("clip"), "{e}");
        assert!(s.map().layer_by_name("out").is_none());
    }

    // 3. Actual-read check: when preflight passes but `target_a.read()` returns a held overview
    // (outside `reading_files`), the chain refuses rather than resampling onto the 500 × 500 overview.
    {
        let _blocks = BlocksPast::at(10_000_000);
        let work = crate::cmd::workflows::function_chain_work(&s, &single_target).unwrap();
        let e = match work() {
            Ok(_) => panic!("overview fallback must be refused"),
            Err(e) => e,
        };
        assert!(e.contains("target_a") && e.contains("too large to read whole") && e.contains("clip"), "{e}");
    }

    // 4. Target that fits at full size succeeds on the full 1000 × 1000 target grid.
    {
        let _blocks = BlocksPast::at(10_000_000);
        s.run("raster.functionChain", &single_target).unwrap();
        let out = raster(&s, "out").preview_ok("test fixture").unwrap();
        assert_eq!((out.width, out.height, out.overview), (1000, 1000, None));
    }
}

/// Indices over a layer read in place whose file is too large to read whole at its full size run
/// a block at a time (#2865): the result is the index of the file held whole, pixel for pixel, at
/// its full size. One too large to hold is written to a tiled GeoTIFF in the project's results
/// folder, which the new layer reads in place and another command can read at once, and said; the
/// Assistant asks before such a run, as it writes a file. A run cancelled at any of its checks, or
/// never added, leaves nothing behind, the folder included, and one run again makes it. A result
/// that fits is held, with no file. A script step that can't be stopped is refused.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn indices_over_a_file_too_large_to_read_whole_run_a_block_at_a_time() {
    use crate::cmd::workflows::{raster_abandon, raster_land, raster_start};
    use crate::policy::{Call, Effects, Outcome, Revocation, Scope};
    struct Live;
    impl Revocation for Live {
        fn allows(&self, _: Effects) -> bool {
            true
        }
    }
    let d = dir("blocks");
    let path = thousandths(&d);
    let ndvi = json!({"layer": "checks", "index": "ndvi", "red": 1, "nir": 2, "name": "index"});
    // The index of the file held whole.
    let want = {
        let mut whole = Session::new(Project::default());
        whole.run("layer.addData", &json!({"path": path})).unwrap();
        whole.run("raster.index", &ndvi).unwrap();
        raster(&whole, "index").preview_ok("test fixture").cloned().unwrap()
    };
    let same = |got: &Raster, why: &str| {
        assert_eq!((got.width, got.height, got.transform, got.nodata), (want.width, want.height, want.transform, want.nodata), "{why}");
        assert!(got.bands[0].data == want.bands[0].data, "{why}: the index of the file held whole");
    };
    let _held = HeldWhole::at(1_000_000);
    let mut s = Session::new(Project::default());
    s.path = Some(d.join("Survey.rgis"));
    s.run("layer.addData", &json!({"path": path})).unwrap();
    let folder = d.join("Survey.rgis.data");
    {
        // Read in blocks, but a result of a million pixels fits: held, with no file.
        let _blocks = BlocksPast::at(1_000_000);
        let mark = s.notice_mark();
        s.run("raster.index", &ndvi).unwrap();
        let rl = raster(&s, "index");
        assert!(!rl.tiled && rl.path.is_none(), "held, with no file");
        same(rl.preview_ok("test fixture").unwrap(), "held");
        assert!(!folder.exists(), "no folder for a result held");
        assert!(!said(&s, mark).iter().any(|n| n.contains("written to")));
        s.run("layer.remove", &json!({"layer": "index"})).unwrap();
    }
    let _blocks = BlocksPast::at(900_000);
    // The Assistant asks before a run that writes a file.
    let scope = Scope::assistant(7, std::sync::Arc::new(Live));
    let id = s.map().layer_by_name("checks").unwrap().id;
    for layer in [json!("checks"), json!(id), json!(id.to_string())] {
        let mut p = ndvi.clone();
        p["layer"] = layer;
        assert!(matches!(s.review(&scope, &Call::command("raster.index", p.clone())), Outcome::NeedsApproval(_)), "{p}");
    }
    // A script step on the app's window thread is refused, with what to do.
    let script = format!("raster.index {ndvi}");
    s.on_window_thread = true;
    let e = s.run("script.run", &json!({"script": script})).unwrap_err();
    s.on_window_thread = false;
    assert!(e.contains("a block at a time") && e.contains("run it on its own"), "{e}");
    let run = |s: &mut Session, p: &serde_json::Value, control: &std::sync::Arc<rustgis_analysis::control::Control>| {
        let run = raster_start(s, "raster.index", p).unwrap();
        let id = run.id;
        (id, run.run(control))
    };
    let count = rustgis_analysis::control::Control::cancelled_at_look(u64::MAX);
    let (id, made) = run(&mut s, &ndvi, &count);
    let looks = count.looked();
    assert!(looks > 6, "{looks} checks: it looks at Cancel between its blocks");
    // Made but never added: its file and the folder made for it go with it.
    drop(made);
    raster_abandon(&mut s, id);
    assert!(!folder.exists(), "a result never added left {folder:?}");
    // Cancelled at its checks (a spread of them, and its last ones): nothing left. Its threads
    // share the count, so a run can end with fewer checks than the count's: one that never got to
    // check `n` makes its result, which goes when it isn't added.
    let checks: std::collections::BTreeSet<u64> =
        (1..=looks).step_by((looks as usize / 64).max(1)).chain(looks.saturating_sub(10)..=looks).collect();
    for n in checks {
        let control = rustgis_analysis::control::Control::cancelled_at_look(n);
        let (id, made) = run(&mut s, &ndvi, &control);
        match made {
            Err(e) => assert!(e.starts_with("[error.operation-cancelled] Indices was cancelled"), "check {n}: {e}"),
            Ok(m) => {
                assert!(control.looked() < n, "check {n} of {}: not cancelled", control.looked());
                drop(m);
            }
        }
        raster_abandon(&mut s, id);
        assert!(!folder.exists(), "check {n}: left {folder:?}");
    }
    // Run to the end, and added as the app adds it.
    let mark = s.notice_mark();
    let (id, made) = run(&mut s, &ndvi, &rustgis_analysis::control::Control::new());
    assert!(raster_land(&mut s, id, made.unwrap()).unwrap());
    let v = s.run("raster.index", &json!({"ran": id})).unwrap();
    let file = folder.join("index.tif");
    assert_eq!(v["path"], json!(file.display().to_string()));
    let rl = raster(&s, "index");
    assert!(rl.tiled, "the result is read in place from its file");
    assert_eq!(rl.path.as_deref(), Some(file.display().to_string().as_str()));
    // It holds the overview the writer keeps (`in_blocks::OVERVIEW_SAMPLES`, lowered in tests; in a
    // release build the reader picks the same one, both being `2 << 20`).
    assert_eq!(rl.preview_ok("test fixture").map(|r| (r.width, r.overview)), Some((500, Some((1000, 1000)))));
    same(&rustgis_data::raster::read_path(&file).unwrap(), "written");
    let notes = said(&s, mark);
    assert!(
        notes.iter().any(|n| n.contains("a block at a time") && n.contains("1000 × 1000") && n.contains("Survey.rgis.data")),
        "{notes:?}"
    );
    // The result read in place feeds another run at once, a block at a time too.
    let again = json!({"layer": "index", "index": "ndvi", "red": 1, "nir": 1, "name": "again"});
    let (id, made) = run(&mut s, &again, &rustgis_analysis::control::Control::new());
    assert!(raster_land(&mut s, id, made.unwrap()).unwrap());
    s.run("raster.index", &json!({"ran": id})).unwrap();
    assert!(folder.join("again.tif").is_file());
    // Made again, it takes a name of its own.
    let (id, made) = run(&mut s, &ndvi, &rustgis_analysis::control::Control::new());
    assert!(raster_land(&mut s, id, made.unwrap()).unwrap());
    s.run("raster.index", &json!({"ran": id})).unwrap();
    assert!(folder.join("index 2.tif").is_file());
    // A script step off any window (the command line's, Python's) runs it.
    let scripted = json!({"layer": "checks", "index": "ndvi", "red": 1, "nir": 2, "name": "scripted"});
    s.run("script.run", &json!({"script": format!("raster.index {scripted}")})).unwrap();
    assert!(folder.join("scripted.tif").is_file());
}

/// Notices count affected output cells, not missing samples or skipped centre cells.
#[test]
fn terrain_functions_report_clamped_edges_and_filled_nodata_neighbours() {
    let d = dir("terrain-edge-notes");
    let path = d.join("height.tif");
    let mut heights = vec![10.0; 25];
    heights[12] = -9999.0;
    let dem = Raster::new(
        "height",
        5,
        5,
        vec![heights],
        GeoTransform { origin_x: 0.0, origin_y: 5.0, pixel_width: 1.0, pixel_height: -1.0 },
        Crs::WebMercator,
        Some(-9999.0),
        ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    std::fs::write(&path, rustgis_data::raster::geotiff::write(&dem, 0).unwrap()).unwrap();
    for function in ["slope", "aspect", "hillshade"] {
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": path})).unwrap();
        let mark = s.notice_mark();
        s.run("raster.function", &json!({"layer": "height", "function": function, "name": "out"})).unwrap();
        let notes = said(&s, mark);
        let edge = notes.iter().filter(|n| n.contains("clamped") && n.contains("neighbour")).collect::<Vec<_>>();
        assert_eq!(edge.len(), 1, "{function}: {notes:?}");
        assert!(edge[0].contains("16 output cells"), "{}", edge[0]);
        assert!(edge[0].contains("8 output cells"), "{}", edge[0]);
        assert!(edge[0].contains(function), "{}", edge[0]);
    }
}

/// A missing centre at four block corners must be counted once for the kept outputs,
/// not once per read margin. A chained stage also says when its margin counts are bounds.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn terrain_notices_and_pixels_agree_across_block_margins() {
    let d = dir("terrain-block-notes");
    let path = d.join("height.tif");
    let (w, h) = (1025, 1025);
    let mut values = vec![10.0; (w * h) as usize];
    values[511 * w as usize + 383] = -9999.0;
    let dem = Raster::new(
        "height",
        w,
        h,
        vec![values],
        GeoTransform { origin_x: 0.0, origin_y: h as f64, pixel_width: 1.0, pixel_height: -1.0 },
        Crs::WebMercator,
        Some(-9999.0),
        ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    let info = rustgis_data::raster::cogwrite::write_file(&dem, 0, &path).unwrap();
    assert_eq!(info.levels, vec![(1025, 1025), (513, 513), (257, 257)]);
    for (command, p) in [
        ("raster.function", json!({"layer": "height", "function": "slope", "name": "out"})),
        ("raster.functionChain", json!({"layer": "height", "steps": [{"function": "slope"}, {"function": "slope"}], "name": "out"})),
    ] {
        let mut whole = Session::new(Project::default());
        whole.run("layer.addData", &json!({"path": path})).unwrap();
        let mark = whole.notice_mark();
        whole.run(command, &p).unwrap();
        let want = raster(&whole, "out").preview_ok("test fixture").cloned().unwrap();
        let whole_notes: Vec<_> = said(&whole, mark).into_iter().filter(|n| n.contains("clamped boundary")).collect();
        // Nine padded 512-pixel tiles exceed the reader's overview budget; the
        // 513-pixel overview fits. Planning budgets input at 8 bytes per sample,
        // while its Float32 output still fits this threshold.
        let (_held, _blocks) = (HeldWhole::at(1000), BlocksPast::at(1_100_000));
        let mut blocked = Session::new(Project::default());
        blocked.run("layer.addData", &json!({"path": path})).unwrap();
        assert!(raster(&blocked, "height").tiled);
        assert_eq!(raster(&blocked, "height").preview_ok("test fixture").unwrap().overview, Some((w, h)));
        let mark = blocked.notice_mark();
        let reads = crate::cmd::gp::TILED_READS.with(std::cell::Cell::get);
        blocked.run(command, &p).unwrap();
        assert_eq!(crate::cmd::gp::TILED_READS.with(std::cell::Cell::get), reads, "{command}: no whole-file fallback");
        let got = raster(&blocked, "out").preview_ok("test fixture").unwrap();
        assert_eq!(got.bands[0].data, want.bands[0].data, "{command}");
        let notes: Vec<_> = said(&blocked, mark).into_iter().filter(|n| n.contains("clamped boundary")).collect();
        assert_eq!(notes.len(), whole_notes.len(), "{command}: {notes:?}");
        if command == "raster.function" {
            assert_eq!(notes, whole_notes);
            assert!(
                notes[0].contains("4096 output cells used clamped") && notes[0].contains("8 output cells used the centre"),
                "{notes:?}"
            );
        } else {
            assert_eq!(notes.len(), 2);
            assert!(notes[0].contains("at most") && notes[0].contains("repeated intermediate tile margins"), "{notes:?}");
            assert_eq!(notes[1], whole_notes[1], "the last stage counts only kept outputs");
        }
    }
}

/// Cells a chain's band math leaves past the range of 32-bit floats are said in one notice for
/// the run, with a count: exact when the raster is read whole, and qualified "at most" when it is
/// read a block at a time after a step over neighbours, whose margins later steps count again.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn chained_band_math_says_cells_past_the_range_once_and_bounds_block_counts() {
    // 10^37, then 10^37 · 100 = 10^39: past the range. 1 · 10^37 fits, and 10^37 · 1000 doesn't.
    let big = format!("1{}", "0".repeat(37));
    let d = dir("past-f32-chain");
    let small = d.join("small.tif");
    let mut values = vec![1.0f32; 25];
    for v in values.iter_mut().step_by(2) {
        *v = 100.0;
    }
    let gt = GeoTransform { origin_x: 0.0, origin_y: 5.0, pixel_width: 1.0, pixel_height: -1.0 };
    let r = Raster::new("small", 5, 5, vec![values], gt, Crs::WebMercator, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
    std::fs::write(&small, rustgis_data::raster::geotiff::write(&r, 0).unwrap()).unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": small})).unwrap();
    let steps = json!([{"function": "bandMath", "expression": format!("b1 * {big}")}, {"function": "bandMath", "expression": "b1 * 1000"}]);
    let mark = s.notice_mark();
    s.run("raster.functionChain", &json!({"layer": "small", "steps": steps, "name": "out"})).unwrap();
    let past: Vec<_> = said(&s, mark).into_iter().filter(|n| n.contains("32-bit floats")).collect();
    // 13 cells in the first step, the other 12 in the second: one notice for all 25.
    assert_eq!(past.len(), 1, "{past:?}");
    assert!(past[0].contains("25 cells past the range") && !past[0].contains("at most"), "{past:?}");
    // A chain that fits says nothing of it.
    let mark = s.notice_mark();
    s.run("raster.functionChain", &json!({"layer": "small", "steps": [{"function": "bandMath", "expression": "b1 * 2"}], "name": "fits"}))
        .unwrap();
    assert!(said(&s, mark).iter().all(|n| !n.contains("32-bit floats")), "{:?}", said(&s, mark));

    // A slope, then band math past the range, over a file read a block at a time.
    let path = d.join("height.tif");
    let (w, h) = (1025, 1025);
    let dem = Raster::new(
        "height",
        w,
        h,
        vec![vec![10.0; (w * h) as usize]],
        GeoTransform { origin_x: 0.0, origin_y: h as f64, pixel_width: 1.0, pixel_height: -1.0 },
        Crs::WebMercator,
        Some(-9999.0),
        ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    rustgis_data::raster::cogwrite::write_file(&dem, 0, &path).unwrap();
    let p = json!({"layer": "height", "steps": [{"function": "slope"}, {"function": "bandMath", "expression": format!("(b1 + 1) * {big} * 1000")}], "name": "out"});
    let mut whole = Session::new(Project::default());
    whole.run("layer.addData", &json!({"path": path})).unwrap();
    let mark = whole.notice_mark();
    whole.run("raster.functionChain", &p).unwrap();
    let exact: Vec<_> = said(&whole, mark).into_iter().filter(|n| n.contains("32-bit floats")).collect();
    assert_eq!(exact.len(), 1, "{exact:?}");
    assert!(!exact[0].contains("at most"), "{exact:?}");
    let (_held, _blocks) = (HeldWhole::at(1000), BlocksPast::at(1_100_000));
    let mut blocked = Session::new(Project::default());
    blocked.run("layer.addData", &json!({"path": path})).unwrap();
    assert!(raster(&blocked, "height").tiled);
    let mark = blocked.notice_mark();
    blocked.run("raster.functionChain", &p).unwrap();
    let bounded: Vec<_> = said(&blocked, mark).into_iter().filter(|n| n.contains("32-bit floats")).collect();
    assert_eq!(bounded.len(), 1, "{bounded:?}");
    assert!(bounded[0].contains("at most") && bounded[0].contains("repeated intermediate tile margins"), "{bounded:?}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pam_companions_reserve_streamed_output_names_until_installation() {
    use std::io::Write;

    let folder = dir("streamed-pam-reservation");
    let prior = "<PAMDataset><GeoTransform>10,0.1,0,45,0,-0.1</GeoTransform></PAMDataset>";
    let long = folder.join("streamed.tif.aux.xml");
    let short = folder.join("streamed 2.aux.xml");
    std::fs::write(&long, prior).unwrap();
    std::fs::write(&short, prior).unwrap();
    let bytes = rustgis_data::raster::cog::example(32, 16);
    let overview = rustgis_data::raster::geotiff::read(std::io::Cursor::new(&bytes), "streamed").unwrap();
    let (path, file, ()) = crate::cmd::in_blocks::write_new(&folder, "streamed", |output| {
        output.write_all(&bytes)?;
        Ok(())
    })
    .unwrap();
    assert_eq!(path, folder.join("streamed 3.tif"));
    let late = path.with_extension("tif.aux.xml");
    std::fs::write(&late, prior).unwrap();
    let made = crate::cmd::in_blocks::file_layer("streamed".into(), &path, file, Some(overview), "streamed", Vec::new()).unwrap();
    let mut session = Session::new(Project::default());
    let error = crate::cmd::workflows::add_made(&mut session, made).unwrap_err();
    assert!(error.contains(".aux.xml") && error.contains("retry"), "{error}");
    assert!(!path.exists());
    assert!(session.map().layer_by_name("streamed").is_none());
    for sidecar in [long, short, late] {
        assert_eq!(std::fs::read_to_string(sidecar).unwrap(), prior);
    }
}

/// A raster written ahead isn't added when the link it was asked for at leads to another file by
/// the time it lands (#6138): no layer, and neither file is replaced.
#[cfg(all(unix, not(target_arch = "wasm32")))]
#[test]
fn a_raster_written_ahead_is_not_added_once_its_link_leads_elsewhere() {
    let folder = dir("staged-link-moved");
    let bytes = rustgis_data::raster::cog::example(32, 16);
    let (one, two, link) = (folder.join("one.tif"), folder.join("two.tif"), folder.join("link.tif"));
    std::fs::write(&one, b"one").unwrap();
    std::fs::write(&two, b"two").unwrap();
    std::os::unix::fs::symlink(&one, &link).unwrap();
    let data = rustgis_data::raster::geotiff::read(std::io::Cursor::new(&bytes), "linked").unwrap();
    let layer = rustgis_map::RasterLayer::from_path(data, link.display().to_string());
    let file = rustgis_data::io::stage_atomic(&link, &bytes).unwrap();
    let made = crate::cmd::workflows::made_layer("linked".into(), layer, None, None).committing(file, Vec::new());
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(&two, &link).unwrap();
    let mut session = Session::new(Project::default());
    let error = crate::cmd::workflows::add_made(&mut session, made).unwrap_err();
    assert!(error.contains("link.tif") && error.contains("Nothing was replaced"), "{error}");
    assert!(session.map().layer_by_name("linked").is_none());
    assert_eq!((std::fs::read(&one).unwrap(), std::fs::read(&two).unwrap()), (b"one".to_vec(), b"two".to_vec()));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pam_companions_prevent_installation_of_non_tiled_outputs() {
    let folder = dir("non-tiled-pam-reservation");
    let bytes = rustgis_data::raster::cog::example(32, 16);
    for (name, linked) in [("linked", true), ("embedded", false)] {
        let path = folder.join(format!("{name}.tif"));
        let stage = || {
            let data = rustgis_data::raster::geotiff::read(std::io::Cursor::new(&bytes), name).unwrap();
            let layer = if linked {
                rustgis_map::RasterLayer::from_path(data, path.display().to_string())
            } else {
                rustgis_map::RasterLayer::from_written(data, format!("{name}.tif"), bytes.clone())
            };
            let file = rustgis_data::io::stage_atomic(&path, &bytes).unwrap();
            crate::cmd::workflows::made_layer(name.into(), layer, None, None).committing(file, vec!["class names not kept".into()])
        };
        let made = stage();
        let companion = path.with_extension("tif.aux.xml");
        let pam = "<PAMDataset><GeoTransform>10,0.1,0,45,0,-0.1</GeoTransform></PAMDataset>";
        std::fs::write(&companion, pam).unwrap();
        let mut session = Session::new(Project::default());
        let error = crate::cmd::workflows::add_made(&mut session, made).unwrap_err();
        assert!(error.contains("an .aux.xml sidecar appeared during writing"), "{error}");
        assert!(error.ends_with("(class names not kept)"), "what making it had to say goes with the refusal: {error}");
        assert!(!path.exists());
        assert!(session.map().layer_by_name(name).is_none());
        assert_eq!(std::fs::read_to_string(&companion).unwrap(), pam);

        std::fs::remove_file(companion).unwrap();
        crate::cmd::workflows::add_made(&mut session, stage()).unwrap();
        let output = raster(&session, name);
        assert!(path.is_file());
        if linked {
            output.preview_ok("test fixture").unwrap().check_original_file(&path).unwrap();
        } else {
            assert!(output.embedded.is_some());
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pam_snapshot_gives_the_same_grid_to_local_overview_original_and_partial_reads() {
    use crate::render::rustgis_tiles::cog;
    use rustgis_data::raster::{Part, read_displayed_tiff, read_path, read_path_part};

    let dir = dir("pam-snapshot");
    let path = dir.join("pam.tif");
    std::fs::write(&path, rustgis_data::raster::cog::example(32, 16)).unwrap();
    std::fs::write(
        path.with_extension("tif.aux.xml"),
        "<PAMDataset><SRS>EPSG:3857</SRS><GeoTransform>100,2,0,200,0,-2</GeoTransform></PAMDataset>",
    )
    .unwrap();
    let address = path.to_str().unwrap();
    let info = cog::area::info_blocking(address).unwrap();
    let held = cog::raster::local_overview_blocking(address, info.clone()).unwrap();
    let whole = read_path(&path).unwrap();
    let expected = GeoTransform { origin_x: 100., origin_y: 200., pixel_width: 2., pixel_height: -2. };
    assert_eq!((info.layout.transform, whole.transform), (expected, expected));
    assert_eq!((info.layout.crs, whole.crs, held.crs), (Crs::WebMercator, Crs::WebMercator, Crs::WebMercator));
    assert_eq!((held.transform.origin_x, held.transform.origin_y), (100., 200.));
    let original = held.read_original_image_grid(&std::fs::File::open(&path).unwrap(), &path).unwrap();
    assert_eq!((original.crs(), original.affine()), (Crs::WebMercator, [100., 2., 0., 200., 0., -2.]));
    let part = Part::pixels((0, 8), (0, 8), (32, 32)).unwrap();
    let partial = read_path_part(&path, part, 1024, Some(&held)).unwrap().unwrap();
    assert_eq!((partial.grid.0, partial.raster.crs), (expected, Crs::WebMercator));
    let reopened = read_displayed_tiff(&path, &held).unwrap();
    assert_eq!((reopened.transform, reopened.crs), (expected, Crs::WebMercator));
    let original_pixel = crate::geom::Coord::new(105., 193.);
    let location = Crs::WebMercator.transformer().unwrap().to_lonlat(original_pixel).unwrap();
    cog::forget_local_file(address);
    let identified = cog::point_from_displayed_blocking(address.to_owned(), location, &held).unwrap().unwrap();
    assert_eq!((identified.col, identified.row, identified.values[0]), (2, 3, whole.value(0, 2, 3)));
    let mut session = Session::new(Project::default());
    let id = session.map_mut().add_raster("pam", rustgis_map::RasterLayer::tiled_file(held, address.to_owned()));
    let frame: crate::box_edit::Frame = serde_json::from_value(session.run("raster.imageGrid", &json!({"layer":id})).unwrap()).unwrap();
    assert_eq!((frame.epsg, frame.width, frame.height, frame.affine), (3857, 32, 32, [100., 2., 0., 200., 0., -2.]));
    session.run("raster.function", &json!({"layer":id,"function":"bandMath","expression":"b1","name":"output"})).unwrap();
    let output = raster(&session, "output").preview_ok("test fixture").map(std::sync::Arc::as_ref).unwrap();
    assert_eq!((output.transform, output.crs), (expected, Crs::WebMercator));
    cog::forget_local_file(address);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn streamed_raster_rejects_an_added_pam_sidecar_until_reopened() {
    use crate::render::rustgis_tiles::cog;
    use std::io::Write;

    let dir = dir("streamed-pam");
    let bytes = rustgis_data::raster::cog::example(32, 16);
    let overview = rustgis_data::raster::geotiff::read(std::io::Cursor::new(&bytes), "streamed").unwrap();
    let (path, file, ()) = crate::cmd::in_blocks::write_new(&dir, "streamed", |output| {
        output.write_all(&bytes)?;
        Ok(())
    })
    .unwrap();
    let made = crate::cmd::in_blocks::file_layer("streamed".into(), &path, file, Some(overview), "streamed", Vec::new()).unwrap();
    let mut session = Session::new(Project::default());
    crate::cmd::workflows::add_made(&mut session, made).unwrap();
    let layer = raster(&session, "streamed");
    let held = layer.preview_ok("test fixture").map(std::sync::Arc::as_ref).unwrap();
    held.original_file_revision().unwrap().check_file(&path).unwrap();
    let address = path.to_str().unwrap();
    let header = cog::area::info_blocking(address).unwrap();
    header.check_displayed(held).unwrap();
    std::fs::write(path.with_extension("tif.aux.xml"), "<PAMDataset><GeoTransform>10,0.1,0,45,0,-0.1</GeoTransform></PAMDataset>").unwrap();
    let changed = cog::area::info_blocking(address).unwrap();
    assert!(changed.check_displayed(held).unwrap_err().contains(".aux.xml"));
    cog::forget_local_file(address);
}

/// The other commands that work cell by cell, or over a cell's neighbours, run a block at a time
/// over a file too large to read whole too (#2865), each making the raster it makes of the file
/// held whole, held or written to the results folder: Raster Functions by cell and over a cell's
/// neighbours (the cells around each block read with it; a hillshade held and written as bytes;
/// a remap's or threshold's overview of its classes), the Function Editor, and Process's
/// resample, which is made a block at a time when it can be held. What a remap meets is said as
/// of the whole raster. A chain that remaps after a step over neighbours reads the file as before,
/// and asks for no files.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn raster_functions_and_resamples_run_a_block_at_a_time() {
    let d = dir("functions");
    let path = thousandths(&d);
    // Training polygons: two of one class, a triangle of another straddling the rows and columns
    // of blocks, its edges across the grid's cells, and a third class's.
    let training = r#"{"type":"FeatureCollection","features":[
        {"type":"Feature","properties":{"class":"low"},"geometry":{"type":"Polygon","coordinates":[[[10.1,45.1],[10.3,45.1],[10.3,45.3],[10.1,45.3],[10.1,45.1]]]}},
        {"type":"Feature","properties":{"class":"high"},"geometry":{"type":"Polygon","coordinates":[[[10.35,45.2],[10.9,45.6],[10.6,45.85],[10.35,45.2]]]}},
        {"type":"Feature","properties":{"class":"low"},"geometry":{"type":"Polygon","coordinates":[[[10.5,45.2],[10.55,45.2],[10.55,45.25],[10.5,45.25],[10.5,45.2]]]}},
        {"type":"Feature","properties":{"class":"mid"},"geometry":{"type":"Polygon","coordinates":[[[10.7,45.05],[10.95,45.05],[10.95,45.15],[10.7,45.15],[10.7,45.05]]]}}]}"#;
    let open = |s: &mut Session| {
        s.run("layer.addData", &json!({"path": path})).unwrap();
        s.run("layer.addDataText", &json!({"fileName": "train.geojson", "text": training})).unwrap();
    };
    let cases = [
        ("raster.function", json!({"layer": "checks", "function": "slope", "band": 1, "name": "out"})),
        ("raster.function", json!({"layer": "checks", "function": "hillshade", "band": 2, "name": "out"})),
        (
            "raster.function",
            json!({"layer": "checks", "function": "remap", "band": 1, "ranges": [[0, 100, 1], [100, 300, 2], [7, 7, 3]], "name": "out"}),
        ),
        (
            "raster.function",
            json!({"layer": "checks", "function": "remap", "band": 1, "ranges": [[0, 100, 1], [7, 7, 3]], "keep": true, "name": "out"}),
        ),
        ("raster.function", json!({"layer": "checks", "function": "threshold", "band": 3, "value": 128, "name": "out"})),
        ("raster.function", json!({"layer": "checks", "function": "bandMath", "expression": "b1 * 2 - b3", "name": "out"})),
        (
            "raster.functionChain",
            json!({"layer": "checks", "steps": [{"function": "bandMath", "expression": "b1 + b2"}, {"function": "aspect"}, {"function": "slope"}], "name": "out"}),
        ),
        ("raster.process", json!({"layer": "checks", "operation": "resample", "factor": 3, "name": "out"})),
        (
            "raster.classifySupervised",
            json!({"layer": "checks", "training": "train", "classField": "class", "bands": [1, 2, 3], "name": "out"}),
        ),
    ];
    let reads = || crate::cmd::gp::TILED_READS.with(std::cell::Cell::get);
    for (command, p) in &cases {
        // Of the file held whole.
        let mut whole = Session::new(Project::default());
        open(&mut whole);
        let mark = whole.notice_mark();
        let answer = whole.run(command, p).unwrap();
        let want = raster(&whole, "out").preview_ok("test fixture").cloned().unwrap();
        let said_whole: Vec<String> = said(&whole, mark).into_iter().filter(|n| n.contains("matches no")).collect();
        assert_eq!(said_whole.is_empty(), p["function"] != "remap", "{command}: a range of the remap is empty, and said");
        // Held, then (one band past the limit, or for a resample its three bands) written, a block
        // at a time.
        let resample = *command == "raster.process";
        for (past, written) in [(1_000_000, false), (if resample { 300_000 } else { 900_000 }, true)] {
            let why = format!("{command} {p}, written {written}");
            let (_held, _blocks) = (HeldWhole::at(1_000_000), BlocksPast::at(past));
            let mut s = Session::new(Project::default());
            s.path = Some(d.join("Survey.rgis"));
            open(&mut s);
            assert!(raster(&s, "checks").tiled);
            let (before, mark) = (reads(), s.notice_mark());
            // The Assistant asks before a run that writes a file, and only then.
            let scope = crate::policy::Scope::assistant(8, std::sync::Arc::new(Live));
            // However the layer is given: by its name, its id, or its id as text.
            let id = s.map().layer_by_name("checks").unwrap().id;
            for layer in [json!("checks"), json!(id), json!(id.to_string())] {
                let mut p = p.clone();
                p["layer"] = layer;
                match s.review(&scope, &crate::policy::Call::command(command, p.clone())) {
                    crate::policy::Outcome::NeedsApproval(_) => {
                        assert!(written, "{command} {p}: the Assistant asks only before a file is written")
                    }
                    crate::policy::Outcome::Allowed => {
                        assert!(!written, "{command} {p}: the Assistant asks before a file is written")
                    }
                    crate::policy::Outcome::Refused(e) => panic!("{command} {p}: refused: {e}"),
                }
            }
            let got = s.run(command, p).unwrap();
            assert_eq!(reads(), before, "{why}: the file isn't read whole");
            let rl = raster(&s, "out");
            assert_eq!(rl.tiled, written, "{why}");
            let got_raster = if written {
                rustgis_data::raster::read_path(std::path::Path::new(rl.path.as_deref().unwrap())).unwrap()
            } else {
                rl.preview_ok("test fixture").map(std::sync::Arc::as_ref).unwrap().clone()
            };
            // A resample's file holds its means as floats.
            let kind = if resample && written { "Float32" } else { want.data_type.as_str() };
            assert_eq!(
                (
                    got_raster.width,
                    got_raster.height,
                    got_raster.transform,
                    got_raster.nodata,
                    got_raster.data_type.as_str(),
                    &got_raster.color
                ),
                (want.width, want.height, want.transform, want.nodata, kind, &want.color),
                "{why}"
            );
            assert_eq!(got_raster.bands.len(), want.bands.len(), "{why}: its bands");
            // A written resample of bytes is drawn on their 0 to 255, as the held one is, and of an
            // image without alpha says nothing of a no-data value.
            if resample && written {
                assert!(!said(&s, mark).iter().any(|n| n.contains("isn't written to its file")), "{why}");
                assert_eq!(raster(&s, "out").style.stretch, rustgis_map::Stretch::Custom { min: 0.0, max: 255.0, bands: None }, "{why}");
            }
            for (g, w) in got_raster.bands.iter().zip(&want.bands) {
                assert!(g.data == w.data, "{why}: band {} is the whole raster's", w.name);
                assert_eq!(g.name, w.name, "{why}");
            }
            // What a remap met is said as of the whole raster.
            let said_blocks: Vec<String> = said(&s, mark).into_iter().filter(|n| n.contains("matches no")).collect();
            assert_eq!(said_blocks, said_whole, "{why}");
            // The same classes and legend, drawn by the classes some pixel takes.
            if *command == "raster.classifySupervised" {
                assert_eq!(got["classes"], answer["classes"], "{why}");
                let drawn = |s: &Session| format!("{:?}", raster(s, "out").style.renderer);
                assert_eq!(drawn(&s), drawn(&whole), "{why}");
                assert!(answer["classes"].as_array().is_some_and(|c| c.len() == 3), "{why}: three classes");
            }
            // A remap's, threshold's or classes' overview held is of its classes, never an average
            // of two; one of a remap keeping the values it doesn't match averages them, as measures.
            if written && (matches!(p["function"].as_str(), Some("remap" | "threshold")) || *command == "raster.classifySupervised") {
                let classes: std::collections::BTreeSet<u32> = want.bands[0].data.iter().map(|v| v.to_bits()).collect();
                let held = rl.preview_ok("test fixture").map(std::sync::Arc::as_ref).unwrap();
                assert!(held.overview.is_some(), "{why}: an overview held");
                let only = held.bands[0].data.iter().all(|v| classes.contains(&v.to_bits()));
                assert_eq!(only, p["keep"] != true, "{why}: the overview holds only its values");
            }
            if p["function"] == "hillshade" {
                assert_eq!(rl.style.renderer, raster(&whole, "out").style.renderer, "{why}: drawn as a hillshade");
            }
            // Cancelled at its checks (a spread of them), it leaves nothing behind.
            let files = || std::fs::read_dir(d.join("Survey.rgis.data")).map(|r| r.count()).unwrap_or(0);
            let (before, count) = (files(), rustgis_analysis::control::Control::cancelled_at_look(u64::MAX));
            let run = crate::cmd::workflows::raster_start(&mut s, command, p).unwrap();
            let id = run.id;
            drop(run.run(&count));
            crate::cmd::workflows::raster_abandon(&mut s, id);
            assert!(count.looked() > 6, "{why}: it looks at Cancel between its blocks");
            for n in (1..=count.looked()).step_by((count.looked() as usize / 8).max(1)) {
                let control = rustgis_analysis::control::Control::cancelled_at_look(n);
                let run = crate::cmd::workflows::raster_start(&mut s, command, p).unwrap();
                let id = run.id;
                match run.run(&control) {
                    Err(e) => assert!(e.contains("was cancelled"), "{why}, check {n}: {e}"),
                    Ok(_) => assert!(control.looked() < n, "{why}, check {n}: not cancelled"),
                }
                crate::cmd::workflows::raster_abandon(&mut s, id);
                assert_eq!(files(), before, "{why}, check {n}: left a file");
            }
        }
    }
    // A resample this computer can't give the memory for now reads the file as before.
    {
        let (_held, _blocks) = (HeldWhole::at(1_000_000), BlocksPast::at(1_000_000));
        crate::cmd::in_blocks::AFFORDS.with(|c| c.set(Some(1 << 20)));
        let mut s = Session::new(Project::default());
        open(&mut s);
        let before = reads();
        let done = s.run("raster.process", &json!({"layer": "checks", "operation": "resample", "factor": 3, "name": "out"}));
        crate::cmd::in_blocks::AFFORDS.with(|c| c.set(None));
        done.unwrap();
        assert_eq!(reads(), before + 1, "read as before");
        assert!(!raster(&s, "out").tiled, "held, from the file read as before");
    }
    // A chain that remaps after a step over neighbours reads the file as before, writing nothing,
    // and the Assistant isn't asked for files for it.
    struct Live;
    impl crate::policy::Revocation for Live {
        fn allows(&self, _: crate::policy::Effects) -> bool {
            true
        }
    }
    let (_held, _blocks) = (HeldWhole::at(1_000_000), BlocksPast::at(900_000));
    let mut s = Session::new(Project::default());
    s.path = Some(d.join("Fallback.rgis"));
    open(&mut s);
    let p = json!({"layer": "checks", "steps": [{"function": "slope"}, {"function": "threshold", "value": 5}], "name": "out"});
    let scope = crate::policy::Scope::assistant(8, std::sync::Arc::new(Live));
    assert!(matches!(s.review(&scope, &crate::policy::Call::command("raster.functionChain", p.clone())), crate::policy::Outcome::Allowed));
    let before = reads();
    s.run("raster.functionChain", &p).unwrap();
    assert_eq!(reads(), before + 1, "read as before");
    assert!(!d.join("Fallback.rgis.data").exists());
}

/// A resample of a file too large to hold whose factor the run refuses (#4238) is planned as one
/// that writes its result, as a factor of 2 is: the Assistant is asked for files rather than not.
/// The run then refuses the factor, naming it, and leaves no layer and no file. A factor of 64,
/// whose result is held, asks for nothing.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_resample_factor_the_run_refuses_is_planned_as_writing() {
    struct Live;
    impl crate::policy::Revocation for Live {
        fn allows(&self, _: crate::policy::Effects) -> bool {
            true
        }
    }
    let d = dir("resample-refused");
    let path = thousandths(&d);
    let (_held, _blocks) = (HeldWhole::at(1_000_000), BlocksPast::at(300_000));
    let mut s = Session::new(Project::default());
    s.path = Some(d.join("Survey.rgis"));
    s.run("layer.addData", &json!({"path": path})).unwrap();
    assert!(raster(&s, "checks").tiled);
    let scope = crate::policy::Scope::assistant(8, std::sync::Arc::new(Live));
    let p = |factor: Value| json!({"layer": "checks", "operation": "resample", "factor": factor, "name": "out"});
    let review = |s: &Session, factor: Value| s.review(&scope, &crate::policy::Call::command("raster.process", p(factor)));
    assert!(matches!(review(&s, json!(2)), crate::policy::Outcome::NeedsApproval(_)), "factor 2: its result is written");
    assert!(matches!(review(&s, json!(64)), crate::policy::Outcome::Allowed), "factor 64: its result is held");
    for factor in [json!(1.25), json!(1), json!(100), json!("abc")] {
        assert!(matches!(review(&s, factor.clone()), crate::policy::Outcome::NeedsApproval(_)), "factor {factor}: asked");
        let e = s.run("raster.process", &p(factor.clone())).unwrap_err();
        let want =
            format!("factor {factor}: resample takes a whole number from 2 to 64; for another cell size use raster.project with cellSize");
        assert_eq!(e, want);
        assert!(s.map().layer_by_name("out").is_none(), "factor {factor}: no layer");
    }
    assert!(!d.join("Survey.rgis.data").exists(), "no file written");
}

/// A resample's pixel covering no pixel with a value takes the result's no-data value, the
/// file's, and one covering some averages those alone, whether the file is held whole or read a
/// block at a time.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_resampled_pixel_with_no_value_takes_the_no_data_value() {
    let d = dir("resample-nodata");
    const N: u32 = 600;
    let mut band: Vec<f32> = (0..N * N).map(|i| (i % 50) as f32).collect();
    for (x, y, v) in
        [(0, 0, -9999.0), (1, 0, -9999.0), (0, 1, -9999.0), (1, 1, -9999.0), (2, 0, 5.0), (3, 0, -9999.0), (2, 1, -9999.0), (3, 1, 7.0)]
    {
        band[(y * N + x) as usize] = v;
    }
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.001, pixel_height: -0.001 };
    let r = Raster::new("gaps", N, N, vec![band], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
    let path = d.join("gaps.tif");
    rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    let p = json!({"layer": "gaps", "operation": "resample", "factor": 2, "name": "out"});
    for in_blocks in [false, true] {
        let (_held, _blocks) = (HeldWhole::at(if in_blocks { 1000 } else { 1_000_000 }), BlocksPast::at(100_000));
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        assert_eq!(raster(&s, "gaps").tiled, in_blocks);
        let mark = s.notice_mark();
        s.run("raster.process", &p).unwrap();
        let out = raster(&s, "out").preview_ok("test fixture").cloned().unwrap();
        assert_eq!((out.width, out.nodata), (N / 2, Some(-9999.0)), "in blocks {in_blocks}");
        assert_eq!(out.bands[0].data[..2], [-9999.0, 6.0], "in blocks {in_blocks}");
        assert!(!said(&s, mark).iter().any(|n| n.contains("colour table")), "in blocks {in_blocks}: no palette, nothing said");
    }
}

/// A palette raster's resample says its colour table isn't kept (its indexes are averaged as grey
/// values), whether the file is held whole or read a block at a time.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_resampled_palette_says_its_colours_go() {
    let d = dir("resample-palette");
    const N: u32 = 600;
    let band: Vec<f32> = (0..N * N).map(|i| (i % 4) as f32).collect();
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.001, pixel_height: -0.001 };
    let colours = (0..256u32).map(|i| [i as u8, 0, 255 - i as u8, 255]).collect();
    let r = Raster::new("classes", N, N, vec![band], gt, Crs::LonLat, None, ColorHint::Palette(colours), "UInt8").unwrap();
    let path = d.join("classes.tif");
    rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    let p = json!({"layer": "classes", "operation": "resample", "factor": 2, "name": "out"});
    for in_blocks in [false, true] {
        let (_held, _blocks) = (HeldWhole::at(if in_blocks { 1000 } else { 1_000_000 }), BlocksPast::at(100_000));
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        assert_eq!(raster(&s, "classes").tiled, in_blocks);
        let mark = s.notice_mark();
        s.run("raster.process", &p).unwrap();
        let notes: Vec<String> = said(&s, mark).into_iter().filter(|n| n.contains("colour table isn't kept")).collect();
        assert_eq!(notes.len(), 1, "in blocks {in_blocks}: {notes:?}");
        // A loss, with its code, so `--strict`, Python and MCP see it.
        let coded = s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedColorTable)).count();
        assert_eq!(coded, 1, "in blocks {in_blocks}");
    }
}

/// Line Of Sight and the profiles read a layer read in place from its file along their line, not
/// the overview the layer holds (#4597): a wall two 10 m cells wide, which the overview averages
/// down, hides the far end and tops the profile, and nothing is said of a level. On the app's
/// window thread, which doesn't wait for a file, the overview is read and that is said, naming the
/// layer, the overview's size and the raster's, unless the app read the file before Line Of Sight.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn line_of_sight_and_profiles_read_the_file_along_their_line() {
    let d = dir("4597");
    // 1,025 10 m cells a side in UTM 31N: the ground at 100 m and a wall 150 m high down columns
    // 513 and 514, which every overview averages with the ground beside it, down to 125 m. Two
    // cells wide, so a point read between their centres reads its whole height.
    const W: u32 = 1025;
    const H: u32 = 1025;
    let z = (0..W * H).map(|i| if matches!(i % W, 513 | 514) { 150.0 } else { 100.0 }).collect();
    let gt = GeoTransform { origin_x: 500_000.0, origin_y: 5_450_000.0, pixel_width: 10.0, pixel_height: -10.0 };
    let r = Raster::new("dem", W, H, vec![z], gt, Crs::from_epsg(32631).unwrap(), None, ColorHint::Gray, "Float32").unwrap();
    let at = |col: u32| {
        let c = r.transformer().to_lonlat(rustgis_geom::Coord::new(500_005.0 + 10.0 * f64::from(col), 5_444_875.0)).unwrap();
        json!([c.x, c.y])
    };
    let (eye, far) = (at(0), at(W - 1));
    let path = d.join("dem.tif");
    let info = rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    assert_eq!(info.levels, vec![(W, H), (513, 513), (257, 257)], "the fixture's levels");
    let _held = HeldWhole::at(1000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    assert!(raster(&s, "dem").tiled);
    let held = raster(&s, "dem").preview_ok("test fixture").cloned().unwrap();
    assert_eq!(held.overview, Some((W, H)), "the layer holds an overview: {} × {}", held.width, held.height);
    let losses = |s: &Session, mark: u64| {
        s.notices_since(mark)
            .iter()
            .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedOverview))
            .map(|n| n.text.clone())
            .collect::<Vec<_>>()
    };
    let sight = json!({"layer": "dem", "from": eye, "to": far, "observerHeight": 60});
    let profile = json!({"layer": "dem", "points": [eye, far], "samples": 2048});
    // Read from the file: the wall hides the far end and tops the profile, and nothing is said.
    let mark = s.notice_mark();
    let los = s.run("analysis.lineOfSight", &sight).unwrap();
    assert_eq!(los["visible"], false, "the wall is in the file");
    let p = s.run("profile.create", &profile).unwrap();
    assert!(p["max"].as_f64().unwrap() > 140.0, "the profile tops the wall: {}", p["max"]);
    assert!(losses(&s, mark).is_empty(), "{:?}", losses(&s, mark));
    // A part past what the run holds is read from a level of the file that holds it, and said.
    crate::cmd::gp::PART_SAMPLES.with(|c| c.set(Some(3000)));
    let mark = s.notice_mark();
    s.run("analysis.lineOfSight", &sight).unwrap();
    crate::cmd::gp::PART_SAMPLES.with(|c| c.set(None));
    let said = losses(&s, mark);
    let level = "Line Of Sight: read at the finest level each can hold: dem at its 257 × 257 overview of the 1025 × 1025 raster, a ";
    assert!(said.len() == 1 && said[0].starts_with(level) && said[0].ends_with("can be missed"), "{said:?}");
    // On the window's thread: the overview, said once a command, with its size and the raster's.
    s.statistics_need_read_ahead(true);
    let mark = s.notice_mark();
    let los = s.run("analysis.lineOfSight", &sight).unwrap();
    assert_eq!(los["visible"], true, "the overview averages the wall down");
    let p = s.run("profile.create", &profile).unwrap();
    assert!(p["max"].as_f64().unwrap() < 140.0, "{}", p["max"]);
    let said = losses(&s, mark);
    let size = format!("{} × {} overview the layer holds, not its {W} × {H} raster", held.width, held.height);
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].starts_with("Line Of Sight: dem read at the ") && said[0].contains(&size), "{said:?}");
    assert!(said[1].starts_with("Create Profile: dem read at the ") && said[1].contains(&size), "{said:?}");
    // Run by the app, which reads the file on a thread of its own before Line Of Sight runs on its
    // window thread: the file, and nothing said.
    let mark = s.notice_mark();
    let read = crate::cmd::reads::read_ahead(&mut s, "analysis.lineOfSight", &sight)
        .unwrap()
        .run(&crate::analysis::control::Control::new())
        .unwrap();
    let los = crate::cmd::reads::read_land(&mut s, read).unwrap();
    assert_eq!(los["visible"], false, "the file, read ahead");
    assert!(losses(&s, mark).is_empty(), "{:?}", losses(&s, mark));
    // Renamed while its file is read: still the same layer, and what was read of it.
    let id = s.map().layer_by_name("dem").unwrap().id;
    let by_id = json!({"layer": id, "from": eye, "to": far, "observerHeight": 60});
    let mark = s.notice_mark();
    let read = crate::cmd::reads::read_ahead(&mut s, "analysis.lineOfSight", &by_id)
        .unwrap()
        .run(&crate::analysis::control::Control::new())
        .unwrap();
    s.run("layer.rename", &json!({"layer": id, "name": "hills"})).unwrap();
    let los = crate::cmd::reads::read_land(&mut s, read).unwrap();
    assert_eq!(los["visible"], false, "the file, read ahead, under the layer's new name");
    assert!(losses(&s, mark).is_empty(), "{:?}", losses(&s, mark));
}

/// Each profile command run by the app has the part of the file under its line read on a thread of
/// its own before it runs on the window's thread, as Line Of Sight does (#4740): the wall only the
/// file has tops each profile, and no overview is said. Run there without that read, each reads the
/// overview the layer holds, and says so under its own name.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn profiles_run_by_the_app_read_the_file_along_their_lines() {
    let d = dir("4740-profiles");
    // The ground at 100 m and a wall 150 m high down columns 513 and 514 of 10 m cells, which the
    // layer's overview averages with the ground beside it.
    const W: u32 = 1025;
    const H: u32 = 1025;
    let z = (0..W * H).map(|i| if matches!(i % W, 513 | 514) { 150.0 } else { 100.0 }).collect();
    let gt = GeoTransform { origin_x: 500_000.0, origin_y: 5_450_000.0, pixel_width: 10.0, pixel_height: -10.0 };
    let r = Raster::new("dem", W, H, vec![z], gt, Crs::from_epsg(32631).unwrap(), None, ColorHint::Gray, "Float32").unwrap();
    let ll = |x: f64, y: f64| {
        let c = r.transformer().to_lonlat(rustgis_geom::Coord::new(x, y)).unwrap();
        json!([c.x, c.y])
    };
    let at = |col: u32| ll(500_005.0 + 10.0 * f64::from(col), 5_444_875.0);
    let path = d.join("dem.tif");
    rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    let route = d.join("route.geojson");
    let line = json!({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {},
        "geometry": {"type": "LineString", "coordinates": [at(100), at(900)]}}]});
    std::fs::write(&route, line.to_string()).unwrap();
    let _held = HeldWhole::at(1000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    s.run("layer.addData", &json!({"path": route.display().to_string(), "name": "route"})).unwrap();
    assert_eq!(raster(&s, "dem").preview_ok("test fixture").unwrap().overview, Some((W, H)), "the layer holds an overview");
    s.map_mut().layers.iter_mut().find(|l| l.name == "route").unwrap().selection = vec![0];
    let losses = |s: &Session, mark: u64| {
        s.notices_since(mark)
            .iter()
            .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedOverview))
            .map(|n| n.text.clone())
            .collect::<Vec<_>>()
    };
    // The wall's top in a profile, the first of those Profile Along Selected Lines answers.
    let top = |out: &Value| out.get(0).unwrap_or(out)["max"].as_f64().unwrap();
    let runs = [
        ("profile.create", "Create Profile", json!({"layer": "dem", "points": [at(100), at(900)], "samples": 2048})),
        ("profile.autoComplete", "Auto-complete Profile", json!({"layer": "dem", "points": [at(100), at(300)], "samples": 2048})),
        // Across a line running north-south up the wall: 2 km east-west over it.
        (
            "profile.crossSection",
            "Cross Section",
            json!({"layer": "dem", "points": [ll(505_140.0, 5_446_000.0), ll(505_140.0, 5_444_000.0)], "width": 2000, "samples": 2048}),
        ),
        ("profile.alongLine", "Profile Along a Line", json!({"layer": "dem", "lines": "route", "samples": 2048})),
        ("profile.alongSelected", "Profile Along Selected Lines", json!({"layer": "dem", "lines": "route", "samples": 2048})),
    ];
    // This is the window's thread, which doesn't wait for a file.
    s.statistics_need_read_ahead(true);
    for (command, name, p) in &runs {
        let mark = s.notice_mark();
        let read = crate::cmd::reads::read_ahead(&mut s, command, p).unwrap().run(&crate::analysis::control::Control::new()).unwrap();
        let out = crate::cmd::reads::read_land(&mut s, read).unwrap();
        assert!(top(&out) > 140.0, "{command}, read ahead: the file's wall tops it: {}", top(&out));
        assert_eq!(losses(&s, mark), Vec::<String>::new(), "{command}, read ahead");
        let mark = s.notice_mark();
        let out = s.run(command, p).unwrap();
        assert!(top(&out) < 140.0, "{command}, run here: {}", top(&out));
        let said = losses(&s, mark);
        let why = ", as the app's window doesn't wait for its file";
        assert!(
            said.len() == 1 && said[0].starts_with(&format!("{name}: dem read at the ")) && said[0].contains(why),
            "{command}: {said:?}"
        );
    }
}

/// Mensuration on a layer read in place reads its file before the command, off the app's window
/// thread (#5183), with the command line's answers; a volume is worked out there too, and one whose
/// raster or body changed meanwhile is refused rather than worked out again on the window.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_measurement_read_ahead_reads_the_file_and_works_its_volume_out() {
    let d = dir("5183measure");
    const W: u32 = 1025;
    // A wall two cells wide, which the overview flattens.
    let z = (0..W * W).map(|i| if matches!(i % W, 513 | 514) { 150.0 } else { 100.0 }).collect();
    let gt = GeoTransform { origin_x: 500_000.0, origin_y: 5_450_000.0, pixel_width: 10.0, pixel_height: -10.0 };
    let r = Raster::new("dem", W, W, vec![z], gt, Crs::from_epsg(32631).unwrap(), None, ColorHint::Gray, "Float32").unwrap();
    let ll = |col: u32, row: u32| {
        let at = rustgis_geom::Coord::new(500_005.0 + 10.0 * f64::from(col), 5_449_995.0 - 10.0 * f64::from(row));
        let c = r.transformer().to_lonlat(at).unwrap();
        json!([c.x, c.y])
    };
    let path = d.join("dem.tif");
    rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    let _held = HeldWhole::at(1000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    assert_eq!(raster(&s, "dem").preview_ok("test fixture").unwrap().overview, Some((W, W)));
    let runs = [
        json!({"layer": "dem", "kind": "distance", "points": [ll(400, 512), ll(600, 512)]}),
        json!({"layer": "dem", "kind": "height", "points": [ll(400, 512), ll(513, 512)]}),
        json!({"layer": "dem", "kind": "volume", "points": [ll(400, 400), ll(600, 400), ll(600, 600), ll(400, 600)], "base": 100}),
    ];
    // Read here, off any window's thread.
    let here: Vec<Value> = runs.iter().map(|p| s.run("raster.measure", p).unwrap()).collect();
    s.statistics_need_read_ahead(true);
    let control = crate::analysis::control::Control::new;
    for (p, here) in runs.iter().zip(&here) {
        let mark = s.notice_mark();
        let ahead = crate::cmd::reads::read_ahead(&mut s, "raster.measure", p).unwrap();
        assert!(ahead.reads() && ahead.name == "Mensuration Tools", "{p}");
        let read = ahead.run(&control()).unwrap();
        assert_eq!(&crate::cmd::reads::read_land(&mut s, read).unwrap(), here);
        assert!(s.notices_since(mark).is_empty(), "{p}: {:?}", s.notices_since(mark));
        // A script's line on the window's thread doesn't wait for the file, and says so.
        s.run("raster.measure", p).unwrap();
        let said = s.notices_since(mark);
        assert!(said.iter().any(|n| n.text.contains("doesn't wait for its file")), "{p}: {said:?}");
    }
    let volume = &runs[2];
    let made = s.measurements.len();
    let read = crate::cmd::reads::read_ahead(&mut s, "raster.measure", volume).unwrap().run(&control()).unwrap();
    s.map_mut().body = "moon".into();
    let refused = crate::cmd::reads::read_land(&mut s, read).unwrap_err();
    assert!(refused.contains("measure it again"), "{refused}");
    s.map_mut().body = "earth".into();
    let stopped = control();
    let ahead = crate::cmd::reads::read_ahead(&mut s, "raster.measure", volume).unwrap();
    stopped.cancel();
    assert!(ahead.run(&stopped).is_err(), "Cancel stops it");
    assert_eq!(s.measurements.len(), made);

    // Heights read in one unit aren't taken once the layer is in another: they are read again.
    let scaled = d.join("scaled.tif");
    std::fs::copy(&path, &scaled).unwrap();
    let sidecar = r#"<PAMDataset><PAMRasterBand band="1"><Scale>0.1</Scale></PAMRasterBand></PAMDataset>"#;
    std::fs::write(d.join("scaled.tif.aux.xml"), sidecar).unwrap();
    s.statistics_need_read_ahead(false);
    s.run("layer.addData", &json!({"path": scaled.display().to_string()})).unwrap();
    let height = json!({"layer": "scaled", "kind": "height", "points": [ll(400, 512), ll(513, 512)]});
    let physical = s.run("raster.measure", &height).unwrap();
    let read = crate::cmd::reads::read_ahead(&mut s, "raster.measure", &height).unwrap();
    assert!(read.reads());
    let read = read.run(&control()).unwrap();
    assert_eq!(s.run("raster.scaled", &json!({"layer": "scaled", "scaled": false})).unwrap()["changed"], json!(true));
    let landed = crate::cmd::reads::read_land(&mut s, read).unwrap();
    assert_eq!(landed, s.run("raster.measure", &height).unwrap());
    assert_ne!(landed, physical);
}

/// `profile.alongLine` and `profile.alongSelected` pin the lines resolved when background
/// read-ahead is prepared (#5854), so changing or clearing the map selection, editing a selected
/// line's geometry, or running over more than 50 selected lines (including an unplaced line past
/// the cap) still profiles the original lines with no overview fallback.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_profile_along_lines_keeps_its_selection_when_the_map_selection_changes_during_read_ahead() {
    let d = dir("5854");
    const W: u32 = 1025;
    const H: u32 = 1025;
    let z = (0..W * H).map(|i| if matches!(i % W, 513 | 514) { 150.0 } else { 100.0 }).collect();
    let gt = GeoTransform { origin_x: 500_000.0, origin_y: 5_450_000.0, pixel_width: 10.0, pixel_height: -10.0 };
    let r = Raster::new("dem", W, H, vec![z], gt, Crs::from_epsg(32631).unwrap(), None, ColorHint::Gray, "Float32").unwrap();
    let ll = |x: f64, y: f64| {
        let c = r.transformer().to_lonlat(rustgis_geom::Coord::new(x, y)).unwrap();
        json!([c.x, c.y])
    };
    let at = |col: u32| ll(500_005.0 + 10.0 * f64::from(col), 5_444_875.0);
    let path = d.join("dem.tif");
    rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    let wall_line = json!({"type": "LineString", "coordinates": [at(400), at(600)]});
    let flat_line = json!({"type": "LineString", "coordinates": [at(50), at(250)]});
    let route = d.join("route.geojson");
    let fc = json!({
        "type": "FeatureCollection",
        "features": [
            {"type": "Feature", "properties": {}, "geometry": wall_line},
            {"type": "Feature", "properties": {}, "geometry": flat_line},
        ]
    });
    std::fs::write(&route, fc.to_string()).unwrap();

    let _held = HeldWhole::at(1000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    s.run("layer.addData", &json!({"path": route.display().to_string(), "name": "route"})).unwrap();
    assert_eq!(raster(&s, "dem").preview_ok("test fixture").unwrap().overview, Some((W, H)));
    let losses = |s: &Session, mark: u64| {
        s.notices_since(mark)
            .iter()
            .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedOverview))
            .map(|n| n.text.clone())
            .collect::<Vec<_>>()
    };
    let top = |out: &Value| out.get(0).unwrap_or(out)["max"].as_f64().unwrap();
    let set_sel = |s: &mut Session, name: &str, sel: Vec<usize>| {
        s.map_mut().layers.iter_mut().find(|l| l.name == name).unwrap().selection = sel;
    };
    s.statistics_need_read_ahead(true);

    // Case 1 & 2: disjoint selection change and cleared selection for both commands.
    for command in ["profile.alongLine", "profile.alongSelected"] {
        let p = json!({"layer": "dem", "lines": "route", "samples": 2048});
        for new_sel in [vec![1], Vec::new()] {
            set_sel(&mut s, "route", vec![0]);
            let mark = s.notice_mark();
            let ahead = crate::cmd::reads::read_ahead(&mut s, command, &p).unwrap();
            set_sel(&mut s, "route", new_sel.clone());
            let read = ahead.run(&crate::analysis::control::Control::new()).unwrap();
            let out = crate::cmd::reads::read_land(&mut s, read).unwrap();
            assert!(top(&out) > 140.0, "{command} new_sel={new_sel:?}: expected pinned wall row, got {}", top(&out));
            assert_eq!(losses(&s, mark), Vec::<String>::new(), "{command} new_sel={new_sel:?}");
        }
    }

    // Case 3: explicit row: 0 with selection changed to [1].
    {
        let p = json!({"layer": "dem", "lines": "route", "row": 0, "samples": 2048});
        set_sel(&mut s, "route", vec![0]);
        let mark = s.notice_mark();
        let ahead = crate::cmd::reads::read_ahead(&mut s, "profile.alongLine", &p).unwrap();
        set_sel(&mut s, "route", vec![1]);
        let read = ahead.run(&crate::analysis::control::Control::new()).unwrap();
        let out = crate::cmd::reads::read_land(&mut s, read).unwrap();
        assert!(top(&out) > 140.0, "explicit row: expected pinned wall row, got {}", top(&out));
        assert_eq!(losses(&s, mark), Vec::<String>::new(), "explicit row");
    }

    // Case 4: row 0 geometry edited while read is in flight.
    {
        let p = json!({"layer": "dem", "lines": "route", "samples": 2048});
        set_sel(&mut s, "route", vec![0]);
        let mark = s.notice_mark();
        let ahead = crate::cmd::reads::read_ahead(&mut s, "profile.alongLine", &p).unwrap();
        let flat_geom = rustgis_data::Geometry::Line(vec![vec![
            r.transformer().to_lonlat(rustgis_geom::Coord::new(500_005.0 + 10.0 * 50.0, 5_444_875.0)).unwrap(),
            r.transformer().to_lonlat(rustgis_geom::Coord::new(500_005.0 + 10.0 * 250.0, 5_444_875.0)).unwrap(),
        ]]);
        let l = s.map_mut().layers.iter_mut().find(|l| l.name == "route").unwrap();
        let mut drops = rustgis_data::ZmDrops::default();
        l.dataset.features.set_geometry(0, Some(flat_geom), &mut drops);
        let read = ahead.run(&crate::analysis::control::Control::new()).unwrap();
        let out = crate::cmd::reads::read_land(&mut s, read).unwrap();
        assert!(top(&out) > 140.0, "edited geometry: expected pinned wall row, got {}", top(&out));
        assert_eq!(losses(&s, mark), Vec::<String>::new(), "edited geometry");
    }

    // Case 5: profile.alongSelected with 51 selected lines, selection changed to [1] before landing.
    {
        let mut features = Vec::with_capacity(51);
        for i in 0..51u32 {
            let geom = if i == 0 {
                wall_line.clone()
            } else {
                let y = 5_444_000.0 + f64::from(i) * 20.0;
                json!({"type": "LineString", "coordinates": [ll(500_500.0, y), ll(502_500.0, y)]})
            };
            features.push(json!({"type": "Feature", "properties": {}, "geometry": geom}));
        }
        let many = d.join("many.geojson");
        std::fs::write(&many, json!({"type": "FeatureCollection", "features": features}).to_string()).unwrap();
        s.run("layer.addData", &json!({"path": many.display().to_string(), "name": "many"})).unwrap();
        set_sel(&mut s, "many", (0..51).collect());
        let p = json!({"layer": "dem", "lines": "many", "samples": 2048});
        let mark = s.notice_mark();
        let ahead = crate::cmd::reads::read_ahead(&mut s, "profile.alongSelected", &p).unwrap();
        set_sel(&mut s, "many", vec![1]);
        let read = ahead.run(&crate::analysis::control::Control::new()).unwrap();
        let out = crate::cmd::reads::read_land(&mut s, read).unwrap();
        assert_eq!(out.as_array().map(Vec::len), Some(50));
        assert!(top(&out) > 140.0, "51 lines: expected pinned wall row, got {}", top(&out));
        assert_eq!(losses(&s, mark), Vec::<String>::new(), "51 lines");
        assert!(
            s.notices_since(mark).iter().any(|n| {
                n.loss() == Some(rustgis_data::loss::LossCode::DroppedOverLimit)
                    && n.text == "Profile Along Selected Lines: the first 50 of the 51 lines are profiled"
            }),
            "missing 50-of-51 loss notice: {:?}",
            s.notices_since(mark).iter().map(|n| (n.loss(), &n.text)).collect::<Vec<_>>()
        );
    }

    // Case 6: profile.alongSelected with 50 usable lines + 1 unplaced line at index 50.
    {
        let mut ds = rustgis_data::Dataset::new("unplaced_many", rustgis_data::GeometryType::Polyline, vec![]);
        let ll_coord = |x: f64, y: f64| r.transformer().to_lonlat(rustgis_geom::Coord::new(x, y)).unwrap();
        for i in 0..50u32 {
            let geom = if i == 0 {
                rustgis_data::Geometry::Line(vec![vec![ll_coord(504_005.0, 5_444_875.0), ll_coord(506_005.0, 5_444_875.0)]])
            } else {
                let y = 5_444_000.0 + f64::from(i) * 20.0;
                rustgis_data::Geometry::Line(vec![vec![ll_coord(500_500.0, y), ll_coord(502_500.0, y)]])
            };
            ds.push(Some(geom), vec![]);
        }
        let robinson = Crs::parse("+proj=robin +lon_0=0 +x_0=0 +y_0=0 +datum=WGS84 +units=m +no_defs").unwrap();
        ds.hold_in(robinson).unwrap();
        ds.push(
            Some(rustgis_data::Geometry::Line(vec![vec![
                rustgis_geom::Coord::new(1_000_000.0, 5_000_000.0),
                rustgis_geom::Coord::new(1e12, 1e12),
            ]])),
            vec![],
        );
        s.map_mut().add_dataset(ds);
        set_sel(&mut s, "unplaced_many", (0..51).collect());
        let p = json!({"layer": "dem", "lines": "unplaced_many", "samples": 2048});
        let mark = s.notice_mark();
        let ahead = crate::cmd::reads::read_ahead(&mut s, "profile.alongSelected", &p).unwrap();
        set_sel(&mut s, "unplaced_many", vec![1]);
        let read = ahead.run(&crate::analysis::control::Control::new()).unwrap();
        let out = crate::cmd::reads::read_land(&mut s, read).unwrap();
        assert_eq!(out.as_array().map(Vec::len), Some(50));
        assert!(top(&out) > 140.0, "unplaced tail: expected pinned wall row, got {}", top(&out));
        assert_eq!(losses(&s, mark), Vec::<String>::new(), "unplaced tail");
        assert!(
            s.notices_since(mark).iter().all(|n| n.loss() != Some(rustgis_data::loss::LossCode::DroppedOverLimit)),
            "unexpected over-limit notice for 50 usable lines: {:?}",
            s.notices_since(mark).iter().map(|n| (n.loss(), &n.text)).collect::<Vec<_>>()
        );
        assert!(
            s.notices_since(mark).iter().any(|n| {
                n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalculationResult)
                    && n.text.contains("1 line(s) have a place that can't be given in longitude/latitude, so they get no profile")
            }),
            "missing unplaced line notice: {:?}",
            s.notices_since(mark).iter().map(|n| (n.loss(), &n.text)).collect::<Vec<_>>()
        );
    }
}

/// `raster.measure` on a layer read in place reads the file under its points, as Line Of Sight does
/// (#4740): a distance, a height and a volume give what the same raster held whole gives, with
/// nothing said. On the app's window thread, which doesn't wait for a file, each reads the overview
/// and says so, with its size and the raster's.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn measuring_a_layer_read_in_place_reads_the_file_or_says_it_read_the_overview() {
    let d = dir("4740");
    // The ground at 100 m and a wall 150 m high down columns 513 and 514 of 10 m cells, which the
    // layer's overview averages with the ground beside it.
    const W: u32 = 1025;
    const H: u32 = 1025;
    let z = (0..W * H).map(|i| if matches!(i % W, 513 | 514) { 150.0 } else { 100.0 }).collect();
    let gt = GeoTransform { origin_x: 500_000.0, origin_y: 5_450_000.0, pixel_width: 10.0, pixel_height: -10.0 };
    let r = Raster::new("dem", W, H, vec![z], gt, Crs::from_epsg(32631).unwrap(), None, ColorHint::Gray, "Float32").unwrap();
    let ll = |x: f64, y: f64| {
        let c = r.transformer().to_lonlat(rustgis_geom::Coord::new(x, y)).unwrap();
        json!([c.x, c.y])
    };
    let at = |col: u32| ll(500_005.0 + 10.0 * f64::from(col), 5_444_875.0);
    let path = d.join("dem.tif");
    rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    let measures = [
        json!({"layer": "dem", "kind": "distance", "points": [at(400), at(600)]}),
        json!({"layer": "dem", "kind": "height", "points": [at(400), at(513)]}),
        json!({"layer": "dem", "kind": "volume", "base": 100, "points": [
            ll(505_100.0, 5_445_000.0), ll(505_200.0, 5_445_000.0), ll(505_200.0, 5_444_900.0), ll(505_100.0, 5_444_900.0)]}),
    ];
    let open = || {
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        s
    };
    // The same ground held whole.
    let whole: Vec<_> = {
        let _held = HeldWhole::at(100_000_000);
        let mut s = open();
        assert!(!raster(&s, "dem").tiled);
        measures.iter().map(|m| s.run("raster.measure", m).unwrap()).collect()
    };
    assert_eq!(whole[1]["metres"], 50.0, "the wall is 50 m above the ground: {}", whole[1]);
    let _held = HeldWhole::at(1000);
    let mut s = open();
    assert!(raster(&s, "dem").tiled);
    let held = raster(&s, "dem").preview_ok("test fixture").cloned().unwrap();
    assert_eq!(held.overview, Some((W, H)));
    let losses = |s: &Session, mark: u64| {
        s.notices_since(mark)
            .iter()
            .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedOverview))
            .map(|n| n.text.clone())
            .collect::<Vec<_>>()
    };
    // Read from the file: what the whole raster gives, and nothing said.
    let mark = s.notice_mark();
    for (m, want) in measures.iter().zip(&whole) {
        let got = s.run("raster.measure", m).unwrap();
        assert_eq!(&got, want, "{}", m["kind"]);
    }
    assert!(losses(&s, mark).is_empty(), "{:?}", losses(&s, mark));
    // On the window's thread: the overview, said once for each, with its size and the raster's.
    s.statistics_need_read_ahead(true);
    let mark = s.notice_mark();
    let height = s.run("raster.measure", &measures[1]).unwrap();
    assert!(height["metres"].as_f64().unwrap() < 50.0, "the overview averages the wall down: {height}");
    s.run("raster.measure", &measures[0]).unwrap();
    s.run("raster.measure", &measures[2]).unwrap();
    let said = losses(&s, mark);
    let size = format!("{} × {} overview the layer holds, not its {W} × {H} raster", held.width, held.height);
    assert_eq!(said.len(), 3, "{said:?}");
    assert!(said.iter().all(|t| t.starts_with("raster.measure: dem read at the ") && t.contains(&size)), "{said:?}");
}

/// A volume on a geographic layer read in place measures its cells at the latitude of the whole
/// raster, as the same raster held whole does, not at the middle of the part read (#4740): a raster
/// from 0° to 60° read for a polygon near 59° gives the volume of the raster held whole. A call that
/// is refused for its points reads nothing and says nothing of an overview.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_geographic_volume_read_in_place_measures_its_cells_as_the_whole_raster_does() {
    let d = dir("4740-geographic");
    const W: u32 = 1025;
    const H: u32 = 1025;
    let z = (0..W * H).map(|i| if matches!(i % W, 513 | 514) { 150.0 } else { 100.0 }).collect();
    let gt = GeoTransform { origin_x: 0.0, origin_y: 60.0, pixel_width: 10.0 / f64::from(W), pixel_height: -60.0 / f64::from(H) };
    let r = Raster::new("dem", W, H, vec![z], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let path = d.join("dem.tif");
    rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    let volume = json!({"layer": "dem", "kind": "volume", "base": 100, "points": [[4.97, 58.5], [5.07, 58.5], [5.07, 59.5], [4.97, 59.5]]});
    let volume_auto_base = json!({"layer": "dem", "kind": "volume", "points": [[4.97, 58.5], [5.07, 58.5], [5.07, 59.5], [4.97, 59.5]]});
    let open = || {
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        s
    };
    let (whole, whole_auto) = {
        let _held = HeldWhole::at(100_000_000);
        let mut s = open();
        assert!(!raster(&s, "dem").tiled);
        (s.run("raster.measure", &volume).unwrap(), s.run("raster.measure", &volume_auto_base).unwrap())
    };
    assert!(whole["cubicMetresAbove"].as_f64().unwrap() > 0.0, "{whole}");
    let _held = HeldWhole::at(1000);
    let mut s = open();
    assert!(raster(&s, "dem").tiled);
    let overview_count = |s: &Session, mark: u64| {
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedOverview)).count()
    };
    let mark = s.notice_mark();
    let got = s.run("raster.measure", &volume).unwrap();
    let got_auto = s.run("raster.measure", &volume_auto_base).unwrap();
    assert_eq!(got["cubicMetresAbove"], whole["cubicMetresAbove"], "read in place: {got}, held whole: {whole}");
    assert_eq!(got_auto, whole_auto, "two-pass default base read in place: {got_auto}, held whole: {whole_auto}");
    assert_eq!(overview_count(&s, mark), 0, "in-place geographic volume read says nothing of an overview");
    // Refused for its points: nothing is read, so nothing is said of an overview.
    s.statistics_need_read_ahead(true);
    let mark_refused = s.notice_mark();
    for bad in [
        json!({"layer": "dem", "kind": "volume", "points": [[5.0, 59.0], [5.1, 59.0]]}),
        json!({"layer": "dem", "kind": "distance", "points": [[5.0, 59.0]]}),
        json!({"layer": "dem", "kind": "height", "points": [[5.0, 59.0]]}),
    ] {
        assert!(s.run("raster.measure", &bad).is_err(), "{bad}");
    }
    assert_eq!(overview_count(&s, mark_refused), 0, "a refused call says nothing of an overview");
}

/// Cancelling a `raster.measure` volume stops during its cell scan and records no measurement
/// (#4740).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn volume_measurement_stops_when_cancelled() {
    let d = dir("4740-cancel");
    const W: u32 = 64;
    const H: u32 = 64;
    let z = vec![120.0_f32; (W * H) as usize];
    let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 10.0 / f64::from(W), pixel_height: -10.0 / f64::from(H) };
    let r = Raster::new("dem", W, H, vec![z], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let path = d.join("dem.tif");
    rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    let _held = HeldWhole::at(100_000_000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    assert!(!raster(&s, "dem").tiled);
    let before = s.run("raster.measurements", &Value::Null).unwrap().as_array().unwrap().len();
    let volume = json!({"layer": "dem", "kind": "volume", "points": [[1.0, 1.0], [9.0, 1.0], [9.0, 9.0], [1.0, 9.0]]});
    let control = rustgis_analysis::control::Control::cancelled_once_started();
    let err = rustgis_analysis::run_under("raster.measure", &control, || s.run("raster.measure", &volume)).unwrap_err();
    assert!(err.to_lowercase().contains("cancel"), "expected cancellation error, got: {err}");
    assert!(control.looked() > 0, "volume scan must look at Cancel");
    let after = s.run("raster.measurements", &Value::Null).unwrap().as_array().unwrap().len();
    assert_eq!(after, before, "cancelled volume measurement must not record a result");
}

/// Edit Pixels on a layer read in place is refused (#4928): it would make the edit on the overview
/// the layer holds and replace the layer with it, a smaller raster that no longer says it is an
/// overview. The layer is left as it was, and the same edit on a layer held whole is made.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn editing_pixels_of_a_layer_read_in_place_is_refused_and_leaves_it_as_it_was() {
    let d = dir("4928");
    const W: u32 = 1025;
    const H: u32 = 1025;
    let z = (0..W * H).map(|i| 100.0 + (i % W) as f32 * 0.05).collect();
    let gt = GeoTransform { origin_x: 500_000.0, origin_y: 5_450_000.0, pixel_width: 10.0, pixel_height: -10.0 };
    let r = Raster::new("dem", W, H, vec![z], gt, Crs::from_epsg(32631).unwrap(), None, ColorHint::Gray, "Float32").unwrap();
    let ll = |x: f64, y: f64| {
        let c = r.transformer().to_lonlat(rustgis_geom::Coord::new(x, y)).unwrap();
        json!([c.x, c.y])
    };
    let path = d.join("dem.tif");
    rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    let edit = json!({"layer": "dem", "value": 0, "polygon": [
        ll(505_100.0, 5_445_000.0), ll(505_200.0, 5_445_000.0), ll(505_200.0, 5_444_900.0), ll(505_100.0, 5_444_900.0)]});
    let open = || {
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        s
    };
    // Held whole: the edit is made.
    {
        let _held = HeldWhole::at(100_000_000);
        let mut s = open();
        assert_eq!(s.run("raster.editPixels", &edit).unwrap()["pixels"], 100);
        let held = raster(&s, "dem").preview_ok("test fixture").cloned().unwrap();
        assert_eq!((held.width, held.height, held.overview), (W, H, None));
    }
    // Read in place: refused, naming the layer, the overview and the raster, and how to go on.
    let _held = HeldWhole::at(1000);
    let mut s = open();
    let before = raster(&s, "dem").preview_ok("test fixture").cloned().unwrap();
    assert_eq!((before.width, before.overview), (513, Some((W, H))));
    let mark = s.notice_mark();
    let err = s.run("raster.editPixels", &edit).unwrap_err();
    assert!(
        err.contains("dem")
            && err.contains("read in place")
            && err.contains("513 × 513 overview")
            && err.contains("1025 × 1025")
            && err.contains("raster.process"),
        "{err}"
    );
    let after = raster(&s, "dem").preview_ok("test fixture").cloned().unwrap();
    assert_eq!((after.width, after.height, after.overview), (513, 513, Some((W, H))), "the layer is as it was");
    // The refusal is all that is recorded: no loss notice, and nothing about an edit made.
    assert!(
        s.notices_since(mark).iter().all(|n| n.text == err && n.loss().is_none()),
        "{:?}",
        s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>()
    );
}

/// A raster read in place that goes all the way round from 0° to 360°: a line in western
/// longitudes, or across 180°, has the part of its file under it read, where its columns are; one
/// across 0°, the grid's own edge, reads the overview the layer holds, and says so (#4597).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn lines_on_a_raster_from_0_to_360_read_the_file_away_from_its_own_edge() {
    let d = dir("4597-0-360");
    const W: u32 = 2049;
    const H: u32 = 1025;
    let z = (0..W * H).map(|i| (i % W) as f32).collect();
    let gt = GeoTransform { origin_x: 0.0, origin_y: 90.0, pixel_width: 360.0 / f64::from(W), pixel_height: -180.0 / f64::from(H) };
    let r = Raster::new("globe", W, H, vec![z], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let path = d.join("globe.tif");
    rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    let _held = HeldWhole::at(1000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    assert!(raster(&s, "globe").tiled);
    // Where each line starts and ends, and whether it reaches the grid's edge at 0°.
    for (from, to, edge) in [(-100.0, -90.0, false), (175.0, 185.0, false), (20.0, 30.0, false), (-5.0, 5.0, true), (5.0, -5.0, true)] {
        let mark = s.notice_mark();
        let p = s.run("profile.create", &json!({"layer": "globe", "points": [[from, 0.0], [to, 0.0]], "samples": 50})).unwrap();
        let heights: Vec<f64> = p["samples"].as_array().unwrap().iter().filter_map(|x| x["elevation"].as_f64()).collect();
        assert!(heights.len() >= 50, "{from}° to {to}°: ground at every point: {p}");
        if !edge {
            // The height is the column, counted from its centre.
            let first = f64::rem_euclid(from, 360.0) / 360.0 * f64::from(W) - 0.5;
            assert!((heights[0] - first).abs() < 0.01, "{from}° to {to}°: {} at column {first}", heights[0]);
        }
        let los = s.run("analysis.lineOfSight", &json!({"layer": "globe", "from": [from, 0.0], "to": [to, 0.0]})).unwrap();
        assert!(los["profile"].as_array().unwrap().iter().all(|r| r["elevation"].is_number()), "{from}° to {to}°: {los}");
        let said: Vec<String> = s
            .notices_since(mark)
            .iter()
            .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedOverview))
            .map(|n| n.text.clone())
            .collect();
        assert_eq!(said.len(), if edge { 2 } else { 0 }, "{from}° to {to}°: {said:?}");
        assert!(said.iter().all(|n| n.contains("lies at or past the raster's edge")), "{said:?}");
    }
    // Lines profiled together are read together: where the box of them all goes across the edge, as
    // these lines' does though neither of them reaches it, the overview is read, and the notice says
    // why.
    s.run("layer.template", &json!({"template": "lines", "name": "Trails"})).unwrap();
    for (from, to) in [(20.0, 30.0), (-100.0, -90.0)] {
        let line = json!({"type": "LineString", "coordinates": [[from, 0.0], [to, 0.0]]});
        s.run("edit.addFeature", &json!({"layer": "Trails", "geometry": line})).unwrap();
    }
    s.run("select.all", &json!({"layer": "Trails"})).unwrap();
    let mark = s.notice_mark();
    let out = s.run("profile.alongSelected", &json!({"layer": "globe", "lines": "Trails"})).unwrap();
    assert_eq!(out.as_array().map(Vec::len), Some(2));
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.len() == 1 && said[0].contains("the part of its file holding them all would go across"), "{said:?}");
}

/// A profile and a line of sight past the 180° edge of a raster read in place that goes all the
/// way round read the overview the layer holds, which reads across that seam, not a part of its file,
/// which stops at its edge, and say so (#4597): every point of the profile has ground under it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn lines_round_past_a_whole_turns_edge_read_the_layers_raster() {
    let d = dir("4597-seam");
    const W: u32 = 2049;
    const H: u32 = 1025;
    let z = (0..W * H).map(|i| (i % W) as f32).collect();
    let gt = GeoTransform { origin_x: -180.0, origin_y: 90.0, pixel_width: 360.0 / f64::from(W), pixel_height: -180.0 / f64::from(H) };
    let r = Raster::new("globe", W, H, vec![z], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let path = d.join("globe.tif");
    rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    let _held = HeldWhole::at(1000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    assert!(raster(&s, "globe").tiled);
    assert!(raster(&s, "globe").preview_ok("test fixture").unwrap().overview.is_some(), "the layer holds an overview");
    let overview = |s: &Session, mark: u64| -> Vec<String> {
        s.notices_since(mark)
            .iter()
            .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedOverview))
            .map(|n| n.text.clone())
            .collect()
    };
    let mark = s.notice_mark();
    // Past 180°, and across it the short way from 179.5° to -179.5°, whose box (-179.5° to 179.5°)
    // would leave out the very columns the line reads.
    for points in [json!([[179.0, 0.0], [181.0, 0.0]]), json!([[179.5, 0.0], [-179.5, 0.0]])] {
        let p = s.run("profile.create", &json!({"layer": "globe", "points": points, "samples": 50})).unwrap();
        let samples = p["samples"].as_array().unwrap();
        assert!(samples.iter().all(|x| x["elevation"].is_number()), "{points}: ground at 180°: {samples:?}");
    }
    let los = s.run("analysis.lineOfSight", &json!({"layer": "globe", "from": [179.5, 0.0], "to": [-179.5, 0.0]})).unwrap();
    assert!(los["profile"].as_array().unwrap().iter().all(|r| r["elevation"].is_number()), "{los}");
    s.run("analysis.lineOfSight", &json!({"layer": "globe", "from": [179.0, 0.0], "to": [181.0, 0.0]})).unwrap();
    let said = overview(&s, mark);
    assert_eq!(said.len(), 4, "{said:?}");
    assert!(said.iter().all(|n| n.contains("crosses 180° or lies at or past the raster's edge")), "{said:?}");
    // On the raster's edge, or inside it less than half a cell from it: the ground there lies between
    // the last column's centre and the first's (1), which the raster held reads, not the last column's.
    for (lon, seam) in [(180.0, true), (-180.0, true), (179.99, true), (-179.99, true), (178.0, false), (-178.0, false)] {
        let mark = s.notice_mark();
        let p = s.run("profile.create", &json!({"layer": "globe", "points": [[lon, 0.0], [lon, 5.0]], "samples": 5})).unwrap();
        let z = p["samples"][0]["elevation"].as_f64().unwrap();
        let between = (500.0..1500.0).contains(&z);
        assert_eq!((between, overview(&s, mark).len()), (seam, usize::from(seam)), "at {lon}°: {z}");
    }
    // A file that isn't there now: the raster the layer holds, as before its file was read, said.
    std::fs::remove_file(&path).unwrap();
    let mark = s.notice_mark();
    let p = s.run("profile.create", &json!({"layer": "globe", "points": [[10.0, 0.0], [20.0, 0.0]], "samples": 50})).unwrap();
    assert!(p["samples"].as_array().unwrap().iter().all(|x| x["elevation"].is_number()));
    let said = overview(&s, mark);
    assert!(said.len() == 1 && said[0].contains("as its file isn't there now"), "{said:?}");
}

/// A line past 180° on a world Web Mercator raster read in place reads the part of its file a turn
/// round, where the raster has the place; one across 180°, or on from it, reads the overview the
/// layer holds, whose columns go on there, and says so (#4593). Up to 180° itself the file is read,
/// as before.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn lines_past_180_on_a_web_mercator_raster_read_the_place_a_turn_round() {
    let d = dir("4593");
    const N: u32 = 1025;
    // Its edges to the centimetre, as files often give them: 3 mm short of 180°.
    let half = 20_037_508.34;
    let cell = 2.0 * half / f64::from(N);
    // The height is the column.
    let z = (0..N * N).map(|i| (i % N) as f32).collect();
    let gt = GeoTransform { origin_x: -half, origin_y: half, pixel_width: cell, pixel_height: -cell };
    let r = Raster::new("merc", N, N, vec![z], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
    let path = d.join("merc.tif");
    rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    let _held = HeldWhole::at(1000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    assert!(raster(&s, "merc").tiled);
    // The column a longitude is at, counted from its centre, and at 180° the last one's, as the
    // raster read whole gives it.
    let column = |lon: f64| ((rustgis_geom::fold_lon(lon) + 180.0) / 360.0 * f64::from(N) - 0.5).clamp(0.0, f64::from(N - 1));
    for (from, to, across) in
        [(190.0, 195.0, false), (-170.0, -165.0, false), (170.0, 180.0, false), (180.0, 185.0, true), (179.0, 181.0, true)]
    {
        let mark = s.notice_mark();
        let p = s.run("profile.create", &json!({"layer": "merc", "points": [[from, 0.0], [to, 0.0]], "samples": 51})).unwrap();
        let z: Vec<Option<f64>> = p["samples"].as_array().unwrap().iter().map(|x| x["elevation"].as_f64()).collect();
        assert!(z.iter().all(Option::is_some), "{from}° to {to}°: ground at every point: {z:?}");
        // At its ends and, but for one across 180°, halfway: to half a cell of the overview, two
        // columns wide, where that is read.
        let off = if across { 1.0 } else { 0.01 };
        for (at, lon) in [(0, from), (25, f64::midpoint(from, to)), (50, to)] {
            if lon != 180.0 || at != 25 {
                let (read, at) = (z[at].unwrap(), column(if lon == 180.0 { 179.999_999 } else { lon }));
                assert!((read - at).abs() <= off, "{from}° to {to}°, at {lon}°: {read}, column {at}");
            }
        }
        let los = s.run("analysis.lineOfSight", &json!({"layer": "merc", "from": [from, 0.0], "to": [to, 0.0]})).unwrap();
        assert!(los["profile"].as_array().unwrap().iter().all(|r| r["elevation"].is_number()), "{from}° to {to}°: {los}");
        let said: Vec<_> = s.notices_since(mark).iter().map(|n| (n.loss(), n.text.clone())).collect();
        assert_eq!(said.len(), if across { 2 } else { 0 }, "{from}° to {to}°: {said:?}");
        // The observer stands on the ground the profile starts on.
        assert_eq!(los["profile"][0]["elevation"].as_f64().map(f64::round), z[0].map(f64::round), "{from}° to {to}°");
        let overview = Some(rustgis_data::loss::LossCode::ApproximatedOverview);
        assert!(said.iter().all(|(code, n)| *code == overview && n.contains("the line crosses 180°")), "{said:?}");
    }
}

/// A grid of more than a turn, -180° to 190°, read in place: a line from 185° to 195° reads the
/// grid's own columns as far as they go, as the whole raster is read, not a part of the file a turn
/// west holding it all (#4593).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_line_partly_on_a_grid_of_more_than_a_turn_reads_its_own_columns() {
    let d = dir("4593-wide");
    const N: u32 = 1480;
    // Quarter-degree cells: 1 past 180°, 0 elsewhere.
    let z: Vec<f32> = (0..N * N).map(|i| if i % N >= 1440 { 1.0 } else { 0.0 }).collect();
    let cell = std::f64::consts::PI * rustgis_geom::MERCATOR_R / 720.0;
    let gt = GeoTransform { origin_x: -720.0 * cell, origin_y: 720.0 * cell, pixel_width: cell, pixel_height: -cell };
    let r = Raster::new("wide", N, N, vec![z], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
    let path = d.join("wide.tif");
    rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    let _held = HeldWhole::at(1000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    assert!(raster(&s, "wide").tiled);
    let p = s.run("profile.create", &json!({"layer": "wide", "points": [[185.0, 0.0], [195.0, 0.0]], "samples": 11})).unwrap();
    let z: Vec<Option<f64>> = p["samples"].as_array().unwrap().iter().map(|x| x["elevation"].as_f64()).collect();
    // 186° to 189° on its own columns; 191° to 195° only a turn west.
    assert!(z[1..5].iter().all(|z| *z == Some(1.0)) && z[6..].iter().all(|z| *z == Some(0.0)), "{z:?}");
}

/// A world grid in longitude/latitude whose last column repeats its first (cells centred on -180°
/// and on 180°), read in place: a line from 180° to 185° reads the part of its file a turn west, not
/// the overview the layer holds, four times coarser here, though its first point is on that last
/// column too (#4593).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_line_from_180_on_a_grid_that_repeats_its_first_column_reads_its_file() {
    let d = dir("4593-node");
    const W: u32 = 5761;
    const H: u32 = 1601;
    // Cells of 1/16°, each with its column's number for a height, the last with the first's.
    let z: Vec<f32> = (0..W * H).map(|i| (i % W % (W - 1)) as f32).collect();
    let gt = GeoTransform { origin_x: -180.03125, origin_y: 50.03125, pixel_width: 0.0625, pixel_height: -0.0625 };
    let r = Raster::new("node", W, H, vec![z], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let path = d.join("node.tif");
    rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    let _held = HeldWhole::at(1000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    assert!(raster(&s, "node").tiled);
    assert_eq!(raster(&s, "node").preview_ok("test fixture").map(|h| (h.width, h.overview)), Some((1441, Some((W, H)))));
    let mark = s.notice_mark();
    let p = s.run("profile.create", &json!({"layer": "node", "points": [[180.0, 0.0], [185.0, 0.0]], "samples": 11})).unwrap();
    let z: Vec<f64> = p["samples"].as_array().unwrap().iter().map(|x| x["elevation"].as_f64().unwrap()).collect();
    assert!(z.iter().enumerate().all(|(i, z)| (z - 8.0 * i as f64).abs() < 1e-3), "{z:?}");
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.is_empty(), "{said:?}");
}

/// A world grid whose last column repeats its first, with no data down one of the two, gives the
/// same ground at 180° as at -180°, the same line the same answer, and held whole or read in place
/// the heights the grid with both columns gives (#4853). A part of the file holds one of the two
/// columns only, so the other is read for it. A cell with no data away from the edge stays without
/// elevation, and that is said.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_line_at_180_reads_the_repeated_column_that_has_data() {
    const W: u32 = 5761;
    const H: u32 = 1601;
    let gt = GeoTransform { origin_x: -180.03125, origin_y: 50.03125, pixel_width: 0.0625, pixel_height: -0.0625 };
    // Between the cells' centres too, what the grid with both columns gives (the first of these).
    let between = [(179.9, 180.02), (-180.02, -179.9), (174.97, 180.0)];
    let mut both = Vec::new();
    for empty in [W, W - 1, 0] {
        let d = dir(&format!("4853-{empty}"));
        // Cells of 1/16°, each with its column's number for a height, the last with the first's; one
        // column of the two has no data, nor has the one at 172°.
        let column = |c: u32| if c == empty || c == 5632 { -9999.0 } else { (c % (W - 1)) as f32 };
        let z: Vec<f32> = (0..W * H).map(|i| column(i % W)).collect();
        let r = Raster::new("node", W, H, vec![z], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
        let path = d.join("node.tif");
        rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
        for held in [100_000_000, 1000] {
            let _held = HeldWhole::at(held);
            let mut s = Session::new(Project::default());
            s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
            assert_eq!(raster(&s, "node").tiled, held == 1000);
            let mut heights = |from: f64, to: f64| {
                let what = format!("column {empty} empty, held {held}, {from}° to {to}°");
                let mark = s.notice_mark();
                let p = s.run("profile.create", &json!({"layer": "node", "points": [[from, 0.0], [to, 0.0]], "samples": 11})).unwrap();
                let z: Vec<Option<f64>> = p["samples"].as_array().unwrap().iter().map(|x| x["elevation"].as_f64()).collect();
                let los = s.run("analysis.lineOfSight", &json!({"layer": "node", "from": [from, 0.0], "to": [to, 0.0]})).unwrap();
                // The observer stands on the ground the profile starts on; what is said below tells
                // whether any other point of the line has none.
                assert_eq!(los["profile"][0]["elevation"].as_f64(), z[0], "{what}");
                let height =
                    s.run("raster.measure", &json!({"layer": "node", "kind": "height", "points": [[from, 0.0], [to, 0.0]]})).unwrap();
                assert_eq!((height["base"].as_f64(), height["top"].as_f64()), (z[0], z[10]), "{what}");
                (z, said(&s, mark), what)
            };
            // Eight columns a sample, from the one at 180°.
            let east: Vec<Option<f64>> = (0..11).map(|i| Some(8.0 * f64::from(i))).collect();
            for (from, to) in [(180.0, 185.0), (-180.0, -175.0)] {
                let (z, said, what) = heights(from, to);
                assert_eq!((z, said), (east.clone(), Vec::new()), "{what}");
            }
            let west: Vec<Option<f64>> = (0..11).map(|i| Some(if i == 0 { 0.0 } else { 5760.0 - 8.0 * f64::from(i) })).collect();
            for (from, to) in [(180.0, 175.0), (-180.0, -185.0)] {
                let (z, said, what) = heights(from, to);
                assert_eq!((z, said), (west.clone(), Vec::new()), "{what}");
            }
            // 170° to 180°: none at 172°, a degree a sample.
            let (z, told, what) = heights(170.0, 180.0);
            let want: Vec<Option<f64>> =
                (0..11).map(|i| (i != 2).then_some(if i == 10 { 0.0 } else { 5600.0 + 16.0 * f64::from(i) })).collect();
            assert_eq!(z, want, "{what}");
            assert!(
                told.len() == 2 && told[0].contains("1 of 11 points along the line are off the elevation raster node"),
                "{what}: {told:?}"
            );
            for (i, (from, to)) in between.into_iter().enumerate() {
                let (z, told, what) = heights(from, to);
                assert!(z.iter().all(Option::is_some) && told.is_empty(), "{what}: {z:?} {told:?}");
                // To a millionth: a part of the file places its columns from its own corner.
                let z: Vec<_> = z.into_iter().flatten().map(|z| (z * 1e6).round()).collect();
                if both.len() <= i {
                    both.push(z.clone());
                }
                assert_eq!(z, both[i], "{what}");
            }
            // Across 180°, a layer read in place reads its overview, which has ground at 180° too
            // (though none at 179.8° with the last column empty: the overview's last is wider).
            let p = s.run("profile.create", &json!({"layer": "node", "points": [[179.0, 0.0], [181.0, 0.0]], "samples": 11})).unwrap();
            assert!(p["samples"][5]["elevation"].is_number(), "column {empty} empty, held {held}, across 180°: {p}");
            // A volume over the column at 180° counts its cells, whichever way the raster is read.
            let ring = json!([[179.9, -0.1], [180.02, -0.1], [180.02, 0.1], [179.9, 0.1]]);
            let mark = s.notice_mark();
            let volume = s.run("raster.measure", &json!({"layer": "node", "kind": "volume", "base": 0, "points": ring})).unwrap();
            assert_eq!(volume["cells"], 6, "held {held}: {volume}");
            assert!(said(&s, mark).is_empty(), "held {held}: {:?}", said(&s, mark));
            // One over both columns counts the ground they share once: 3 rows of 5,760 columns, less
            // the one at 172°. (Read in place, so wide a polygon reads the overview.)
            if empty < W && held > 1000 {
                let ring = json!([[-180.02, -0.1], [180.02, -0.1], [180.02, 0.1], [-180.02, 0.1]]);
                let mark = s.notice_mark();
                let volume = s.run("raster.measure", &json!({"layer": "node", "kind": "volume", "base": 0, "points": ring})).unwrap();
                assert_eq!(volume["cells"], 3 * 5759, "column {empty} empty, held {held}: {volume}");
                let told = said(&s, mark);
                assert!(told.len() == 1 && told[0].contains(": 3 of 17280 cells of the elevation raster node"), "held {held}: {told:?}");
            }
        }
    }
}

/// Filling empty cells of a repeated edge column from the opposite column counts physical-unit
/// scaling losses only for the empty cells filled, not for rows that already had data.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn repeated_column_fill_counts_scaling_losses_only_for_filled_cells() {
    const W: u32 = 361;
    const H: u32 = 33;
    let gt = GeoTransform { origin_x: -180.5, origin_y: 16.5, pixel_width: 1.0, pixel_height: -1.0 };
    let pam = r#"<PAMDataset><PAMRasterBand band="1"><Scale>2</Scale></PAMRasterBand></PAMDataset>"#;
    for (label, row15_col0, want_landed) in [("clean", 100.0_f32, 0usize), ("landed", -4999.5_f32, 1usize)] {
        let d = dir(&format!("4853-scale-{label}"));
        let mut z = vec![50.0_f32; (W * H) as usize];
        // Column 360 (180°) has no-data only on rows 15 and 17; row 16 between them already has data.
        z[(15 * W + (W - 1)) as usize] = -9999.0;
        z[(17 * W + (W - 1)) as usize] = -9999.0;
        // Column 0 (-180°) has a value on row 16 that scales onto nodata (-4999.5 * 2 = -9999.0),
        // which must not be counted because row 16 is already populated in column 360.
        z[(15 * W) as usize] = row15_col0;
        z[(16 * W) as usize] = -4999.5;
        z[(17 * W) as usize] = 100.0;
        let r = Raster::new("scaled", W, H, vec![z], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
        let path = d.join("scaled.tif");
        rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
        std::fs::write(path.with_extension("tif.aux.xml"), pam).unwrap();
        let _held = HeldWhole::at(1000);
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        assert!(raster(&s, "scaled").tiled);
        let mark = s.notice_mark();
        let p = s.run("profile.create", &json!({"layer": "scaled", "points": [[175.0, -1.0], [180.0, -1.0]], "samples": 6})).unwrap();
        let last = p["samples"].as_array().unwrap().last().unwrap()["elevation"].as_f64();
        assert_eq!(last, Some(200.0), "{label}: row 17 at 180° should take scaled col 0 value (100 * 2)");
        let dropped: Vec<String> = s
            .notices_since(mark)
            .iter()
            .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedValue))
            .map(|n| n.text.clone())
            .collect();
        if want_landed == 0 {
            assert!(dropped.is_empty(), "{label}: unused row 16 must not be counted: {dropped:?}");
        } else {
            assert_eq!(dropped.len(), 1, "{label}: {dropped:?}");
            assert!(
                dropped[0].contains("1 value(s) scaled onto the no-data value"),
                "{label}: expected only row 15 to be counted, got: {dropped:?}"
            );
        }
    }
}

/// A part of a file read at a coarser level than the file's still holds both cells either side of
/// every point a line reads between cell centres (#4597): on a ramp whose height is its column, a
/// profile read from the 257 level of a 1025 file, coarser than the 513 overview the layer holds,
/// reads a ramp wherever its line starts, not its first point as the nearest cell.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_line_read_from_a_coarser_level_reads_between_cells_at_its_parts_edge() {
    let d = dir("4597-halo");
    const N: u32 = 1025;
    let z = (0..N * N).map(|i| (i % N) as f32).collect();
    let gt = GeoTransform { origin_x: 500_000.0, origin_y: 5_450_000.0, pixel_width: 10.0, pixel_height: -10.0 };
    let r = Raster::new("ramp", N, N, vec![z], gt, Crs::from_epsg(32631).unwrap(), None, ColorHint::Gray, "Float32").unwrap();
    let at = |col: f64| {
        let c = r.transformer().to_lonlat(rustgis_geom::Coord::new(500_000.0 + 10.0 * col, 5_444_875.0)).unwrap();
        json!([c.x, c.y])
    };
    let path = d.join("ramp.tif");
    rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    let _held = HeldWhole::at(1000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    assert_eq!(raster(&s, "ramp").preview_ok("test fixture").map(|h| (h.width, h.overview)), Some((513, Some((N, N)))));
    // A part too large for the run at the file's level or the 513 one: read from the 257 one.
    crate::cmd::gp::PART_SAMPLES.with(|c| c.set(Some(180)));
    for start in [300.5, 301.5, 302.5, 303.5, 304.5] {
        let mark = s.notice_mark();
        let p = s.run("profile.create", &json!({"layer": "ramp", "points": [at(start), at(500.5)], "samples": 20})).unwrap();
        let level = said(&s, mark);
        assert!(level.iter().any(|n| n.contains("at its 257 × 257 overview")), "{level:?}");
        // A ramp read between cells, at any level, is a ramp: evenly spaced points read heights
        // evenly apart. A point read as its nearest cell is up to half a cell of that level off.
        let z: Vec<f64> = p["samples"].as_array().unwrap().iter().map(|x| x["elevation"].as_f64().unwrap()).collect();
        let bent: Vec<(usize, f64)> = z.windows(3).map(|w| w[0] - 2.0 * w[1] + w[2]).enumerate().filter(|(_, d)| d.abs() > 0.05).collect();
        assert!(bent.is_empty(), "from column {start}: (point, bend) {bent:?} in {z:?}");
    }
    crate::cmd::gp::PART_SAMPLES.with(|c| c.set(None));
}

#[cfg(unix)]
#[test]
fn streamed_output_permission_failure_keeps_code_and_allows_retry() {
    use rustgis_data::error::ErrorCode;
    use std::os::unix::fs::PermissionsExt;
    let d = dir("output-permission-code");
    let path = checkerboard(&d);
    let (_held, _blocks) = (HeldWhole::at(1_000_000), BlocksPast::at(300_000));
    let mut s = Session::new(Project::default());
    s.path = Some(d.join("Survey.rgis"));
    s.run("layer.addData", &json!({"path":path})).unwrap();
    let folder = d.join("Survey.rgis.data");
    std::fs::create_dir(&folder).unwrap();
    let params = json!({"layer":"checks", "operation":"resample", "factor":2,"name":"output"});
    let before = serde_json::to_value(&s.project).unwrap();
    let undo = s.history_position();
    let permissions = std::fs::metadata(&folder).unwrap().permissions();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o500)).unwrap();
    let failed = s.run("raster.process", &params);
    std::fs::set_permissions(&folder, permissions).unwrap();
    let error = failed.unwrap_err();
    assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::PermissionDenied), "{error}");
    assert!(error.split_once("\n\n").unwrap().0.contains("permission"), "{error}");
    assert_eq!(error.matches(folder.join("output.tif").to_str().unwrap()).count(), 1, "{error}");
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
    assert_eq!(s.history_position(), undo);
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
    s.run("raster.process", &params).unwrap();
    assert!(folder.join("output.tif").is_file());
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.map().layer_by_name("output").is_none());
}

/// Limit only a fresh process's output files, after its input has been written. A write beyond
/// the buffer fails while a row of tiles is being produced, not just at the final flush.
#[cfg(target_os = "linux")]
#[test]
fn streamed_tile_writes_keep_their_io_cause() {
    use rustgis_data::error::ErrorCode;
    const TEST: &str = "tests::tiled_files::streamed_tile_writes_keep_their_io_cause";
    const INPUT: &str = "RUSTGIS_STREAM_REFUSAL_INPUT";
    const MODE: &str = "RUSTGIS_STREAM_REFUSAL_MODE";
    if let Some(path) = std::env::var_os(INPUT) {
        let path = std::path::PathBuf::from(path);
        let mode = std::env::var(MODE).unwrap();
        let (_held, _blocks) = (HeldWhole::at(1_000_000), BlocksPast::at(300_000));
        let mut s = Session::new(Project::default());
        s.path = Some(path.with_file_name(format!("{mode}.rgis")));
        s.run("layer.addData", &json!({"path":path})).unwrap();
        let (command, params) = if mode == "function" {
            ("raster.function", json!({"layer":"noise", "function":"bandMath", "expression":"b1 * 1.25", "name":"output"}))
        } else {
            ("raster.process", json!({"layer":"noise", "operation":"resample", "factor":2,"name":"output"}))
        };
        let before = serde_json::to_value(&s.project).unwrap();
        let history = s.history_position();
        let error = s.run(command, &params).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::FileTooLarge), "{mode}: {error}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
        assert_eq!(s.history_position(), history);
        let folder = path.with_file_name(format!("{mode}.rgis.data"));
        assert!(!folder.exists(), "a failed run removes the folder it made");
        return;
    }
    let d = dir("tile-write-cause");
    const N: u32 = 1024;
    // Noise must overflow the 1 MiB output buffer during a tile callback; highly compressed
    // pixels could postpone the refusal until the final flush, which already keeps its cause.
    let bands = (0..3)
        .map(|band| {
            (0..N * N)
                .map(|i| {
                    let bits = (i + band * N * N).wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
                    f32::from_bits(0x3f80_0000 | ((bits ^ (bits >> 16)) & 0x007f_ffff))
                })
                .collect()
        })
        .collect();
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 1.0 / f64::from(N), pixel_height: -1.0 / f64::from(N) };
    let raster = Raster::new("noise", N, N, bands, gt, Crs::LonLat, None, ColorHint::Rgb { alpha: false }, "Float32").unwrap();
    let path = d.join("noise.tif");
    rustgis_data::raster::cogwrite::write_file(&raster, 0, &path).unwrap();
    let mut failures = Vec::new();
    for mode in ["function", "resample"] {
        // A shell sets the child-only soft limit and ignored SIGXFSZ before exec. Rust code
        // needs no unsafe signal or resource-limit calls; this process's limits never change.
        let output = std::process::Command::new("sh")
            .args(["-c", "trap '' XFSZ; ulimit -S -f 1; exec \"$@\"", "rustgis-stream-refusal"])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", TEST])
            .env(INPUT, &path)
            .env(MODE, mode)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        if !output.status.success() || !stdout.contains("test result: ok. 1 passed; 0 failed; 0 ignored;") {
            failures.push(format!("{mode}: {stdout}\n{}", String::from_utf8_lossy(&output.stderr)));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn raster_commands_report_the_used_preview() {
    use rustgis_data::loss::LossCode;

    let d = dir("command-overview");
    let path = checkerboard(&d);
    let mut outcomes = Vec::new();
    for tiled in [false, true] {
        let mut s = Session::new(Project::default());
        let add = |s: &mut Session| s.run("layer.addData", &json!({"path": path})).unwrap();
        if tiled {
            let _held = HeldWhole::at(1_000_000);
            add(&mut s);
        } else {
            add(&mut s);
        }
        assert_eq!(raster(&s, "checks").tiled, tiled);
        s.run("imagery.workspace", &json!({"kind": "ortho", "name": "Scene", "images": ["checks"]})).unwrap();
        let expected = "1 raster input used at reduced resolution: checks (512 × 512 overview of 1024 × 1024)";
        for (id, params) in [
            ("imagery.mesh", json!({"layer": "checks", "step": 32})),
            ("imagery.mesh", json!({"layer": "checks", "step": 32, "path": d.join("mesh.obj")})),
            ("imagery.mosaic", json!({"name": "Scene"})),
            ("cube.reduce", json!({"layer": "checks", "dates": [2020, 2021, 2022], "stat": "mean"})),
            ("cube.reduce", json!({"layers": ["checks", "checks"], "dates": [2020, 2021], "stat": "mean"})),
        ] {
            let mark = s.notice_mark();
            s.run(id, &params).unwrap();
            let got = s
                .notices_since(mark)
                .iter()
                .filter(|n| n.loss() == Some(LossCode::ApproximatedOverview))
                .map(|n| n.text.clone())
                .collect::<Vec<_>>();
            outcomes.push((id, tiled, got, if tiled { vec![expected.to_string()] } else { vec![] }));
        }
    }
    let failures: Vec<_> = outcomes.into_iter().filter(|(_, _, got, expected)| got != expected).collect();
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn cube_overview_loss_follows_selected_dates_and_target_grid() {
    use rustgis_data::loss::LossCode;

    let d = dir("cube-overview-dates");
    let path = checkerboard(&d);
    let preview = d.join("preview.tif");
    std::fs::copy(&path, &preview).unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path})).unwrap();
    {
        let _held = HeldWhole::at(1_000_000);
        s.run("layer.addData", &json!({"path": preview})).unwrap();
    }
    assert!(!raster(&s, "checks").tiled);
    assert!(raster(&s, "preview").tiled);

    let mut failures = Vec::new();
    for id in ["cube.reduce", "cube.trend"] {
        for (layers, dates, end, uses_preview) in [
            (["checks", "preview", "checks", "checks", "checks"], [2016, 2020, 2017, 2018, 2019], 2019, false),
            (["checks", "preview", "checks", "checks", "checks"], [2016, 2020, 2017, 2018, 2019], 2020, true),
            (["preview", "checks", "checks", "checks", "checks"], [2020, 2016, 2017, 2018, 2019], 2019, true),
        ] {
            let mark = s.notice_mark();
            let mut params = json!({"layers": layers, "dates": dates, "end": end});
            if id == "cube.reduce" {
                params["stat"] = json!("mean");
            }
            s.run(id, &params).unwrap();
            let got: Vec<_> = s
                .notices_since(mark)
                .iter()
                .filter(|n| n.loss() == Some(LossCode::ApproximatedOverview))
                .map(|n| n.text.as_str())
                .collect();
            let expected = "1 raster input used at reduced resolution: preview (512 × 512 overview of 1024 × 1024)";
            if got != if uses_preview { vec![expected] } else { vec![] } {
                failures.push(format!("{id}, {layers:?}, end {end}, expected preview: {uses_preview}, got {got:?}"));
            }
            s.run("edit.undo", &json!({})).unwrap();
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn mesh_download_reports_overview_only_when_built() {
    use rustgis_data::loss::LossCode;

    let d = dir("mesh-overview-download");
    let path = checkerboard(&d);
    let mut s = Session::new(Project::default());
    {
        let _held = HeldWhole::at(1_000_000);
        s.run("layer.addData", &json!({"path": path})).unwrap();
    }
    assert!(raster(&s, "checks").tiled);
    s.queue_gp_files = true;

    let overview_losses = |s: &Session, mark| {
        s.notices_since(mark)
            .iter()
            .filter(|n| n.loss() == Some(LossCode::ApproximatedOverview))
            .map(|n| n.text.clone())
            .collect::<Vec<_>>()
    };
    let mark = s.notice_mark();
    let pending = s.run("imagery.mesh", &json!({"layer": "checks", "path": "surface.obj", "step": 32})).unwrap();
    assert_eq!(pending["pending"], true);
    let files = s.take_gp_files();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].1, "surface.obj");
    assert!(files[0].2.starts_with(b"# "));
    assert!(overview_losses(&s, mark).is_empty());
    s.acknowledge_gp_file(files[0].0, None).unwrap();
    assert_eq!(overview_losses(&s, mark), ["1 raster input used at reduced resolution: checks (512 × 512 overview of 1024 × 1024)"]);

    let mark = s.notice_mark();
    let error = s.run("imagery.mesh", &json!({"layer": "checks", "path": "surface.obj", "step": 1000})).unwrap_err();
    assert!(error.to_string().contains("the raster has no surface to mesh"));
    assert!(s.take_gp_files().is_empty());
    assert!(overview_losses(&s, mark).is_empty());
}

/// An index and a slope give the same cells, bit for bit, and the same notices whether the raster
/// is held whole or read in blocks, on one thread or several. The raster has a scale and offset
/// in its sidecar, a last column that repeats its first, and cells without a value at its edge
/// and where four blocks meet.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn raster_cells_match_held_whole_and_in_blocks() {
    use rustgis_data::loss::LossCode;

    const W: u32 = 1441;
    const H: u32 = 515;
    const MISSING: f32 = -9999.0;
    let d = dir("cell-operation-edges");
    let path = d.join("world.tif");
    let at = |x: u32, y: u32| (y * W + x) as usize;
    let mut red: Vec<_> = (0..W * H).map(|i| (i % 211 + 1) as f32).collect();
    red[at(W - 1, 2)] = MISSING;
    // This sample becomes no-data only when the scale and offset are applied.
    red[at(383, 511)] = -5000.0;
    // After PAM scale and offset the first cell is outside the CIgreen domain.
    red[at(0, 0)] = -3.0;
    let nir = vec![5.0; red.len()];
    let blue = vec![0.5; red.len()];
    let r = Raster::new(
        "world",
        W,
        H,
        vec![red, nir, blue],
        GeoTransform { origin_x: -180.125, origin_y: 64.0, pixel_width: 0.25, pixel_height: -0.25 },
        Crs::LonLat,
        Some(f64::from(MISSING)),
        ColorHint::Rgb { alpha: false },
        "Float32",
    )
    .unwrap();
    assert!(r.repeats_column());
    rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
    std::fs::write(
        path.with_extension("tif.aux.xml"),
        "<PAMDataset><PAMRasterBand band=\"1\"><Scale>2</Scale><Offset>1</Offset></PAMRasterBand></PAMDataset>",
    )
    .unwrap();

    let run = |command, params: &Value, held_limit, block_limit, threads| {
        let (_held, _blocks) = (HeldWhole::at(held_limit), BlocksPast::at(block_limit));
        rustgis_data::threads::within_share(threads, usize::MAX, || {
            let mut s = Session::new(Project::default());
            s.run("layer.addData", &json!({"path": path})).unwrap();
            assert_eq!(raster(&s, "world").tiled, held_limit < 1_000_000);
            let mark = s.notice_mark();
            s.run(command, params).unwrap();
            let result = raster(&s, "out").preview_ok("checking the full-size output").unwrap().clone();
            let notes = s.notices_since(mark).iter().map(|n| (n.loss(), n.text.clone())).collect::<Vec<_>>();
            (result, notes)
        })
    };
    for (command, params) in [
        ("raster.index", json!({"layer":"world", "index":"ci", "green":1, "nir":2, "name":"out"})),
        ("raster.function", json!({"layer":"world", "function":"slope", "band":1, "name":"out"})),
    ] {
        let (want, want_notes) = run(command, &params, 10_000_000, 1_000_000, 1);
        assert_eq!(
            (want.width, want.height, want.nodata, want.extent(), want.crs),
            (W, H, Some(f64::from(rustgis_analysis::rasterops::NODATA)), r.extent(), Crs::LonLat)
        );
        let values = &want.bands[0].data;
        assert!(!want_notes.iter().any(|(_, note)| note.contains("scaled onto the no-data value")));
        assert_eq!(values[at(W - 1, 2)].to_bits(), rustgis_analysis::rasterops::NODATA.to_bits());
        assert_eq!(values[at(383, 511)].to_bits(), rustgis_analysis::rasterops::NODATA.to_bits());
        if command == "raster.index" {
            assert_eq!(values[at(1, 0)].to_bits(), 0.0_f32.to_bits());
            assert_eq!(values[0].to_bits(), rustgis_analysis::rasterops::NODATA.to_bits());
            assert!(
                want_notes.iter().any(|(code, note)| *code == Some(LossCode::DroppedValue) && note.contains("1 cell")),
                "{want_notes:?}"
            );
        } else {
            assert!(want.is_valid(values[at(384, 512)]));
            assert!(
                want_notes.iter().any(|(_, note)| note.contains("3907 output cells") && note.contains("13 output cells")),
                "{want_notes:?}"
            );
        }
        for threads in [1, 2, 4] {
            let same = |got: &Raster, how| {
                assert_eq!(
                    (got.width, got.height, got.transform, got.nodata, got.extent(), got.crs),
                    (want.width, want.height, want.transform, want.nodata, want.extent(), want.crs)
                );
                let differ = got.bands[0].data.iter().zip(values.iter()).filter(|(a, b)| a.to_bits() != b.to_bits()).count();
                assert_eq!(differ, 0, "{command}, {how}, {threads} threads");
            };
            if threads > 1 {
                let (got, notes) = run(command, &params, 10_000_000, 1_000_000, threads);
                same(&got, "held whole");
                assert_eq!(notes, want_notes);
            }
            let (got, mut notes) = run(command, &params, 1000, 900_000, threads);
            same(&got, "in blocks");
            // A held layer reports the scale loss when it is added, one read in place when the
            // command reads it.
            let scaled = notes
                .iter()
                .position(|(code, note)| *code == Some(LossCode::DroppedValue) && note.contains("scaled onto the no-data value"));
            notes.remove(scaled.unwrap_or_else(|| panic!("{command}, {threads} threads: {notes:?}")));
            assert_eq!(notes, want_notes, "{command}, {threads} threads");
        }
    }
}

/// Export Raster of a layer read in place writes its file's full raster, not the overview the
/// layer holds: read whole where that fits, else a block at a time in the file's pixel type.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn export_raster_of_a_tiled_file_writes_its_full_raster() {
    use rustgis_data::loss::LossCode;
    let d = dir("export");
    let path = thousandths(&d.0);
    let _held = HeldWhole::at(1_000_000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path})).unwrap();
    assert!(raster(&s, "checks").tiled);
    let source = rustgis_data::raster::read_path(std::path::Path::new(&path)).unwrap();
    assert_eq!((source.width, source.height, source.overview), (1000, 1000, None));
    let export = |s: &mut Session, name: &str, blocks: bool| {
        let _blocks = blocks.then(|| BlocksPast::at(100_000));
        let out = d.0.join(name);
        let mark = s.notice_mark();
        s.run("share.exportRaster", &json!({"layer": "checks", "path": out.display().to_string()})).unwrap();
        let notes = s.notices_since(mark);
        assert!(notes.iter().all(|n| n.loss().is_none()), "{:?}", said(s, mark));
        let made = rustgis_data::raster::read_path(&out).unwrap();
        assert_eq!((made.width, made.height, made.overview), (1000, 1000, None), "{name}");
        assert_eq!(made.data_type, "UInt8", "{name}");
        assert_eq!(made.transform, source.transform, "{name}");
        assert_eq!(made.bands.len(), source.bands.len(), "{name}");
        for (a, b) in made.bands.iter().zip(source.bands.iter()) {
            assert!(a.data == b.data, "{name}: the file's pixels");
        }
        said(s, mark).join("\n")
    };
    export(&mut s, "whole.tif", false);
    let note = export(&mut s, "blocks.tif", true);
    assert!(note.contains("a block at a time"), "{note}");

    // What can't be written a block at a time is refused with a way out, and nothing is written.
    let _blocks = BlocksPast::at(100_000);
    for (extra, what) in [(json!({"cog": true}), "leave out cog"), (json!({"dataType": "Float32"}), "leave out dataType")] {
        let out = d.0.join("refused.tif");
        let mut p = extra;
        p["layer"] = json!("checks");
        p["path"] = json!(out.display().to_string());
        let e = s.run("share.exportRaster", &p).unwrap_err();
        assert!(e.contains(what) && e.contains("clip"), "{e}");
        assert!(!out.exists());
    }
    // A cancelled export leaves no file.
    let out = d.0.join("cancelled.tif");
    let p = json!({"layer": "checks", "path": out.display().to_string()});
    let work = crate::cmd::raster::export_work(&s, &p).unwrap();
    let control = rustgis_analysis::control::Control::cancelled_at_look(3);
    assert!(rustgis_analysis::run_under("Export Raster", &control, || work().map(|_| ())).is_err());
    assert!(!out.exists());

    // On the window's thread it is refused rather than read.
    s.on_window_thread = true;
    let e = s.run("share.exportRaster", &p).unwrap_err();
    s.on_window_thread = false;
    assert!(e.contains("from the ribbon"), "{e}");

    // An overview that has no file to read again is written, and said as a loss.
    let mut small = rustgis_data::raster::read_path(std::path::Path::new(&path)).unwrap();
    small.overview = Some((4000, 4000));
    s.map_mut().add_raster("held".to_string(), rustgis_map::raster::RasterLayer::from_path(small, "held.png".to_string()));
    let mark = s.notice_mark();
    s.run("share.exportRaster", &json!({"layer": "held", "path": d.0.join("held.tif").display().to_string()})).unwrap();
    let losses: Vec<_> = s.notices_since(mark).iter().filter_map(|n| n.loss()).collect();
    assert_eq!(losses, vec![LossCode::ApproximatedOverview], "{:?}", said(&s, mark));
}

/// Export Raster says what scaling a tiled file's values as it read them took away, read whole
/// or a block at a time, and says nothing of a file that lost none.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn export_raster_of_a_tiled_file_says_its_scaling_losses() {
    use rustgis_data::loss::LossCode;
    const N: u32 = 1100;
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.001, pixel_height: -0.001 };
    let pam = r#"<PAMDataset><PAMRasterBand band="1"><Scale>2</Scale></PAMRasterBand></PAMDataset>"#;
    for (label, first, lost) in [("clean", 100.0_f32, false), ("landed", -4999.5_f32, true)] {
        let d = dir(&format!("export-scale-{label}"));
        let mut z = vec![50.0_f32; (N * N) as usize];
        z[0] = first;
        let r = Raster::new("scaled", N, N, vec![z], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
        let path = d.0.join("scaled.tif");
        rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
        std::fs::write(path.with_extension("tif.aux.xml"), pam).unwrap();
        let _held = HeldWhole::at(500_000);
        let mut s = Session::new(Project::default());
        s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        assert!(raster(&s, "scaled").preview_ok("test fixture").is_some_and(|r| r.overview.is_some()));
        for blocks in [false, true] {
            let _blocks = blocks.then(|| BlocksPast::at(100_000));
            let out = d.0.join(format!("{blocks}.tif"));
            let mark = s.notice_mark();
            s.run("share.exportRaster", &json!({"layer": "scaled", "path": out.display().to_string()})).unwrap();
            let dropped = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedValue)).count();
            assert_eq!(dropped, usize::from(lost), "{label}, blocks {blocks}: {:?}", said(&s, mark));
        }
    }
}

/// A block at a time writes the file's own type, or Float32: a `dataType` it wouldn't write is
/// refused, never silently replaced, both for a type it never writes and for one that can't mark
/// the file's empty pixels.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_block_export_never_writes_another_type_than_asked() {
    use rustgis_data::raster::cogwrite::{Samples, TileStream};
    let d = dir("export-type");
    const N: u32 = 1100;
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.001, pixel_height: -0.001 };
    let values: Vec<f32> = (0..N * N).map(|i| (i % 50) as f32).collect();

    let int32 = d.0.join("int32.tif");
    let r = Raster::new("int32", N, N, vec![values.clone()], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let options = rustgis_data::raster::ExportOptions { data_type: Some(rustgis_data::raster::PixelType::Int32), nodata: None };
    rustgis_data::raster::cogwrite::write_file_as(&r, 0, options, &int32).unwrap();

    // Grey, alpha and a further band with no-data 99 and a pixel with it. Written as three plain
    // bands, then the second marked as alpha: ExtraSamples [0, 0] made [2, 0] at each level.
    let marked = d.0.join("alpha.tif");
    let mut data = values.clone();
    data[5] = 99.0;
    let template = Raster::new("alpha", 1, 1, vec![vec![0.0]; 3], gt, Crs::LonLat, Some(99.0), ColorHint::Gray, "UInt8").unwrap();
    let mut out = std::io::Cursor::new(Vec::new());
    let mut stream = TileStream::new(&template, N, N, Samples::Source, &mut out).unwrap();
    stream.put_bands(&[&values, &vec![255.0; values.len()], &data]).unwrap();
    stream.finish().unwrap();
    let mut bytes = out.into_inner();
    let extra = [0x52, 0x01, 3, 0, 2, 0, 0, 0, 0, 0, 0, 0];
    let found: Vec<usize> = bytes.windows(extra.len()).enumerate().filter(|(_, w)| *w == extra).map(|(i, _)| i).collect();
    assert!(!found.is_empty(), "no ExtraSamples to mark");
    for i in found {
        bytes[i + 8] = 2;
    }
    std::fs::write(&marked, bytes).unwrap();

    let _held = HeldWhole::at(1_000_000);
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": int32})).unwrap();
    s.run("layer.addData", &json!({"path": marked})).unwrap();
    assert!(raster(&s, "int32").tiled && raster(&s, "alpha").tiled);
    let _blocks = BlocksPast::at(100_000);
    let out = d.0.join("out.tif");
    for (layer, asked, what) in [("int32", "Int32", "written as Float32"), ("alpha", "UInt8", "can't mark its pixels")] {
        let e = s.run("share.exportRaster", &json!({"layer": layer, "path": out, "dataType": asked, "band": "all"})).unwrap_err();
        assert!(e.contains(what), "{layer}: {e}");
        assert!(!out.exists(), "{layer}");
    }
    let mark = s.notice_mark();
    s.run("share.exportRaster", &json!({"layer": "alpha", "path": out, "band": "all"})).unwrap();
    assert!(said(&s, mark).join("\n").contains("UInt8 written as Float32"), "{:?}", said(&s, mark));
    assert_eq!(rustgis_data::raster::read_path(&out).unwrap().data_type, "Float32");
}

#[test]
fn project_raster_blocks_match_whole_pixels() {
    let d = dir("project-blocks");
    let path = checkerboard(&d);
    let mut whole = Session::new(Project::default());
    whole.run("layer.addData", &json!({"path": path})).unwrap();
    let mut tiled = Session::new(Project::default());
    {
        let _held = HeldWhole::at(1_000_000);
        tiled.run("layer.addData", &json!({"path": path})).unwrap();
    }
    assert!(raster(&tiled, "checks").tiled);
    for method in ["nearest", "bilinear", "cubic", "average", "mode"] {
        let mut params = json!({"layer": "checks", "name": method, "crs": 3857, "resampling": method});
        let expected = whole.run("raster.project", &params).unwrap();
        let out = d.join(format!("{method}.tif"));
        params["path"] = json!(out);
        let got = rustgis_data::threads::within_share(1, usize::MAX, || tiled.run("raster.project", &params)).unwrap();
        for key in ["width", "height", "bands", "cellSize", "corner", "crs", "resampling"] {
            assert_eq!(expected[key], got[key], "{method} {key}");
        }
        assert!(got.get("projectedFromOverview").is_none());
        let file = rustgis_data::raster::read_path(&out).unwrap();
        let expected = raster(&whole, method).preview_ok("checking projection parity").unwrap();
        assert_eq!(file.nodata, expected.nodata, "{method}");
        assert_eq!(file.crs, expected.crs, "{method}");
        assert_eq!(file.transform, expected.transform, "{method}");
        assert_eq!(file.color, expected.color, "{method}");
        assert_eq!(file.band_count(), expected.band_count(), "{method}");
        for (a, b) in file.bands.iter().zip(&expected.bands) {
            assert!(a.data.iter().zip(&b.data).all(|(a, b)| a.to_bits() == b.to_bits()), "{method}: different pixels");
        }
        tiled.run("edit.undo", &Value::Null).unwrap();
        assert!(tiled.map().layer_by_name(method).is_none());
        assert!(out.exists());
    }
}

#[test]
fn project_raster_blocks_cancel_and_reopen() {
    let d = dir("project-blocks-file");
    let path = checkerboard(&d);
    let mut s = Session::new(Project::default());
    let project = d.join("Survey.rgis");
    s.path = Some(project.clone());
    {
        let _held = HeldWhole::at(1_000_000);
        s.run("layer.addData", &json!({"path": path})).unwrap();
    }
    let cancelled = d.join("cancelled.tif");
    let params = json!({"layer": "checks", "name": "cancelled", "crs": 3857, "path": cancelled});
    let work = crate::cmd::imagery::project_work(&s, &params).unwrap();
    let control = rustgis_analysis::control::Control::cancelled_at_look(200);
    let error = rustgis_analysis::run_under("Project Raster", &control, || work().map(|_| ())).unwrap_err();
    assert!(error.contains("cancelled"), "{error}");
    assert!(!cancelled.exists());
    assert!(s.map().layer_by_name("cancelled").is_none());

    let params = json!({"layer": "checks", "name": "result", "crs": 3857});
    assert!(crate::cmd::in_blocks::writes_file(&s, "raster.project", &params));
    let made = s.run("raster.project", &params).unwrap();
    let file = std::path::PathBuf::from(made["path"].as_str().unwrap());
    assert!(file.starts_with(&d.0));
    assert!(file.exists());
    s.run("project.save", &json!({"path": project})).unwrap();

    let mut reopened = Session::new(Project::default());
    {
        let _held = HeldWhole::at(1_000_000);
        reopened.run("project.open", &json!({"path": project})).unwrap();
    }
    let linked = raster(&reopened, "result");
    assert_eq!(linked.path.as_deref().map(std::path::Path::new), Some(file.as_path()));
    assert!(linked.preview_ok("checking the reopened result").is_some(), "{:?}", said(&reopened, 0));
    reopened.run("layer.remove", &json!({"layer": "result"})).unwrap();
    assert!(reopened.map().layer_by_name("result").is_none());
    assert!(file.exists());
}

#[test]
fn project_raster_blocks_fall_back_to_the_held_grid_for_strips() {
    use rustgis_data::loss::LossCode;
    let d = dir("project-striped");
    let path = d.join("striped.tif");
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.01, pixel_height: -0.01 };
    let full = Raster::new("striped", 16, 16, vec![vec![7.0; 256]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    std::fs::write(&path, rustgis_data::raster::geotiff::write(&full, 0).unwrap()).unwrap();
    let gt = GeoTransform { pixel_width: 0.02, pixel_height: -0.02, ..gt };
    let mut held = Raster::new("striped", 8, 8, vec![vec![7.0; 64]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    held.overview = Some((16, 16));
    let mut s = Session::new(Project::default());
    s.map_mut().add_raster("striped", rustgis_map::RasterLayer::tiled_file(held, path.to_string_lossy()));
    let params = json!({"layer": "striped", "name": "projected"});
    let mark = s.notice_mark();
    let previous = crate::cmd::in_blocks::AFFORDS.with(|limit| limit.replace(Some(0)));
    let result = s.run("raster.project", &params);
    crate::cmd::in_blocks::AFFORDS.with(|limit| limit.set(previous));
    let result = result.unwrap();
    assert_eq!(result["projectedFromOverview"], json!({"width": 8, "height": 8, "of": [16, 16]}));
    let losses: Vec<_> = s.notices_since(mark).iter().filter_map(|n| n.loss()).collect();
    assert_eq!(losses, vec![LossCode::ApproximatedOverview]);
}

#[test]
fn project_raster_blocks_preserve_out_of_range_integer_nodata() {
    let d = dir("project-blocks-nodata");
    let w = 2048;
    let cell = 1.0 / f64::from(w);
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: cell, pixel_height: -cell };
    let path = d.join("input.tif");
    let input =
        Raster::new("input", w, w, vec![vec![40000.0; (w * w) as usize]], gt, Crs::LonLat, Some(65535.0), ColorHint::Gray, "UInt16")
            .unwrap();
    rustgis_data::raster::cogwrite::write_file(&input, 0, &path).unwrap();
    // Use a TIFF with a numeric NoData tag outside UInt16's range, which our writer won't create.
    let mut bytes = std::fs::read(&path).unwrap();
    let tags: Vec<_> = bytes.windows(6).enumerate().filter_map(|(i, b)| (b == b"65535\0").then_some(i)).collect();
    assert!(!tags.is_empty());
    for i in tags {
        bytes[i..i + 6].copy_from_slice(b"-9999\0");
    }
    std::fs::write(&path, bytes).unwrap();

    let mut s = Session::new(Project::default());
    {
        let _held = HeldWhole::at(300_000);
        s.run("layer.addData", &json!({"path": path})).unwrap();
    }
    let source = raster(&s, "input");
    assert!(source.tiled);
    let preview = source.preview_ok("checking the input NoData tag").unwrap();
    assert_eq!(preview.overview, Some((w, w)));
    assert_eq!((preview.data_type.as_str(), preview.nodata), ("UInt16", Some(-9999.0)));
    let out = d.join("projected.tif");
    let mark = s.notice_mark();
    let result = s
        .run(
            "raster.project",
            &json!({
                "layer": "input", "name": "input", "path": out, "resampling": "nearest", "origin": [10, 46], "cellSize": cell,
                "extent": [10.0 - cell, 45.0, 11.0, 46.0],
            }),
        )
        .unwrap();
    assert_eq!(result["name"], "input (2)");
    assert!(said(&s, mark).iter().any(|note| note.contains("projected in blocks at full resolution")));
    let written = rustgis_data::raster::read_path(&out).unwrap();
    assert_eq!((written.width, written.height), (w + 1, w));
    assert_eq!((written.data_type.as_str(), written.nodata), ("Float32", Some(-9999.0)));
    assert_eq!(written.value(0, 0, 0), None);
    assert_eq!(written.value(0, 1, 0), Some(40000.0));
}

#[test]
fn project_raster_blocks_keep_palette_nodata_and_classes() {
    use rustgis_data::loss::LossCode;
    const SIDE: u32 = 1300;
    let d = dir("project-blocks-palette");
    let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 1.0 / 1024.0, pixel_height: -1.0 / 1024.0 };
    let samples = (0..SIDE * SIDE).map(|i| if i % 2 == 0 { 1.0 } else { 2.0 }).collect();
    let mut colors = vec![[0, 0, 0, 255]; 256];
    colors[1] = [10, 50, 90, 255];
    colors[2] = [190, 150, 110, 255];
    let mut input = Raster::new("classes", SIDE, SIDE, vec![samples], gt, Crs::LonLat, None, ColorHint::Palette(colors), "UInt8").unwrap();
    input.bands[0].classes = vec![String::new(), "Water".into(), "Land".into()];
    let path = d.join("classes.tif");
    rustgis_data::raster::cogwrite::write_file(&input, 0, &path).unwrap();
    let mut s = Session::new(Project::default());
    {
        let _held = HeldWhole::at(100_000);
        s.run("layer.addData", &json!({"path": path})).unwrap();
    }
    let added = raster(&s, "classes");
    assert!(added.tiled);
    assert_eq!(added.preview_ok("checking the input overview").unwrap().overview, Some((SIDE, SIDE)));
    let out = d.join("projected.tif");
    let mark = s.notice_mark();
    let cell = 1.0 / 1024.0;
    let result = s
        .run(
            "raster.project",
            &json!({
                "layer": "classes", "path": out, "resampling": "cubic", "origin": [10, 46], "cellSize": cell,
                "extent": [10.0 - cell, 46.0 - f64::from(SIDE) * cell, 10.0 + f64::from(SIDE) * cell, 46.0],
            }),
        )
        .unwrap();
    assert_eq!(result["resampling"], "nearest");
    let reopened = rustgis_data::raster::read_path(&out).unwrap();
    let preview = raster(&s, "classes projected").preview_ok("checking class metadata").unwrap();
    for raster in [&reopened, preview] {
        assert_eq!(raster.color, input.color);
        assert_eq!(raster.nodata, Some(0.0));
        assert_eq!(raster.bands[0].classes, input.bands[0].classes);
        assert!(raster.bands[0].data.iter().all(|&v| v == 1.0 || v == 2.0 || v == 0.0));
    }
    assert_eq!((reopened.width, reopened.height), (SIDE + 1, SIDE));
    let (out_rows, out_tail) = reopened.bands[0].data.as_chunks::<{ SIDE as usize + 1 }>();
    let (src_rows, src_tail) = input.bands[0].data.as_chunks::<{ SIDE as usize }>();
    assert!(out_tail.is_empty() && src_tail.is_empty());
    assert_eq!(out_rows.len(), src_rows.len());
    for (out, src) in out_rows.iter().zip(src_rows) {
        assert_eq!(out.first(), Some(&0.0));
        assert_eq!(out.get(1..), Some(src.as_slice()));
    }
    assert!(s.notices_since(mark).iter().all(|n| !matches!(n.loss(), Some(LossCode::DroppedClassNames | LossCode::DroppedColorTable))));
}

#[test]
fn project_raster_blocks_mark_unnamed_palette_holes() {
    let d = dir("project-unnamed-palette");
    let path = d.join("input.tif");
    const SIDE: u32 = 1536;
    let cell = 1.0 / 512.0;
    let gt = GeoTransform { origin_x: 0.0, origin_y: 3.0, pixel_width: cell, pixel_height: -cell };
    let colors = vec![[0, 0, 0, 255]; 256];
    let samples = (0..SIDE * SIDE).map(|i| (i % 2) as f32).collect();
    let input = Raster::new("input", SIDE, SIDE, vec![samples], gt, Crs::LonLat, None, ColorHint::Palette(colors), "UInt8").unwrap();
    rustgis_data::raster::cogwrite::write_file(&input, 0, &path).unwrap();
    let mut s = Session::new(Project::default());
    {
        let _held = HeldWhole::at(50_000);
        s.run("layer.addData", &json!({"path": path})).unwrap();
    }
    let layer = raster(&s, "input");
    assert!(layer.tiled, "{:?}", said(&s, 0));
    assert_eq!(layer.preview_ok("checking that projection reads full-resolution blocks").unwrap().overview, Some((SIDE, SIDE)));
    let out = d.join("projected.tif");
    let made = s.run("raster.project", &json!({"layer": "input", "path": out, "cellSize": cell, "extent": [-cell, 0, 3, 3]})).unwrap();
    assert!(made.get("projectedFromOverview").is_none());
    let written = rustgis_data::raster::read_path(&out).unwrap();
    assert_eq!(written.color, input.color);
    assert_eq!(written.nodata, Some(2.0));
    assert!(written.bands[0].classes.is_empty());
    assert_eq!(written.value(0, 0, 0), None);
    assert_eq!(written.value(0, 1, 0), Some(0.0));
    assert_eq!(written.value(0, 2, 0), Some(1.0));
}

const BLOCK_ORTHOGRAPHIC: &str = "+proj=ortho +lat_0=0 +lon_0=0 +datum=WGS84 +units=m";

#[test]
fn project_raster_blocks_to_orthographic_with_off_disk_corner() {
    let d = dir("project-to-ortho");
    let path = d.join("input.tif");
    const SIDE: u32 = 1080;
    let cell = 180.0 / f64::from(SIDE);
    let gt = GeoTransform { origin_x: -90.0, origin_y: 90.0, pixel_width: cell, pixel_height: -cell };
    let input =
        Raster::new("input", SIDE, SIDE, vec![vec![7.0; (SIDE * SIDE) as usize]], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Int16")
            .unwrap();
    rustgis_data::raster::cogwrite::write_file(&input, 0, &path).unwrap();
    let mut s = Session::new(Project::default());
    {
        let _held = HeldWhole::at(40_000);
        s.run("layer.addData", &json!({"path": path})).unwrap();
    }
    let layer = raster(&s, "input");
    assert!(layer.tiled, "{:?}", said(&s, 0));
    assert_eq!(layer.preview_ok("checking that projection reads full-resolution blocks").unwrap().overview, Some((SIDE, SIDE)));
    let out = d.join("projected.tif");
    let params = json!({
        "layer": "input", "path": out, "crs": BLOCK_ORTHOGRAPHIC, "cellSize": 50_000,
        "extent": [-90, -90, 90, 90]
    });
    let made = s.run("raster.project", &params).unwrap();
    assert!(made.get("projectedFromOverview").is_none());
    let written = rustgis_data::raster::read_path(&out).unwrap();
    let centre = written.transformer().to_lonlat(rustgis_geom::Coord::new(0.0, 0.0)).unwrap();
    assert!(centre.x.abs() < 1e-9 && centre.y.abs() < 1e-9);
    assert_eq!((written.width, written.height), (256, 256));
    assert_eq!((written.transform.origin_x, written.transform.origin_y), (-6_400_000.0, 6_400_000.0));
    assert_eq!(written.value(0, 0, 0), None);
    assert_eq!(written.value(0, 130, 130), Some(7.0));
}

#[test]
fn project_raster_blocks_from_orthographic_with_off_disk_corner() {
    let d = dir("project-from-ortho");
    let path = d.join("input.tif");
    let crs = Crs::parse(BLOCK_ORTHOGRAPHIC).unwrap();
    const SIDE: u32 = 1040;
    let gt = GeoTransform { origin_x: -6_240_000.0, origin_y: 6_240_000.0, pixel_width: 12_000.0, pixel_height: -12_000.0 };
    let input = Raster::new("input", SIDE, SIDE, vec![vec![7.0; (SIDE * SIDE) as usize]], gt, crs, Some(-9999.0), ColorHint::Gray, "Int16")
        .unwrap();
    rustgis_data::raster::cogwrite::write_file(&input, 0, &path).unwrap();
    let mut s = Session::new(Project::default());
    {
        let _held = HeldWhole::at(70_000);
        s.run("layer.addData", &json!({"path": path})).unwrap();
    }
    let layer = raster(&s, "input");
    assert!(layer.tiled, "{:?}", said(&s, 0));
    assert_eq!(layer.preview_ok("checking that projection reads full-resolution blocks").unwrap().overview, Some((SIDE, SIDE)));
    let out = d.join("projected.tif");
    let made = s
        .run(
            "raster.project",
            &json!({
                "layer": "input", "path": out, "crs": 4326, "extent": [-2, -2, 2, 2], "cellSize": 0.5, "resampling": "cubic"
            }),
        )
        .unwrap();
    assert!(made.get("projectedFromOverview").is_none());
    let written = rustgis_data::raster::read_path(&out).unwrap();
    assert_eq!(written.crs, Crs::LonLat);
    assert_eq!((written.width, written.height), (8, 8));
    assert_eq!(written.bands[0].data, vec![7.0; 64]);
}

#[test]
fn gdal_reads_project_raster_blocks_output() {
    use rustgis_data::raster::gdal;

    if !gdal::test_runs().unwrap() {
        return;
    }
    let d = dir("project-blocks-gdal");
    let path = d.join("input.tif");
    const SIDE: u32 = 1040;
    let cell = 1.0 / f64::from(SIDE);
    let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: cell, pixel_height: -cell };
    let input = Raster::new(
        "input",
        SIDE,
        SIDE,
        vec![vec![7.0; (SIDE * SIDE) as usize]],
        gt,
        Crs::LonLat,
        Some(65_535.0),
        ColorHint::Gray,
        "UInt16",
    )
    .unwrap();
    rustgis_data::raster::cogwrite::write_file(&input, 0, &path).unwrap();
    let mut s = Session::new(Project::default());
    {
        let _held = HeldWhole::at(50_000);
        s.run("layer.addData", &json!({"path": path})).unwrap();
    }
    let layer = raster(&s, "input");
    assert!(layer.tiled);
    assert_eq!(layer.preview_ok("checking that projection reads full-resolution blocks").unwrap().overview, Some((SIDE, SIDE)));
    let out = d.join("projected.tif");
    let result =
        s.run("raster.project", &json!({"layer": "input", "path": out, "crs": 3857, "extent": [-1, -1, 1, 1], "cellSize": 400})).unwrap();
    assert!(result.get("projectedFromOverview").is_none());

    let run = |program, args: &[&str]| {
        let output = std::process::Command::new(rustgis_data::source::gdal::program(program).unwrap()).args(args).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    };
    let out = out.to_str().unwrap();
    let info: Value = serde_json::from_str(&run("gdalinfo", &["-json", out])).unwrap();
    assert!(info["coordinateSystem"]["wkt"].as_str().unwrap().trim_end().ends_with(r#"ID["EPSG",3857]]"#));
    assert_eq!(info["size"], json!([558, 558]));
    let band = &info["bands"][0];
    assert_eq!(band["type"], "UInt16");
    assert_eq!(band["noDataValue"].as_f64(), Some(65_535.0));
    assert_eq!(band["overviews"].as_array().unwrap().len(), 1);
    assert_eq!(band["overviews"][0]["size"], json!([279, 279]));
    for level in ["NONE", "0"] {
        for (x, expected) in [("100", 65_535), ("400", 7)] {
            let values = run("gdal_translate", &["-q", "-ovr", level, "-srcwin", x, "100", "2", "2", "-of", "XYZ", out, "/vsistdout/"]);
            let pixels: Vec<_> = values.lines().map(|line| line.split_whitespace().last().unwrap().parse::<u16>().unwrap()).collect();
            assert_eq!(pixels, vec![expected; if level == "NONE" { 4 } else { 1 }]);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn block_zones(s: &mut Session) {
    s.run("layer.template", &json!({"template": "polygons", "name": "Zones"})).unwrap();
    let geometry = json!({"type": "MultiPolygon", "coordinates": [
        [[[10.05,45.25],[10.60,45.25],[10.60,45.95],[10.05,45.95],[10.05,45.25]],
         [[10.20,45.49],[10.20,45.56],[10.30,45.56],[10.30,45.49],[10.20,45.49]]],
        [[[10.70,45.05],[10.98,45.10],[10.87,45.70],[10.70,45.05]]]
    ]});
    s.run("edit.addFeature", &json!({"layer":"Zones","geometry":geometry})).unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn clip_raster_blocks_match_whole_and_reopen() {
    let d = dir("clip-blocks");
    let path = checkerboard(&d);
    let mut whole = Session::new(Project::default());
    let mut tiled = Session::new(Project::default());
    let project = d.join("Survey.rgis");
    tiled.path = Some(project.clone());
    block_zones(&mut whole);
    block_zones(&mut tiled);
    whole.run("layer.addData", &json!({"path":path})).unwrap();
    {
        let _held = HeldWhole::at(1_000_000);
        tiled.run("layer.addData", &json!({"path":path})).unwrap();
    }
    for (name, area) in [("extent", json!([10.05, 45.05, 10.98, 45.95])), ("polygon", Value::Null)] {
        let mut p = json!({"layer":"checks","name":name,"operation":"clip"});
        if area.is_null() {
            p["polygon"] = json!("Zones");
        } else {
            p["extent"] = area;
        }
        whole.run("raster.process", &p).unwrap();
        crate::cmd::gp::PART_SAMPLES.with(|c| c.set(Some(230_000)));
        let ran = rustgis_data::threads::within_share(1, usize::MAX, || tiled.run("raster.process", &p));
        crate::cmd::gp::PART_SAMPLES.with(|c| c.set(None));
        let ran = ran.unwrap();
        let file = std::path::Path::new(ran["path"].as_str().unwrap());
        if p["polygon"].is_string() {
            let mut parallel = Session::new(Project::default());
            parallel.path = Some(d.join("Parallel.rgis"));
            block_zones(&mut parallel);
            {
                let _held = HeldWhole::at(1_000_000);
                parallel.run("layer.addData", &json!({"path":path})).unwrap();
            }
            crate::cmd::gp::PART_SAMPLES.with(|c| c.set(Some(230_000)));
            let many = rustgis_data::threads::within_share(4, usize::MAX, || parallel.run("raster.process", &p));
            crate::cmd::gp::PART_SAMPLES.with(|c| c.set(None));
            let many = many.unwrap();
            assert_eq!(std::fs::read(file).unwrap(), std::fs::read(many["path"].as_str().unwrap()).unwrap());
        }
        let got = rustgis_data::raster::read_path(file).unwrap();
        let expected = raster(&whole, name).preview_ok("clip reference").unwrap();
        assert_eq!(
            (got.width, got.height, got.transform, got.nodata),
            (expected.width, expected.height, expected.transform, expected.nodata)
        );
        assert_eq!(got.band_count(), expected.band_count());
        assert_eq!(got.data_type, "UInt8");
        for (a, b) in got.bands.iter().zip(&expected.bands) {
            assert_eq!(a.data, b.data, "{name}: {}", b.name);
        }
        tiled.run("project.save", &json!({"path":project})).unwrap();
        let mut reopened = Session::new(Project::default());
        reopened.run("project.open", &json!({"path":project})).unwrap();
        assert_eq!(raster(&reopened, name).path.as_deref().map(std::path::Path::new), Some(file));
        tiled.run("edit.undo", &Value::Null).unwrap();
        assert!(tiled.map().layer_by_name(name).is_none());
        assert!(file.is_file());
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn streamed_rgb_nir_clip_preserves_byte_display_range() {
    use rustgis_data::raster::cogwrite;
    use rustgis_map::Stretch;

    let d = dir("clip-rgb-nir");
    let path = d.join("rgb.tif");
    let side = 1024;
    let cell = 1.0 / f64::from(side);
    let grid = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: cell, pixel_height: -cell };
    let bands = [64.0, 96.0, 128.0, 192.0].map(|value| vec![value; (side * side) as usize]).to_vec();
    let input = Raster::new("rgb", side, side, bands, grid, Crs::LonLat, None, ColorHint::Rgb { alpha: false }, "UInt8").unwrap();
    cogwrite::write_file(&input, 0, &path).unwrap();
    let run = |streamed: bool| {
        let mut s = Session::new(Project::default());
        s.path = Some(d.join("Survey.rgis"));
        block_zones(&mut s);
        {
            let _held = if streamed { Some(HeldWhole::at(100_000)) } else { None };
            s.run("layer.addData", &json!({"path":path})).unwrap();
        }
        let cap = crate::cmd::gp::PART_SAMPLES.with(|c| c.replace(streamed.then_some(1_100_000)));
        let result = s.run("raster.process", &json!({"layer":"rgb","operation":"clip","polygon":"Zones","name":"clipped"}));
        crate::cmd::gp::PART_SAMPLES.with(|c| c.set(cap));
        assert_eq!(result.unwrap()["path"].is_string(), streamed);
        let layer = raster(&s, "clipped");
        let output = layer.preview_ok("clipped RGB+NIR").unwrap();
        assert_eq!(output.band_count(), 4);
        assert_eq!(output.color, ColorHint::Rgb { alpha: false });
        (output.data_type.clone(), layer.style.stretch)
    };
    let (whole_type, whole_stretch) = run(false);
    assert_eq!((whole_type.as_str(), whole_stretch), ("UInt8", Stretch::None));
    let (streamed_type, streamed_stretch) = run(true);
    assert_eq!((streamed_type.as_str(), streamed_stretch), ("Float32", Stretch::Custom { min: 0.0, max: 255.0, bands: None }));
}

/// A 16-bit colour image without no-data gains alpha when it is clipped by polygons or projected,
/// held or in blocks: opaque at 65535, as the map and other programs read it. At 255 the cells
/// kept were all but see-through.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_16_bit_colour_image_clipped_or_projected_is_still_seen() {
    use rustgis_data::raster::cogwrite::{Samples, TileStream};
    let d = dir("clip-rgb16");
    let path = d.join("rgb.tif");
    let side = 1024;
    let cell = 1.0 / f64::from(side);
    let grid = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: cell, pixel_height: -cell };
    let bands = [60_000.0, 2_000.0, 500.0].map(|value| vec![value; (side * side) as usize]).to_vec();
    let input = Raster::new("rgb", side, side, bands, grid, Crs::LonLat, None, ColorHint::Rgb { alpha: false }, "UInt16").unwrap();
    let mut file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
    let mut writer = TileStream::new(&input, side, side, Samples::Source, &mut file).unwrap();
    writer.put_bands(&input.bands.iter().map(|band| band.data.as_slice()).collect::<Vec<_>>()).unwrap();
    writer.finish().unwrap();
    drop(file);
    let clip = json!({"layer":"rgb","operation":"clip","polygon":"Zones","name":"made"});
    let project = json!({"layer":"rgb","crs":"EPSG:3857","name":"made"});
    for (command, params) in [("raster.process", &clip), ("raster.project", &project)] {
        for streamed in [false, true] {
            let mut s = Session::new(Project::default());
            s.path = Some(d.join("Survey.rgis"));
            block_zones(&mut s);
            {
                let _held = streamed.then(|| HeldWhole::at(100_000));
                s.run("layer.addData", &json!({"path":path})).unwrap();
            }
            let cap = crate::cmd::gp::PART_SAMPLES.with(|c| c.replace(streamed.then_some(900_000)));
            let result = s.run(command, params);
            crate::cmd::gp::PART_SAMPLES.with(|c| c.set(cap));
            let result = result.unwrap();
            let what = format!("{command}, streamed: {streamed}");
            assert_eq!(result["path"].is_string(), streamed, "{what}");
            let made = match result["path"].as_str() {
                Some(path) => rustgis_data::raster::read_path(std::path::Path::new(path)).unwrap(),
                None => (**raster(&s, "made").preview_ok("made").unwrap()).clone(),
            };
            assert_eq!((made.data_type.as_str(), made.color.clone()), ("UInt16", ColorHint::Rgb { alpha: true }), "{what}");
            let alpha = &made.bands[3].data;
            assert!(alpha.contains(&65535.0) && alpha.iter().all(|a| [0.0, 65535.0].contains(a)), "{what}");
            // Drawn alone over white, its middle is red: the whole range of 16 bits stretched, as a
            // band of one value has no range of its own.
            let id = s.map().layer_by_name("made").unwrap().id;
            let layer = s.map_mut().layer_mut(id).and_then(|l| l.raster.as_mut()).unwrap();
            layer.style.stretch = rustgis_map::Stretch::Custom { min: 0.0, max: 65535.0, bands: None };
            for name in ["rgb", "Zones"] {
                s.run("layer.remove", &json!({"layer":name})).unwrap();
            }
            let drawn = zoomed_in(&mut s);
            let middle = drawn.pixel(160, 160).unwrap().demultiply();
            assert!(middle.red() > 200 && middle.green() < 60 && middle.blue() < 60, "{what}: {middle:?}");
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn window_thread_script_refuses_oversized_clip_before_scanning() {
    let d = dir("clip-script");
    let path = checkerboard(&d);
    let mut s = Session::new(Project::default());
    block_zones(&mut s);
    s.run("layer.template", &json!({"template":"polygons","name":"Thin"})).unwrap();
    // The wide envelope crosses hundreds of columns, but the polygon misses every cell centre.
    let geometry = json!({"type":"Polygon","coordinates":[
        [[10.1,45.99997],[10.9,45.99997],[10.9,45.99999],[10.1,45.99999],[10.1,45.99997]]
    ]});
    s.run("edit.addFeature", &json!({"layer":"Thin","geometry":geometry})).unwrap();
    {
        let _held = HeldWhole::at(100_000);
        s.run("layer.addData", &json!({"path":path})).unwrap();
    }
    let script = |polygon| {
        let params = json!({"layer":"checks","operation":"clip","polygon":polygon,"name":"result"});
        json!({"script":format!("raster.process {params}")})
    };
    s.on_window_thread = true;
    let cap = crate::cmd::gp::PART_SAMPLES.with(|c| c.replace(Some(64)));
    let refused = s.run("script.run", &script("Thin"));
    crate::cmd::gp::PART_SAMPLES.with(|c| c.set(cap));
    let error = refused.unwrap_err();
    assert!(error.contains("a script step can't do without holding the window"), "{error}");
    assert!(s.map().layer_by_name("result").is_none());
    let error = s.run("script.run", &script("Thin")).unwrap_err();
    assert!(error.contains("no cell"), "{error}");
    s.run("script.run", &script("Zones")).unwrap();
    assert!(raster(&s, "result").path.is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn zonal_raster_blocks_match_whole_in_every_band() {
    let d = dir("zonal-blocks");
    let path = d.join("values.tif");
    const SIDE: u32 = 1536;
    let crs = Crs::from_epsg(3857).unwrap();
    let transformer = crs.transformer().unwrap();
    let nw = transformer.from_lonlat(rustgis_geom::Coord::new(10.0, 46.0)).unwrap();
    let se = transformer.from_lonlat(rustgis_geom::Coord::new(11.0, 45.0)).unwrap();
    let gt = GeoTransform {
        origin_x: nw.x,
        origin_y: nw.y,
        pixel_width: (se.x - nw.x) / f64::from(SIDE),
        pixel_height: (se.y - nw.y) / f64::from(SIDE),
    };
    let values = (0..SIDE * SIDE).map(|i| if i % 7 == 0 { -1000.0 } else { (i % 191) as f32 / 17.0 - 5.0 }).collect::<Vec<_>>();
    let input = Raster::new(
        "values",
        SIDE,
        SIDE,
        vec![values.clone(), values.into_iter().rev().collect()],
        gt,
        crs,
        Some(-1000.0),
        ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    use rustgis_data::raster::cogwrite::{Samples, TileStream};
    let mut file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
    let mut writer = TileStream::new(&input, SIDE, SIDE, Samples::Source, &mut file).unwrap();
    writer.put_bands(&input.bands.iter().map(|band| band.data.as_slice()).collect::<Vec<_>>()).unwrap();
    writer.finish().unwrap();
    drop(file);
    let run = |held: bool, threads, budget| {
        let mut s = Session::new(Project::default());
        block_zones(&mut s);
        // A hole outside its exterior fails validation, but its row and fields still land.
        let id = s.map().layer_by_name("Zones").unwrap().id;
        let c = rustgis_geom::Coord::new;
        let invalid = rustgis_data::Geometry::Polygon(vec![vec![
            vec![c(10.0, 45.0), c(10.1, 45.0), c(10.0, 45.1)],
            vec![c(10.8, 45.8), c(10.85, 45.8), c(10.8, 45.85)],
        ]]);
        let zones = &mut s.map_mut().layer_mut(id).unwrap().dataset;
        let overlap = zones.features.geometry(0).unwrap().into_owned();
        zones.push(Some(overlap), vec![]);
        zones.push(Some(invalid), vec![]);
        s.map_mut().layer_mut(id).unwrap().clear_selection();
        {
            let _held = held.then(|| HeldWhole::at(100_000));
            s.run("layer.addData", &json!({"path":path})).unwrap();
        }
        let overview = raster(&s, "values").preview_ok("zonal test input").unwrap().overview;
        assert_eq!(overview, held.then_some((SIDE, SIDE)));
        let p = json!({"raster":"values","polygons":"Zones","output":"Stats","bands":"1,2","stats":"count,mean,min,max,sum,stddev"});
        let mark = s.notice_mark();
        let old = crate::cmd::in_blocks::AFFORDS.with(|limit| limit.replace(budget));
        let result = rustgis_data::threads::within_share(threads, usize::MAX, || s.run("gp.zonalStats", &p));
        crate::cmd::in_blocks::AFFORDS.with(|limit| limit.set(old));
        result.unwrap();
        let losses: Vec<_> = s.notices_since(mark).iter().filter_map(|n| n.loss()).collect();
        assert!(losses.contains(&rustgis_data::loss::LossCode::DroppedGeometry), "{:?}", said(&s, mark));
        let ds = &s.map().layer_by_name("Stats").unwrap().dataset;
        assert_eq!(ds.features.len(), 3);
        assert!(ds.fields.iter().any(|f| f.name.ends_with("_stddev")));
        (
            ds.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>(),
            (0..ds.features.len())
                .map(|i| ds.features.row(i).unwrap().values().map(|v| v.to_value()).collect::<Vec<_>>())
                .collect::<Vec<_>>(),
        )
    };
    let (fields, whole) = run(false, 1, None);
    assert_eq!((fields.clone(), whole.clone()), run(true, 1, None));
    // Three columns of 512x512 two-band tiles cost over 24 MiB. Force a split
    // while allowing two tile columns and a whole tile row per read.
    let budget = Some(18 << 20);
    let (split_fields, split) = run(true, 1, budget);
    assert_eq!(split_fields, fields);
    assert_eq!((split_fields, split.clone()), run(true, 4, budget));
    for (whole_row, split_row) in whole.iter().zip(&split) {
        for ((field, expected), actual) in fields.iter().zip(whole_row).zip(split_row) {
            if let (rustgis_data::Value::Float(expected), rustgis_data::Value::Float(actual)) = (expected, actual) {
                let tolerance = if ["_sum", "_mean", "_stddev"].iter().any(|suffix| field.ends_with(*suffix)) {
                    1e-10 * expected.abs().max(1.0)
                } else {
                    0.0
                };
                assert!((expected - actual).abs() <= tolerance, "{field}: expected {expected}, got {actual}");
            } else {
                assert_eq!(expected, actual, "{field}");
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn clip_and_zonal_blocks_use_the_held_overview_for_strips() {
    let d = dir("clip-zonal-striped");
    let path = d.join("striped.tif");
    let grid = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.01, pixel_height: -0.01 };
    let source = Raster::new("striped", 100, 100, vec![vec![7.0; 10_000]], grid, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    std::fs::write(&path, rustgis_data::raster::geotiff::write(&source, 0).unwrap()).unwrap();
    let grid = GeoTransform { pixel_width: 0.02, pixel_height: -0.02, ..grid };
    let mut overview = Raster::new("striped", 50, 50, vec![vec![7.0; 2500]], grid, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    overview.overview = Some((100, 100));
    overview.set_embedded_source_revision(rustgis_data::raster::FileRevision::capture(&std::fs::metadata(&path).unwrap()).unwrap());
    overview.source = Some(path.display().to_string());
    for in_place in [false, true] {
        let mut s = Session::new(Project::default());
        let layer = if in_place {
            rustgis_map::RasterLayer::tiled_file(overview.clone(), path.to_string_lossy())
        } else {
            rustgis_map::RasterLayer::from_path(overview.clone(), path.to_string_lossy())
        };
        s.map_mut().add_raster("striped", layer);
        block_zones(&mut s);
        let clip = json!({"layer":"striped","operation":"clip","extent":[10.0,45.0,11.0,46.0],"name":"result"});
        let mark = s.notice_mark();
        let got = s.run("raster.process", &clip).unwrap();
        assert!(got.get("path").is_none());
        let got = raster(&s, "result").preview_ok("striped clip").unwrap();
        assert_eq!((got.width, got.height, got.transform), (50, 50, grid));
        assert!(said(&s, mark).iter().any(|note| note.contains("50 × 50 overview")));

        let mark = s.notice_mark();
        s.run("gp.zonalStats", &json!({"raster":"striped","polygons":"Zones","output":"stats"})).unwrap();
        assert!(said(&s, mark).iter().any(|note| note.contains("50 × 50 overview")));
        let ds = &s.map().layer_by_name("stats").unwrap().dataset;
        let count = ds.fields.iter().position(|f| f.name.ends_with("_count")).unwrap();
        assert!(matches!(ds.value(0, count), rustgis_data::ValueRef::Int(n) if (1..2500).contains(&n)));
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn clip_raster_blocks_palette_and_integer_nodata() {
    use rustgis_data::raster::{ExportOptions, PixelType, cogwrite};
    let d = dir("clip-blocks-nodata");
    const SIDE: u32 = 1536;
    let cell = 1.0 / f64::from(SIDE);
    let grid = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: cell, pixel_height: -cell };
    for palette in [false, true] {
        let name = if palette { "palette" } else { "integer" };
        let path = d.join(format!("{name}.tif"));
        let color = if palette { ColorHint::Palette(vec![[0, 0, 0, 255]; 256]) } else { ColorHint::Gray };
        let data = vec![2.0; (SIDE * SIDE) as usize];
        let input = Raster::new(name, SIDE, SIDE, vec![data], grid, Crs::LonLat, None, color, "UInt8").unwrap();
        if palette {
            cogwrite::write_file(&input, 0, &path).unwrap();
        } else {
            let options = ExportOptions { data_type: Some(PixelType::UInt8), nodata: None };
            cogwrite::write_file_as(&input, 0, options, &path).unwrap();
        }
        let mut s = Session::new(Project::default());
        s.path = Some(d.join("Survey.rgis"));
        block_zones(&mut s);
        {
            let _held = HeldWhole::at(100_000);
            s.run("layer.addData", &json!({"path":path})).unwrap();
        }
        assert!(raster(&s, name).tiled, "{name}: {:?}", said(&s, 0));
        assert_eq!(raster(&s, name).preview_ok("clip test input").unwrap().overview, Some((SIDE, SIDE)));
        let p = json!({"layer":name,"operation":"clip","polygon":"Zones","name":format!("{name} clip")});
        crate::cmd::gp::PART_SAMPLES.with(|cap| cap.set(Some(42_000)));
        let result = s.run("raster.process", &p);
        crate::cmd::gp::PART_SAMPLES.with(|cap| cap.set(None));
        let result = result.unwrap();
        let path = std::path::Path::new(result["path"].as_str().unwrap());
        let output = rustgis_data::raster::read_path(path).unwrap();
        assert_eq!(output.data_type, if palette { "UInt8" } else { "Float32" });
        assert_eq!(matches!(output.color, ColorHint::Palette(_)), palette);
        assert_eq!(output.value(0, 0, 0), Some(2.0));
        assert_eq!(output.value(0, i64::from(output.width) - 1, 0), None);
        if palette {
            assert_eq!(output.nodata, Some(0.0));
        }

        use rustgis_data::raster::gdal;
        if !gdal::test_runs().unwrap() {
            continue;
        }
        let read =
            std::process::Command::new(rustgis_data::source::gdal::program("gdalinfo").unwrap()).arg("-json").arg(path).output().unwrap();
        assert!(read.status.success(), "{}", String::from_utf8_lossy(&read.stderr));
        let info: Value = serde_json::from_slice(&read.stdout).unwrap();
        assert_eq!(info["size"], json!([output.width, output.height]));
        assert_eq!(info["bands"][0]["type"], if palette { "Byte" } else { "Float32" });
        assert_eq!(info["bands"][0]["noDataValue"].as_f64().map(|v| v as f32), output.nodata.map(|v| v as f32));
        let xyz = std::process::Command::new(rustgis_data::source::gdal::program("gdal_translate").unwrap())
            .args(["-q", "-of", "XYZ", "-srcwin", "0", "0", "1", "1"])
            .arg(path)
            .arg("/vsistdout/")
            .output()
            .unwrap();
        assert!(xyz.status.success(), "{}", String::from_utf8_lossy(&xyz.stderr));
        assert_eq!(String::from_utf8_lossy(&xyz.stdout).split_whitespace().last(), Some("2"));
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn clip_and_zonal_raster_blocks_cancel_before_applying() {
    let d = dir("clip-zonal-cancel");
    let path = checkerboard(&d);
    let mut s = Session::new(Project::default());
    s.path = Some(d.join("Survey.rgis"));
    block_zones(&mut s);
    {
        let _held = HeldWhole::at(1_000_000);
        s.run("layer.addData", &json!({"path":path})).unwrap();
    }
    let p = json!({"layer":"checks","operation":"clip","extent":[10.0,45.0,11.0,46.0],"name":"Cancelled clip"});
    crate::cmd::gp::PART_SAMPLES.with(|cap| cap.set(Some(220_000)));
    let control = rustgis_analysis::control::Control::cancelled_at_look(250);
    let run = crate::cmd::workflows::raster_start(&mut s, "raster.process", &p).unwrap();
    let ran = run.run(&control).map(|_| ());
    crate::cmd::gp::PART_SAMPLES.with(|cap| cap.set(None));
    assert!(ran.unwrap_err().contains("cancelled"));
    assert!(!d.join("Survey.rgis.data").exists());

    let control = rustgis_analysis::control::Control::cancelled_at_look(300);
    let p = json!({"raster":"checks","polygons":"Zones","output":"Cancelled zones"});
    let ran = crate::cmd::gp::run_tool_with(&mut s, "zonalStats", &p, &control);
    assert!(ran.unwrap_err().contains("cancelled"));
    assert!(s.map().layer_by_name("Cancelled zones").is_none());
}
