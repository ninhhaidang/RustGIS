//! A page drawn on a copy of the maps notes things in the copy's layers: they are said once by
//! the session, as the map view's own reads are (#3253).

use super::*;
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};

struct Dir(std::path::PathBuf);

impl Dir {
    fn new(tag: &str) -> Dir {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("rustgis-page-noted-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A Shapefile of two points with a date field, `bad` writing a day that doesn't exist. Called
/// again, it writes the files back.
fn shapefile(dir: &Dir, bad: bool) -> std::path::PathBuf {
    let mut ds = Dataset::new("permits", GeometryType::Point, vec![Field::new("issued", FieldType::Date)]);
    for (i, day) in ["2026-03-05", "1999-12-31"].into_iter().enumerate() {
        ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(i as f64, 1.0))), vec![V::parse(day, FieldType::Date)]);
    }
    let shp = dir.0.join("permits.shp");
    rustgis_data::io::write_path(&ds, &shp).unwrap();
    if bad {
        let dbf = shp.with_extension("dbf");
        let mut table = std::fs::read(&dbf).unwrap();
        let at = table.windows(8).position(|w| w == b"19991231").unwrap();
        table[at..at + 8].copy_from_slice(b"20260230");
        std::fs::write(&dbf, table).unwrap();
    }
    shp
}

fn streamed(path: &std::path::Path) -> Session {
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    s
}

fn read(maps: &mut [rustgis_map::Map]) {
    maps[0].sync_sources(&rustgis_geom::Extent::new(-180.0, -90.0, 180.0, 90.0), 1000.0, true);
}

/// Reads a view 0.2° wide and high from `west`: too small to hold the whole layer, so a failed
/// read is tried again by a view past it.
fn read_at(maps: &mut [rustgis_map::Map], west: f64) {
    maps[0].sync_sources(&rustgis_geom::Extent::new(west, 0.9, west + 0.2, 1.1), 1000.0, true);
}

fn said(s: &Session, mark: u64, part: &str) -> usize {
    s.notices_since(mark).iter().filter(|n| n.text.contains(part)).count()
}

#[test]
fn dates_a_copy_could_not_read_are_said_once() {
    for (bad, times) in [(true, 1), (false, 0)] {
        let dir = Dir::new("dates");
        let mut s = streamed(&shapefile(&dir, bad));
        let mark = s.notice_mark();
        let mut copy = s.page_maps();
        for _ in 0..3 {
            read(copy.maps_mut());
            s.land_noted(&mut copy);
        }
        assert_eq!(said(&s, mark, "aren't dates"), times, "bad: {bad}");
        // The map view's own read of the same rows, and the next page's copy, say nothing more.
        read(&mut s.project.maps);
        s.notice_landed_rasters();
        let mut next = s.page_maps();
        read(next.maps_mut());
        s.land_noted(&mut next);
        assert_eq!(said(&s, mark, "aren't dates"), times, "bad: {bad}");
    }
}

#[test]
fn dates_a_copy_read_of_a_source_the_map_view_had_not_opened_are_said() {
    let dir = Dir::new("unopened");
    let saved = streamed(&shapefile(&dir, true));
    let project: Project = serde_json::from_value(serde_json::to_value(&saved.project).unwrap()).unwrap();
    let mut s = Session::new(project);
    assert!(!s.project.maps[0].layers[0].source.as_ref().unwrap().is_open());
    let mark = s.notice_mark();
    let mut copy = s.page_maps();
    read(copy.maps_mut());
    s.land_noted(&mut copy);
    assert_eq!(said(&s, mark, "aren't dates"), 1);
    read(&mut s.project.maps);
    s.notice_landed_rasters();
    assert_eq!(said(&s, mark, "aren't dates"), 1);
}

#[test]
fn a_source_that_fails_on_a_copy_is_said_once() {
    let dir = Dir::new("failed");
    let shp = shapefile(&dir, false);
    let mut s = streamed(&shp);
    std::fs::remove_file(&shp).unwrap();
    std::fs::remove_file(shp.with_extension("dbf")).unwrap();
    let mark = s.notice_mark();
    let mut copy = s.page_maps();
    for _ in 0..3 {
        read_at(copy.maps_mut(), 0.4);
        s.land_noted(&mut copy);
    }
    assert!(copy.maps_mut()[0].layers[0].source.as_ref().unwrap().error.is_some(), "the copy's read should fail");
    assert_eq!(said(&s, mark, "permits.shp"), 1);
    read_at(&mut s.project.maps, 0.4);
    s.notice_landed_rasters();
    assert_eq!(said(&s, mark, "permits.shp"), 1);
    // The file back, a copy's read that works clears the failure the map's layer kept.
    shapefile(&dir, false);
    let mut copy = s.page_maps();
    read_at(copy.maps_mut(), 100.0);
    s.land_noted(&mut copy);
    assert_eq!(s.project.maps[0].layers[0].source.as_ref().unwrap().error, None);
}

#[test]
fn a_copy_gives_back_nothing_the_maps_layer_had_still_to_say_when_it_was_made() {
    let dir = Dir::new("pending");
    let shp = shapefile(&dir, false);
    let mut s = streamed(&shp);
    std::fs::remove_file(&shp).unwrap();
    std::fs::remove_file(shp.with_extension("dbf")).unwrap();
    read_at(&mut s.project.maps, 0.4);
    // The failure isn't said yet when the copy is made, and the layer recovers before it lands.
    let mut copy = s.page_maps();
    shapefile(&dir, false);
    read_at(&mut s.project.maps, 100.0);
    let mark = s.notice_mark();
    s.land_noted(&mut copy);
    assert_eq!(s.project.maps[0].layers[0].source.as_ref().unwrap().error, None);
    assert_eq!(said(&s, mark, "permits.shp"), 0);
}

#[test]
fn a_kept_copy_that_fails_again_after_the_layer_recovered_is_said_again() {
    let dir = Dir::new("again");
    let shp = shapefile(&dir, false);
    let mut s = streamed(&shp);
    let remove = || {
        std::fs::remove_file(&shp).unwrap();
        std::fs::remove_file(shp.with_extension("dbf")).unwrap();
    };
    remove();
    let mut copy = s.page_maps();
    read_at(copy.maps_mut(), 0.4);
    s.land_noted(&mut copy);
    shapefile(&dir, false);
    read_at(&mut s.project.maps, 100.0);
    assert_eq!(s.project.maps[0].layers[0].source.as_ref().unwrap().error, None);
    remove();
    let mark = s.notice_mark();
    read_at(copy.maps_mut(), 1.4);
    s.land_noted(&mut copy);
    assert!(s.project.maps[0].layers[0].source.as_ref().unwrap().error.is_some());
    assert_eq!(said(&s, mark, "permits.shp"), 1);
}

#[test]
fn a_copy_that_reads_well_leaves_a_failure_the_layer_had_after_it_was_made() {
    let dir = Dir::new("later");
    let shp = shapefile(&dir, false);
    let mut s = streamed(&shp);
    let mut copy = s.page_maps();
    read_at(copy.maps_mut(), 100.0);
    std::fs::remove_file(&shp).unwrap();
    std::fs::remove_file(shp.with_extension("dbf")).unwrap();
    read_at(&mut s.project.maps, 0.4);
    s.notice_landed_rasters();
    s.land_noted(&mut copy);
    assert!(s.project.maps[0].layers[0].source.as_ref().unwrap().error.is_some());
}

#[test]
fn a_failure_the_layer_had_still_to_say_is_said_beside_the_copys() {
    let dir = Dir::new("both");
    let shp = shapefile(&dir, false);
    let mut s = streamed(&shp);
    let mut copy = s.page_maps();
    std::fs::remove_file(&shp).unwrap();
    std::fs::remove_file(shp.with_extension("dbf")).unwrap();
    read_at(copy.maps_mut(), 0.4);
    // The map view's own read, after the copy's, failed otherwise.
    let live = "the connection was reset";
    s.project.maps[0].layers[0].source.as_mut().unwrap().error = Some(live.into());
    let copied = copy.maps_mut()[0].layers[0].source.as_ref().unwrap().error.clone().unwrap();
    assert_ne!(live, copied, "the two reads should fail differently");
    let mark = s.notice_mark();
    s.land_noted(&mut copy);
    let code = rustgis_data::error::ErrorCode::from_message(&copied).unwrap();
    let detail = copied.strip_prefix(&format!("[{}] ", code.spec().id)).unwrap();
    assert_eq!(said(&s, mark, live), 1);
    let copied_notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains(detail)).collect();
    assert_eq!(copied_notices.len(), 1);
    assert_eq!(rustgis_data::error::ErrorCode::from_message(&copied_notices[0].text), Some(code));
}

#[test]
fn nothing_is_taken_from_a_copy_read_before_the_file_was_written() {
    let dir = Dir::new("written");
    let mut s = streamed(&shapefile(&dir, true));
    let mut copy = s.page_maps();
    read(copy.maps_mut());
    // As a write to the file leaves a source it keeps open (`gpkg::reset_sources`).
    command(&mut s, |s| {
        let source = s.project.maps[0].layers[0].source.as_mut().unwrap();
        source.forget_read_notes();
        source.reset();
    });
    let mark = s.notice_mark();
    // Nothing lands because the command moved the project's revision on past the copy's; the
    // notes forgotten above are what the next copy's read says again.
    s.land_noted(&mut copy);
    assert_eq!(said(&s, mark, "aren't dates"), 0);
}

/// A change a command makes, as far as a copy of the maps can tell.
fn command(s: &mut Session, change: impl FnOnce(&mut Session)) {
    s.guarded("change", true, |s| {
        change(s);
        Ok(Value::Null)
    })
    .unwrap();
}

/// Draws a new copy of the maps and lands it.
fn page(s: &mut Session) {
    let mut copy = s.page_maps();
    read(copy.maps_mut());
    s.land_noted(&mut copy);
}

#[test]
fn nothing_noted_is_taken_from_a_copy_made_before_a_write_that_was_undone() {
    let dir = Dir::new("undone");
    let mut s = streamed(&shapefile(&dir, true));
    let mut copy = s.page_maps();
    read(copy.maps_mut());
    command(&mut s, |s| {
        let source = s.project.maps[0].layers[0].source.as_mut().unwrap();
        source.forget_read_notes();
        source.reset();
    });
    assert!(s.undo());
    let mark = s.notice_mark();
    s.land_noted(&mut copy);
    assert_eq!(said(&s, mark, "aren't dates"), 0);
    page(&mut s);
    assert_eq!(said(&s, mark, "aren't dates"), 1);
}

#[test]
fn a_copy_made_before_a_command_gives_back_nothing() {
    let dir = Dir::new("stale-open");
    let saved = streamed(&shapefile(&dir, true));
    let project: Project = serde_json::from_value(serde_json::to_value(&saved.project).unwrap()).unwrap();
    let mut s = Session::new(project);
    let mut copy = s.page_maps();
    read(copy.maps_mut());
    command(&mut s, |_| {});
    let mark = s.notice_mark();
    s.land_noted(&mut copy);
    assert!(!s.project.maps[0].layers[0].source.as_ref().unwrap().is_open());
    assert_eq!(said(&s, mark, "aren't dates"), 0);
    page(&mut s);
    assert_eq!(said(&s, mark, "aren't dates"), 1);
}

#[test]
fn a_copys_working_read_leaves_a_failure_that_came_back_since_it_was_made() {
    let dir = Dir::new("came-back");
    let shp = shapefile(&dir, false);
    let mut s = streamed(&shp);
    let remove = || {
        std::fs::remove_file(&shp).unwrap();
        std::fs::remove_file(shp.with_extension("dbf")).unwrap();
    };
    remove();
    read_at(&mut s.project.maps, 0.4);
    s.notice_landed_rasters();
    let mut copy = s.page_maps();
    shapefile(&dir, false);
    read_at(&mut s.project.maps, 100.0);
    remove();
    read_at(&mut s.project.maps, 1.4);
    s.notice_landed_rasters();
    shapefile(&dir, false);
    read_at(copy.maps_mut(), -100.0);
    s.land_noted(&mut copy);
    assert!(s.project.maps[0].layers[0].source.as_ref().unwrap().error.is_some());
}

#[test]
fn nothing_is_taken_from_a_copy_of_a_source_opened_anew_since() {
    let dir = Dir::new("reopened");
    let mut s = streamed(&shapefile(&dir, true));
    let mut copy = s.page_maps();
    read(copy.maps_mut());
    let layer = &mut s.project.maps[0].layers[0];
    let fields = layer.dataset.fields.clone();
    layer.source.as_mut().unwrap().reopen(&fields).unwrap();
    let mark = s.notice_mark();
    s.land_noted(&mut copy);
    assert_eq!(said(&s, mark, "aren't dates"), 0);
}

/// A project of one streamed layer with a ring whose area is ambiguous, labelled with it.
fn polar(dir: &Dir) -> Session {
    let path = dir.0.join("polar.geojson");
    std::fs::write(
        &path,
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Polygon","coordinates":[[[-180,90],[180,90],[-90,-90],[90,-80],[-180,90]]]}}]}"#,
    )
    .unwrap();
    let mut s = streamed(&path);
    s.project.maps[0].layers[0].labels.default.by.text = Some("$area".into());
    s
}

#[test]
fn ambiguous_areas_a_copy_read_first_arent_said_again_by_the_map_view() {
    let dir = Dir::new("areas-then-view");
    let mut s = polar(&dir);
    // The map view holds no window yet, as when only the page has drawn the layer.
    s.notice_landed_rasters();
    s.project.maps[0].layers[0].source.as_mut().unwrap().reset();
    let mark = s.notice_mark();
    let mut copy = s.page_maps();
    read(copy.maps_mut());
    s.land_noted(&mut copy);
    assert_eq!(said(&s, mark, "area is ambiguous"), 1);
    read(&mut s.project.maps);
    s.notice_landed_rasters();
    assert_eq!(s.project.maps[0].layers[0].source.as_ref().unwrap().error, None);
    assert_eq!(said(&s, mark, "area is ambiguous"), 1);
}

#[test]
fn ambiguous_areas_in_a_window_a_copy_read_are_said_once() {
    let dir = Dir::new("areas");
    let mut s = polar(&dir);
    let mark = s.notice_mark();
    for _ in 0..2 {
        let mut copy = s.page_maps();
        for _ in 0..2 {
            read(copy.maps_mut());
            s.land_noted(&mut copy);
        }
    }
    assert_eq!(said(&s, mark, "area is ambiguous"), 1);
}

/// Draws the first layout on the copy's maps, as the Layout view does.
fn draw(s: &Session, copy: &mut crate::cmd::layout::PageMaps) {
    let layout = s.project.layouts[0].clone();
    crate::render::layout::render_preview(&layout, copy.maps_mut(), 48.0, &Default::default()).unwrap();
}

/// A session with a layout of one map frame over UTM 17N points at `places`.
fn utm(dir: &Dir, places: &[&str]) -> Session {
    let features: Vec<String> = places
        .iter()
        .map(|c| format!(r#"{{"type":"Feature","properties":{{}},"geometry":{{"type":"Point","coordinates":{c}}}}}"#))
        .collect();
    let path = dir.0.join("utm.geojson");
    let text = format!(
        r#"{{"type":"FeatureCollection","crs":{{"type":"name","properties":{{"name":"EPSG:32617"}}}},"features":[{}]}}"#,
        features.join(",")
    );
    std::fs::write(&path, text).unwrap();
    let mut s = Session::new(Project::default());
    // A Web Mercator map, which draws the points through longitude/latitude.
    s.project.crs_from_first_layer = false;
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    s
}

const NEAR: [&str; 2] = ["[500000,4649776]", "[500100,4649776]"];
const FAR: [&str; 3] = ["[500000,4649776]", "[1e9,0]", "[500100,4649776]"];

#[test]
fn places_a_copys_drawing_couldnt_give_are_said_once() {
    for (places, times) in [(&FAR[..], 1), (&NEAR[..], 0)] {
        let dir = Dir::new("unplaced");
        let mut s = utm(&dir, places);
        let mark = s.notice_mark();
        let mut copy = s.page_maps();
        for _ in 0..3 {
            draw(&s, &mut copy);
            s.land_noted(&mut copy);
        }
        let part = "can't be given in longitude/latitude";
        assert_eq!(said(&s, mark, part), times, "places: {places:?}");
        let lost = Some(rustgis_data::loss::LossCode::DroppedGeometry);
        assert_eq!(s.notices_since(mark).iter().filter(|n| n.loss() == lost).count(), times, "places: {places:?}");
        let mut next = s.page_maps();
        draw(&s, &mut next);
        s.land_noted(&mut next);
        assert_eq!(said(&s, mark, part), times, "places: {places:?}");
    }
}

#[test]
fn geometry_a_copy_projected_is_kept_by_the_maps_layer() {
    let dir = Dir::new("cache");
    let mut s = utm(&dir, &NEAR);
    let mut copy = s.page_maps();
    draw(&s, &mut copy);
    let before = s.project.maps[0].layers[0].view_cache_bytes();
    s.land_noted(&mut copy);
    assert!(s.project.maps[0].layers[0].view_cache_bytes() > before);
}

#[test]
fn a_copy_made_before_a_command_gives_no_geometry_or_places() {
    let dir = Dir::new("stale-cache");
    let mut s = utm(&dir, &FAR);
    let mut copy = s.page_maps();
    draw(&s, &mut copy);
    command(&mut s, |_| {});
    let before = s.project.maps[0].layers[0].view_cache_bytes();
    let mark = s.notice_mark();
    s.land_noted(&mut copy);
    assert_eq!(s.project.maps[0].layers[0].view_cache_bytes(), before);
    assert_eq!(said(&s, mark, "longitude/latitude"), 0);
}

/// A raster read in place whose overview lands when `done` is called. The reader is the whole
/// process's: each call's takes its own address alone, hands any other to
/// `cog::raster::overview` (the one `Session::new` installs), and is set again should another
/// test's session have put that one back before the layer asked for its read.
fn reading(s: &mut Session) -> rustgis_map::raster::InPlaceRead {
    static CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let address = format!("https://page-landed-{call}.invalid/scene.tif");
    let held = std::sync::Arc::new(std::sync::Mutex::new(None));
    for _ in 0..100 {
        let (keep, own) = (held.clone(), address.clone());
        rustgis_map::raster::set_in_place_reader(move |asked, done| {
            if asked == own {
                *keep.lock().unwrap() = Some(done);
            } else {
                crate::render::rustgis_tiles::cog::raster::overview(asked, done);
            }
        });
        let layer = rustgis_map::raster::RasterLayer::opening_in_place(address.clone());
        if let Some(done) = held.lock().unwrap().take() {
            s.map_mut().add_raster("Scene".to_string(), layer);
            return done;
        }
    }
    panic!("the raster layer never asked the reader for its overview");
}

#[test]
fn a_landed_raster_read_reaches_the_maps_layer_whatever_the_copys_age() {
    for stale in [false, true] {
        let mut s = Session::new(Project::default());
        let done = reading(&mut s);
        let mut copy = s.page_maps();
        if stale {
            command(&mut s, |_| {});
        }
        let gt = rustgis_data::raster::GeoTransform { origin_x: 0.0, origin_y: 4.0, pixel_width: 1.0, pixel_height: -1.0 };
        let crs = rustgis_data::raster::Crs::LonLat;
        let color = rustgis_data::raster::ColorHint::Gray;
        let raster = rustgis_data::raster::Raster::new("dem", 4, 4, vec![vec![1.0; 16]], gt, crs, None, color, "Float32");
        done(Ok(raster.unwrap()));
        read(copy.maps_mut());
        s.land_noted(&mut copy);
        assert!(s.project.maps[0].layers[0].raster.as_ref().unwrap().data.is_some(), "stale: {stale}");
    }
}

#[test]
fn a_raster_read_that_failed_is_said_once() {
    let mut s = Session::new(Project::default());
    let done = reading(&mut s);
    let mark = s.notice_mark();
    let mut copy = s.page_maps();
    done(Err("no such overview".into()));
    for _ in 0..2 {
        read(copy.maps_mut());
        s.land_noted(&mut copy);
    }
    assert_eq!(said(&s, mark, "no such overview"), 1);
}

#[test]
fn lost_places_and_undrawn_layers_are_coded_on_the_page_and_in_an_export() {
    use rustgis_data::loss::LossCode;
    let cases: [(&[&str], bool, Option<&str>); 3] =
        [(&FAR, false, Some("drawn without it")), (&NEAR, true, Some("aren't drawn")), (&NEAR, false, None)];
    for (places, unconvertible, export_says) in cases {
        let dir = Dir::new("coded");
        let mut s = utm(&dir, places);
        if unconvertible {
            s.project.maps[0].layers[0].dataset.held_in = rustgis_data::raster::Crs::Epsg(1);
        }
        let lost = |s: &Session, mark: u64, part: &str| {
            s.notices_since(mark)
                .iter()
                .filter(|n| n.text.contains(part) && n.loss() == Some(LossCode::DroppedGeometry))
                // The sentence and the layer named in it are templates.
                .filter(|n| {
                    let t = n.translated(|key, args| format!("t:{key}|{}", args.iter().map(|(_, v)| *v).collect::<String>()));
                    t.is_some_and(|said| said.starts_with("t:") && said.contains("t:map '"))
                })
                .count()
        };
        let mark = s.notice_mark();
        let mut copy = s.page_maps();
        draw(&s, &mut copy);
        s.land_noted(&mut copy);
        let page = usize::from(export_says.is_some());
        assert_eq!(lost(&s, mark, "longitude/latitude"), page, "page: {places:?} {unconvertible}");
        let path = dir.0.join("out.png");
        let mark = s.notice_mark();
        s.run("share.exportMap", &json!({"path": path.display().to_string(), "width": 160, "height": 100})).unwrap();
        assert_eq!(lost(&s, mark, "out.png"), page, "export: {places:?} {unconvertible}");
        if let Some(part) = export_says {
            assert_eq!(lost(&s, mark, part), 1, "export: {places:?} {unconvertible}");
        }
    }
}
