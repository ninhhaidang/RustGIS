//! Convert To Annotation puts each point where the label was placed (#4178).

use super::*;
use rustgis_data::Geometry;

/// Each placed label (centre of its text) in the command's view, with its text.
fn placed(s: &Session, layer: &str) -> Vec<(String, (f32, f32))> {
    let mut map = s.map().detached();
    let id = map.layer_by_name(layer).unwrap().id;
    map.layer_mut(id).unwrap().labels.enabled = true;
    let (width, height) = s.view_size;
    let view = rustgis_render::View { width, height, pixels_per_point: 1.0, camera: map.camera, sky: false };
    let frame = rustgis_render::render_offscreen(&mut map, &view).expect("a frame");
    frame.keyed_labels().filter(|(k, _)| k.0 == id).map(|(_, l)| (l.text.clone(), (l.center_x(), l.y))).collect()
}

/// The annotation's points on the command's view, by their text.
fn points(s: &Session, layer: &str) -> Vec<(String, (f32, f32))> {
    let map = s.map();
    let ds = &map.layer_by_name(layer).unwrap().dataset;
    let (w, h) = s.view_size;
    let text = ds.field_index("TEXT").unwrap();
    ds.features
        .rows()
        .enumerate()
        .map(|(row, f)| {
            let Some(shape) = f.geometry() else { panic!("a point") };
            let Geometry::Point(c) = &*shape else { panic!("a point") };
            let (x, y) = map.camera.to_screen(map.to_map(*c).expect("on the map"), w, h);
            (ds.value(row, text).to_string(), (x as f32, y as f32))
        })
        .collect()
}

fn near(a: (f32, f32), b: (f32, f32)) -> bool {
    (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5
}

/// How many labels were placed; each must have its annotation point.
fn assert_on_labels(s: &Session, placed: &[(String, (f32, f32))], annotation: &str) -> usize {
    let points = points(s, annotation);
    for (text, want) in placed {
        assert!(points.iter().any(|(t, at)| t == text && near(*at, *want)), "{text}: no point at its label, {want:?}");
    }
    placed.len()
}

fn moved_loss(s: &Session, mark: u64) -> bool {
    s.notices_since(mark).iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::ChangedPosition))
}

fn said(s: &Session, mark: u64, what: &str) -> bool {
    s.notices_since(mark).iter().any(|n| n.text.contains(what))
}

#[test]
fn points_are_put_where_the_labels_were_placed() {
    let mut s = world();
    s.run("labels.placement", &json!({"layer": "Cities", "otherPositions": true, "callout": true})).unwrap();
    let before = placed(&s, "Cities");
    let mark = s.notice_mark();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    assert!(assert_on_labels(&s, &before, "Cities Annotation") > 0);
    let notices = s.notices_since(mark);
    let note = notices.iter().find(|n| n.text.contains("placed at 1:")).expect("the scale is said");
    assert_eq!(note.loss(), None);
}

#[test]
fn a_label_not_placed_stays_at_its_label_point_and_is_said() {
    let mut s = world();
    let before = placed(&s, "Cities");
    let total = s.map().layer_by_name("Cities").unwrap().dataset.features.len();
    assert!(before.len() < total, "the sample leaves some cities unlabelled in this view");
    let mark = s.notice_mark();
    let out = s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    assert_eq!(out["annotations"], total);
    assert!(said(&s, mark, "weren't placed"));
    // Centred on their label point, not where the map draws such a label.
    assert!(moved_loss(&s, mark));
}

#[test]
fn a_label_moved_by_hand_stays_where_it_was_put() {
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let ds = &s.map().layer(id).unwrap().dataset;
    let first = ds.features.rows().next().unwrap().id();
    let name = ds.value(0, ds.field_index(&s.map().layer(id).unwrap().labels.default.field).unwrap()).to_string();
    s.map_mut().layer_mut(id).unwrap().labels.default.move_label(first, Some([10.0, 20.0]));
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    let at = points(&s, "Cities Annotation").into_iter().find(|(t, _)| *t == name).unwrap().1;
    let (w, h) = s.view_size;
    let (x, y) = s.map().camera.to_screen(s.map().to_map(rustgis_geom::Coord::new(10.0, 20.0)).unwrap(), w, h);
    assert!(near(at, (x as f32, y as f32)));
}

#[test]
fn paused_labels_are_said_when_converting() {
    let mut s = world();
    s.map_mut().label_display.paused = true;
    let mark = s.notice_mark();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    assert!(said(&s, mark, "paused"));
}

#[test]
fn a_tilted_view_is_refused() {
    let mut s = world();
    s.map_mut().camera.pitch = 30.0;
    let e = s.run("labels.convert", &json!({"layer": "Cities"})).unwrap_err();
    assert!(e.contains("tilted"), "{e}");
    assert!(s.map().layer_by_name("Cities Annotation").is_none());
}

#[test]
fn each_class_takes_its_own_labels_places() {
    let mut s = world();
    s.run("labels.class.add", &json!({"layer": "Cities", "name": "Big", "where": "pop_max > 5000000"})).unwrap();
    s.run("labels.placement", &json!({"layer": "Cities", "class": "Big", "position": "below"})).unwrap();
    let before = placed(&s, "Cities");
    // Those of Big, the first class.
    let (width, height) = s.view_size;
    let mut map = s.map().detached();
    let id = map.layer_by_name("Cities").unwrap().id;
    map.layer_mut(id).unwrap().labels.enabled = true;
    let view = rustgis_render::View { width, height, pixels_per_point: 1.0, camera: map.camera, sky: false };
    let frame = rustgis_render::render_offscreen(&mut map, &view).expect("a frame");
    let of_big: Vec<(f32, f32)> = frame.keyed_labels().filter(|(k, _)| k.0 == id && k.2 == 0).map(|(_, l)| (l.center_x(), l.y)).collect();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    assert!(assert_on_labels(&s, &before, "Cities Annotation") > 0);
    // Each point is at a label of its own class.
    let ds = &s.map().layer_by_name("Cities Annotation").unwrap().dataset;
    let class = ds.field_index("CLASS").unwrap();
    let big: Vec<(f32, f32)> = points(&s, "Cities Annotation")
        .into_iter()
        .enumerate()
        .filter(|(row, _)| ds.value(*row, class).to_string() == "Big")
        .map(|(_, p)| p.1)
        .collect();
    assert!(!of_big.is_empty() && of_big.iter().all(|a| big.iter().any(|b| near(*a, *b))));
}

#[test]
fn the_annotation_draws_its_labels_where_they_were_despite_an_offset() {
    let mut s = world();
    s.run("labels.placement", &json!({"layer": "Cities", "offset": [12, -8]})).unwrap();
    let before = placed(&s, "Cities");
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    let after = placed(&s, "Cities Annotation");
    // Collisions may leave some out of either, but none drawn in both has moved.
    let moved: Vec<_> = after
        .iter()
        .filter(|(t, to)| before.iter().any(|(u, _)| t == u) && !before.iter().any(|(u, at)| t == u && near(*at, *to)))
        .collect();
    assert!(!after.is_empty(), "the annotation draws its labels");
    assert!(moved.is_empty(), "{moved:?}");
}

#[test]
fn on_a_turned_map_angles_stay_the_maps() {
    let mut s = world();
    s.run("labels.by", &json!({"layer": "Cities", "angle": "30"})).unwrap();
    s.map_mut().camera.bearing = 40.0;
    let before = placed(&s, "Cities");
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    let a = s.map().layer_by_name("Cities Annotation").unwrap();
    let i = a.dataset.field_index("ANGLE").unwrap();
    for row in 0..a.dataset.features.len() {
        assert_eq!(a.dataset.value(row, i).as_f64(), Some(30.0), "row {row}");
    }
    assert!(assert_on_labels(&s, &before, "Cities Annotation") > 0);
}

#[test]
fn a_layer_read_in_place_is_converted_where_its_labels_go() {
    let dir = std::env::temp_dir().join(format!("rustgis-4178-{}-{}", std::process::id(), line!()));
    std::fs::create_dir_all(&dir).unwrap();
    let point = |name: &str, lon: f64, lat: f64| json!({"type": "Feature", "properties": {"name": name}, "geometry": {"type": "Point", "coordinates": [lon, lat]}});
    let path = dir.join("places.geojson");
    let features = vec![point("Lima", -77.0, -12.0), point("Oslo", 10.7, 59.9), point("Hong Kong", 114.17, 22.3)];
    std::fs::write(&path, json!({"type": "FeatureCollection", "features": features}).to_string()).unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true, "name": "places"})).unwrap();
    assert!(s.map().layer_by_name("places").unwrap().is_streamed());
    s.run("labels.enable", &json!({"layer": "places", "on": true})).unwrap();
    let mark = s.notice_mark();
    s.run("labels.convert", &json!({"layer": "places"})).unwrap();
    // Each label sits above its point, as placed, not on it.
    let (w, h) = s.view_size;
    let on_points: std::collections::HashMap<String, f32> = [("Lima", -77.0, -12.0), ("Oslo", 10.7, 59.9), ("Hong Kong", 114.17, 22.3)]
        .into_iter()
        .map(|(n, lon, lat)| {
            let m = s.map().to_map(rustgis_geom::Coord::new(lon, lat)).unwrap();
            (n.to_string(), s.map().camera.to_screen(m, w, h).1 as f32)
        })
        .collect();
    // All placed: nothing to say about it.
    assert!(!said(&s, mark, "weren't placed"));
    let converted = points(&s, "places Annotation");
    assert_eq!(converted.len(), 3);
    for (name, (_, y)) in converted {
        assert!(y < on_points[&name] - 2.0, "{name}: {y} vs {}", on_points[&name]);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_curved_labels_point_is_drawn_at_the_placed_angle() {
    // North up and turned: the field is the map's angle, not the screen's.
    for bearing in [0.0, 40.0] {
        curved_angles_are_kept(bearing);
    }
}

fn curved_angles_are_kept(bearing: f64) {
    let mut s = world();
    s.run("labels.placement", &json!({"layer": "Countries", "position": "curved"})).unwrap();
    s.map_mut().camera.bearing = bearing;
    // Each label's angle as drawn, in degrees: a curved one's at its middle.
    let angles = |s: &Session, layer: &str| -> Vec<(String, f32)> {
        let mut map = s.map().detached();
        let id = map.layer_by_name(layer).unwrap().id;
        map.layer_mut(id).unwrap().labels.enabled = true;
        let (width, height) = s.view_size;
        let view = rustgis_render::View { width, height, pixels_per_point: 1.0, camera: map.camera, sky: false };
        let frame = rustgis_render::render_offscreen(&mut map, &view).expect("a frame");
        frame
            .keyed_labels()
            .filter(|(k, _)| k.0 == id)
            .map(|(_, l)| {
                let a = l.glyphs.get(l.glyphs.len() / 2).map_or(l.angle.unwrap_or(0.0), |g| g.angle);
                (l.text.clone(), a.to_degrees())
            })
            .collect()
    };
    let before = angles(&s, "Countries");
    s.run("labels.convert", &json!({"layer": "Countries"})).unwrap();
    let mut turned = 0;
    for (text, a) in angles(&s, "Countries Annotation") {
        // Straight now, so held upright it may read from the other end.
        let off = before.iter().filter(|(t, _)| *t == text).map(|(_, b)| ((a - b + 90.0).rem_euclid(180.0) - 90.0).abs());
        if let Some(off) = off.min_by(f32::total_cmp) {
            assert!(off < 0.5, "{text}: {off} degrees off");
            turned += usize::from(a.abs() > 5.0);
        }
    }
    assert!(turned > 0, "some are turned");
}

#[test]
fn a_lock_without_the_layers_labels_does_not_keep_them_from_being_placed() {
    let mut s = world();
    let before = placed(&s, "Cities");
    // Locked while this layer's labels were off: the lock holds none of them.
    s.map_mut().label_lock = Some(Vec::new());
    s.map_mut().label_display.locked = true;
    let mark = s.notice_mark();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    assert!(assert_on_labels(&s, &before, "Cities Annotation") > 0);
    // The lock is taken again where the labels are placed next, the annotation's with them (#4265).
    assert_eq!(s.map().label_lock, None, "the lock is emptied, to be taken again");
    assert!(s.map().label_display.locked, "Lock stays on");
    assert!(said(&s, mark, "placed at 1:"));
}

#[test]
fn paused_a_label_moved_by_hand_isnt_said_to_be_at_its_label_point() {
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let first = s.map().layer(id).unwrap().dataset.features.rows().next().unwrap().id();
    s.map_mut().layer_mut(id).unwrap().labels.default.move_label(first, Some([10.0, 20.0]));
    s.map_mut().label_display.paused = true;
    let mark = s.notice_mark();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    assert!(said(&s, mark, "each label not moved by hand"));
}

#[test]
fn a_label_the_lock_leaves_out_is_said_so() {
    let mut s = world();
    s.run("labels.enable", &json!({"layer": "Cities", "on": true})).unwrap();
    s.run("labels.lock", &json!({"on": true})).unwrap();
    let (width, height) = s.view_size;
    let camera = s.map().camera;
    let view = rustgis_render::View { width, height, pixels_per_point: 1.0, camera, sky: false };
    rustgis_render::render_offscreen(s.map_mut(), &view).expect("a frame");
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let lock = s.map_mut().label_lock.as_mut().expect("locked");
    let kept = *lock.iter().find(|(k, _)| k.0 == id).expect("a city");
    lock.retain(|(k, _)| k.0 != id);
    lock.push(kept);
    let mark = s.notice_mark();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    assert!(said(&s, mark, "not held by the label lock"));
}

/// Each label as drawn: its middle (a curved one's between its middle characters) and its glyphs.
fn drawn(s: &Session, layer: &str) -> Vec<(String, (f32, f32), usize)> {
    let mut map = s.map().detached();
    let id = map.layer_by_name(layer).unwrap().id;
    map.layer_mut(id).unwrap().labels.enabled = true;
    let (width, height) = s.view_size;
    let view = rustgis_render::View { width, height, pixels_per_point: 1.0, camera: map.camera, sky: false };
    let frame = rustgis_render::render_offscreen(&mut map, &view).expect("a frame");
    frame
        .keyed_labels()
        .filter(|(k, _)| k.0 == id)
        .map(|(_, l)| {
            let n = l.glyphs.len();
            let at = match (l.glyphs.get(n.saturating_sub(1) / 2), l.glyphs.get(n / 2)) {
                (Some(a), Some(b)) => (l.x + (a.dx + b.dx) / 2.0, l.y + (a.dy + b.dy) / 2.0),
                _ => (l.center_x(), l.y),
            };
            (l.text.clone(), at, n)
        })
        .collect()
}

#[test]
fn the_annotation_doesnt_curve_a_guided_label_again() {
    let mut s = world();
    s.run("labels.placement", &json!({"layer": "Cities", "guide": {"layer": "Rivers"}})).unwrap();
    let before = drawn(&s, "Cities");
    assert!(before.iter().any(|l| l.2 > 0), "some follow the guide");
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    // Each is drawn straight, centred where the middle of the label was.
    let wrong: Vec<_> = drawn(&s, "Cities Annotation")
        .into_iter()
        .filter(|(t, at, n)| before.iter().any(|(u, ..)| t == u) && (*n > 0 || !before.iter().any(|(u, was, _)| t == u && near(*was, *at))))
        .collect();
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn a_tilted_view_is_refused_before_a_layer_read_in_place_is_read() {
    let dir = std::env::temp_dir().join(format!("rustgis-4178-{}-{}", std::process::id(), line!()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("places.geojson");
    let lima = json!({"type": "Feature", "properties": {"name": "Lima"}, "geometry": {"type": "Point", "coordinates": [-77.0, -12.0]}});
    std::fs::write(&path, json!({"type": "FeatureCollection", "features": [lima]}).to_string()).unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true, "name": "places"})).unwrap();
    s.run("labels.enable", &json!({"layer": "places", "on": true})).unwrap();
    s.map_mut().camera.pitch = 30.0;
    // Its thread reads nothing for a refusal (it still runs, so a view no longer tilted when it
    // lands is refused as changed): the file can go before it does.
    let read = crate::cmd::reads::read_ahead(&mut s, "labels.convert", &json!({"layer": "places"})).unwrap();
    std::fs::remove_file(&path).unwrap();
    let read = read.run(&rustgis_analysis::control::Control::new()).unwrap();
    let error = crate::cmd::reads::read_land(&mut s, read).unwrap_err().to_string();
    assert!(error.contains("tilted"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The command declares no network of its own: placing draws nothing that would be fetched. The
/// tiles' cache is process-wide, so this runs in an instance of its own.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn converting_asks_for_no_tiles() {
    if isolate_process_test("tests::label_convert_sites::converting_asks_for_no_tiles") {
        return;
    }
    static ASKED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    crate::render::rustgis_tiles::cache::set_fetcher(|url, done| {
        ASKED.lock().unwrap().push(url);
        done(Err("HTTP 404".into()));
    });
    let mut s = world();
    s.map_mut().tiles.push(rustgis_map::TileLayer::new("Web", rustgis_map::TileKind::Raster, "https://tiles.test/{z}/{x}/{y}.png"));
    // Terrain too: water without a level reads its shore's heights from the terrain's tiles.
    s.run("map.terrain", &json!({"tiles": "https://dem.test/{z}/{x}/{y}.png", "water": {"layer": "Countries"}})).unwrap();
    ASKED.lock().unwrap().clear();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    crate::render::rustgis_tiles::cache::wait(std::time::Duration::from_secs(5));
    assert_eq!(*ASKED.lock().unwrap(), Vec::<String>::new());
}

#[test]
fn with_more_features_than_memory_draws_labels_stay_at_their_points() {
    let mut s = world();
    s.run("labels.placement", &json!({"layer": "Cities", "offset": [12, -8]})).unwrap();
    crate::cmd::labels::PLACE_LIMIT.set(Some(0));
    let mark = s.notice_mark();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    crate::cmd::labels::PLACE_LIMIT.set(None);
    assert!(said(&s, mark, "too many features to place"));
    assert!(said(&s, mark, "export the features you need"), "a way out that lowers what is counted");
    assert!(moved_loss(&s, mark), "left away from where the map draws them");
    assert!(!said(&s, mark, "placed at 1:") && !said(&s, mark, "weren't placed"));
    let ds = |name: &str| {
        s.map().layer_by_name(name).unwrap().dataset.features.rows().map(|f| f.geometry().unwrap().label_point()).collect::<Vec<_>>()
    };
    assert_eq!(ds("Cities Annotation"), ds("Cities"));
    assert_eq!(s.map().layer_by_name("Cities Annotation").unwrap().labels.default.offset, [12.0, -8.0]);
}

#[test]
fn vertices_count_towards_what_a_frame_may_draw() {
    let mut s = world();
    let features: usize = s.map().layers.iter().filter(|l| l.visible && l.raster.is_none()).map(|l| l.dataset.features.len()).sum();
    // Room for the features alone, not for their vertices too.
    crate::cmd::labels::PLACE_LIMIT.set(Some(features * 1200 + 1));
    let mark = s.notice_mark();
    s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    crate::cmd::labels::PLACE_LIMIT.set(None);
    assert!(said(&s, mark, "too many features to place"));
}

/// Prepares `labels.convert` as the desktop does: the read made on its own thread under `control`.
fn prepared_convert(
    s: &mut Session,
    params: &Value,
    control: &std::sync::Arc<rustgis_analysis::control::Control>,
) -> Result<crate::cmd::reads::Read, String> {
    let read = crate::cmd::reads::read_ahead(s, "labels.convert", params)?;
    assert!(read.reads(), "converting should prepare its labels in the background");
    read.run(control)
}

#[test]
fn a_conversion_prepared_in_the_background_gives_what_running_it_here_gives() {
    let params = json!({"layer": "Cities"});
    let mut here = world();
    let mark = here.notice_mark();
    here.run("labels.convert", &params).unwrap();
    let mut ahead = world();
    let ahead_mark = ahead.notice_mark();
    let read = prepared_convert(&mut ahead, &params, &rustgis_analysis::control::Control::new()).unwrap();
    crate::cmd::reads::read_land(&mut ahead, read).unwrap();
    let points = |s: &Session| {
        let ds = &s.map().layer_by_name("Cities Annotation").unwrap().dataset;
        ds.features.rows().map(|f| f.geometry().unwrap().label_point()).collect::<Vec<_>>()
    };
    assert!(!points(&here).is_empty());
    assert_eq!(points(&here), points(&ahead));
    let texts = |s: &Session, mark| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    assert_eq!(texts(&here, mark), texts(&ahead, ahead_mark));
}

#[test]
fn a_cancelled_preparation_changes_nothing() {
    let mut s = world();
    let (before, depth) = (s.map().layers.len(), s.undo_depth());
    let labels = s.map().layer_by_name("Cities").unwrap().labels.clone();
    let control = rustgis_analysis::control::Control::cancelled_once_started();
    let result = prepared_convert(&mut s, &json!({"layer": "Cities"}), &control)
        .and_then(|read| crate::cmd::reads::read_land(&mut s, read).map_err(|e| e.to_string()));
    assert!(result.unwrap_err().contains("cancelled"));
    assert_eq!((s.map().layers.len(), s.undo_depth()), (before, depth));
    assert!(s.map().layer_by_name("Cities Annotation").is_none());
    assert!(s.map().layer_by_name("Cities").unwrap().labels == labels, "its own labels are as they were");
}

#[test]
fn a_map_or_view_changed_while_the_labels_were_placed_is_refused() {
    let changes: [(&str, fn(&mut Session)); 14] = [
        ("panned", |s| s.map_mut().camera.bearing = 25.0),
        ("resized", |s| s.view_size = (s.view_size.0 + 40.0, s.view_size.1)),
        ("edited", |s| {
            s.run("edit.setValue", &json!({"layer": "Cities", "row": 0, "field": "name", "value": "Elsewhere"})).unwrap();
        }),
        ("paused", |s| s.map_mut().label_display.paused = true),
        ("rescaled", |s| s.map_mut().layers.iter_mut().filter(|l| l.name == "Cities").for_each(|l| l.reference_scale = Some(1e6))),
        // Another layer, which labels may follow along its lines by its name, even hidden.
        ("renamed", |s| s.map_mut().layers.iter_mut().filter(|l| l.name != "Cities").take(1).for_each(|l| l.name.push('2'))),
        ("timed", |s| s.map_mut().time = Some(rustgis_map::time::TimeSlider::default())),
        ("transparent", |s| s.map_mut().layers.iter_mut().filter(|l| l.name == "Cities").for_each(|l| l.transparency = 1.0)),
        ("recolored", |s| {
            s.run("layer.color", &json!({"layer": "Cities", "color": "#ff0000"})).unwrap();
        }),
        ("symbol_by", |s| {
            s.run("layer.symbolBy", &json!({"layer": "Cities", "size": "12"})).unwrap();
        }),
        ("size_by", |s| {
            s.map_mut().layers.iter_mut().filter(|l| l.name == "Cities").for_each(|l| {
                l.size_by = Some(rustgis_map::symbol_by::SizeBy {
                    field: "pop_max".into(),
                    min: 1.0,
                    max: 1e7,
                    min_size: 4.0,
                    max_size: 20.0,
                    scaling: Default::default(),
                    legend_values: Vec::new(),
                });
            });
        }),
        ("priority", |s| {
            s.map_mut().layers.iter_mut().filter(|l| l.name == "Cities").for_each(|l| l.priority = 5);
        }),
        ("stroke_levels", |s| {
            s.map_mut().layers.iter_mut().filter(|l| l.name == "Cities").for_each(|l| l.stroke_levels = true);
        }),
        ("hidden", |s| {
            let other = s.map_mut().layers.iter_mut().find(|l| l.name != "Cities" && l.raster.is_none()).unwrap();
            other.visible = false;
        }),
    ];
    for (what, change) in changes {
        let mut s = world();
        let read = prepared_convert(&mut s, &json!({"layer": "Cities"}), &rustgis_analysis::control::Control::new()).unwrap();
        change(&mut s);
        let depth = s.undo_depth();
        let error = crate::cmd::reads::read_land(&mut s, read).unwrap_err().to_string();
        assert!(error.contains("changed while the labels were placed"), "{what}: {error}");
        assert!(s.map().layer_by_name("Cities Annotation").is_none(), "{what}: made the annotation");
        assert_eq!(s.undo_depth(), depth, "{what}: left a step in Undo");
    }
    // Left as it was, it lands.
    let mut s = world();
    let read = prepared_convert(&mut s, &json!({"layer": "Cities"}), &rustgis_analysis::control::Control::new()).unwrap();
    crate::cmd::reads::read_land(&mut s, read).unwrap();
    assert!(s.map().layer_by_name("Cities Annotation").is_some());
}

#[test]
fn a_group_changed_while_the_labels_were_placed_is_refused() {
    let changes: [(&str, Value); 4] = [
        ("hidden", json!(["group.set", {"group": "Obstacles", "visible": false}])),
        ("transparent", json!(["group.set", {"group": "Obstacles", "transparency": 50}])),
        ("scale range", json!(["group.scaleRange", {"group": "Obstacles", "min": 1000}])),
        ("taken out", json!(["layer.group", {"layer": "Countries", "group": null}])),
    ];
    for (what, change) in changes {
        let mut s = world();
        s.run("group.add", &json!({"name": "Obstacles", "layers": ["Countries"]})).unwrap();
        let read = prepared_convert(&mut s, &json!({"layer": "Cities"}), &rustgis_analysis::control::Control::new()).unwrap();
        s.run(change[0].as_str().unwrap(), &change[1]).unwrap();
        let depth = s.undo_depth();
        let error = crate::cmd::reads::read_land(&mut s, read).unwrap_err().to_string();
        assert!(error.contains("changed while the labels were placed"), "{what}: {error}");
        assert!(s.map().layer_by_name("Cities Annotation").is_none(), "{what}: made the annotation");
        assert_eq!(s.undo_depth(), depth, "{what}: the refused conversion left a step in Undo");
    }
}

#[test]
fn expanding_a_group_while_the_labels_were_placed_still_lands() {
    let mut s = world();
    s.run("group.add", &json!({"name": "Obstacles", "layers": ["Countries"]})).unwrap();
    let read = prepared_convert(&mut s, &json!({"layer": "Cities"}), &rustgis_analysis::control::Control::new()).unwrap();
    s.run("group.expand", &json!({"group": "Obstacles", "on": false})).unwrap();
    crate::cmd::reads::read_land(&mut s, read).unwrap();
    assert!(s.map().layer_by_name("Cities Annotation").is_some());
}

/// A map whose `Cities` are masked by the values of raster `dem`, with another raster `other`.
fn masked_by_a_raster() -> Session {
    let mut s = world();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    s.run("layer.addDataBytes", &json!({"fileName": "other.tif", "data": dem_b64()})).unwrap();
    assert!(s.map().layer_by_name("dem").is_some_and(|l| l.is_raster()));
    assert!(s.map().layer_by_name("other").is_some_and(|l| l.is_raster()));
    s.run("layer.mask", &json!({"layer": "Cities", "mask": {"raster": "dem", "min": 250}})).unwrap();
    s
}

/// Turns raster layer `name` by 30 degrees.
fn rotate_raster(s: &mut Session, name: &str) {
    let layer = s.map_mut().layers.iter_mut().find(|l| l.name == name).unwrap();
    layer.raster.as_mut().unwrap().style.rotation = 30.0;
}

#[test]
fn a_mask_raster_removed_or_restyled_while_the_labels_were_placed_is_refused() {
    let changes: [(&str, fn(&mut Session)); 2] = [
        ("removed", |s| {
            s.run("layer.remove", &json!({"layer": "dem"})).unwrap();
        }),
        ("rotated", |s| rotate_raster(s, "dem")),
    ];
    for (what, change) in changes {
        let mut s = masked_by_a_raster();
        let read = prepared_convert(&mut s, &json!({"layer": "Cities"}), &rustgis_analysis::control::Control::new()).unwrap();
        change(&mut s);
        let depth = s.undo_depth();
        let error = crate::cmd::reads::read_land(&mut s, read).unwrap_err().to_string();
        assert!(error.contains("changed while the labels were placed"), "{what}: {error}");
        assert!(s.map().layer_by_name("Cities Annotation").is_none(), "{what}: made the annotation");
        assert_eq!(s.undo_depth(), depth, "{what}: the refused conversion left a step in Undo");
    }
}

#[test]
fn another_raster_restyled_while_the_labels_were_placed_still_lands() {
    let mut s = masked_by_a_raster();
    let read = prepared_convert(&mut s, &json!({"layer": "Cities"}), &rustgis_analysis::control::Control::new()).unwrap();
    rotate_raster(&mut s, "other");
    crate::cmd::reads::read_land(&mut s, read).unwrap();
    assert!(s.map().layer_by_name("Cities Annotation").is_some());
}

/// What the prepared conversion of `Cities` says when it lands after `change`, or `None` if it landed.
fn landed_after(change: impl FnOnce(&mut Session)) -> Option<String> {
    let mut s = world();
    let read = prepared_convert(&mut s, &json!({"layer": "Cities"}), &rustgis_analysis::control::Control::new()).unwrap();
    change(&mut s);
    let depth = s.undo_depth();
    match crate::cmd::reads::read_land(&mut s, read) {
        Ok(_) => {
            assert!(s.map().layer_by_name("Cities Annotation").is_some());
            None
        }
        Err(e) => {
            assert!(s.map().layer_by_name("Cities Annotation").is_none(), "made the annotation");
            assert_eq!(s.undo_depth(), depth, "left a step in Undo");
            Some(e.to_string())
        }
    }
}

#[test]
fn a_label_locked_or_unlocked_while_the_labels_were_placed_is_refused() {
    let place = rustgis_map::LockedPlace::default();
    let locked = |s: &mut Session| {
        let id = s.map().layer_by_name("Cities").unwrap().id;
        s.map_mut().label_lock = Some(vec![((id, 1, 0, 0), place)]);
    };
    // Locked after, unlocked after, and another label locked after.
    let error = landed_after(locked).expect("refused");
    assert!(error.contains("changed while the labels were placed"), "{error}");
    let mut s = world();
    locked(&mut s);
    let read = prepared_convert(&mut s, &json!({"layer": "Cities"}), &rustgis_analysis::control::Control::new()).unwrap();
    s.map_mut().label_lock = None;
    let error = crate::cmd::reads::read_land(&mut s, read).unwrap_err().to_string();
    assert!(error.contains("changed while the labels were placed"), "{error}");
    let mut s = world();
    locked(&mut s);
    let read = prepared_convert(&mut s, &json!({"layer": "Cities"}), &rustgis_analysis::control::Control::new()).unwrap();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    s.map_mut().label_lock.as_mut().unwrap().push(((id, 2, 0, 0), place));
    let error = crate::cmd::reads::read_land(&mut s, read).unwrap_err().to_string();
    assert!(error.contains("changed while the labels were placed"), "{error}");
}

#[test]
fn a_definition_query_changed_while_the_labels_were_placed_is_refused() {
    let error = landed_after(|s| {
        s.run("layer.definitionQuery", &json!({"layer": "Cities", "where": "name <> 'Elsewhere'"})).unwrap();
    })
    .expect("refused");
    assert!(error.contains("changed while the labels were placed"), "{error}");
    // Set before and left as it was, it lands.
    let mut s = world();
    s.run("layer.definitionQuery", &json!({"layer": "Cities", "where": "name <> 'Elsewhere'"})).unwrap();
    let read = prepared_convert(&mut s, &json!({"layer": "Cities"}), &rustgis_analysis::control::Control::new()).unwrap();
    crate::cmd::reads::read_land(&mut s, read).unwrap();
    assert!(s.map().layer_by_name("Cities Annotation").is_some());
}

#[test]
fn a_layer_read_in_place_reloaded_while_the_labels_were_placed_is_refused() {
    let dir = std::env::temp_dir().join(format!("rustgis-4299-{}-{}", std::process::id(), line!()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("places.geojson");
    let lima = json!({"type": "Feature", "properties": {"name": "Lima"}, "geometry": {"type": "Point", "coordinates": [-77.0, -12.0]}});
    std::fs::write(&path, json!({"type": "FeatureCollection", "features": [lima]}).to_string()).unwrap();
    let mut s = Session::new(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true, "name": "places"})).unwrap();
    s.run("labels.enable", &json!({"layer": "places", "on": true})).unwrap();
    let params = json!({"layer": "places"});
    let read = prepared_convert(&mut s, &params, &rustgis_analysis::control::Control::new()).unwrap();
    s.run("layer.reloadData", &params).unwrap();
    assert!(s.map().layer_by_name("places").unwrap().is_streamed());
    let depth = s.undo_depth();
    let error = crate::cmd::reads::read_land(&mut s, read).unwrap_err().to_string();
    // The read's own check of the live source refuses it first; the stamp holds the same line.
    assert!(error.contains("changed while the labels were placed") || error.contains("live source changed"), "{error}");
    assert!(s.map().layer_by_name("places Annotation").is_none());
    assert_eq!(s.undo_depth(), depth);
    // Not reloaded, it lands.
    let read = prepared_convert(&mut s, &params, &rustgis_analysis::control::Control::new()).unwrap();
    crate::cmd::reads::read_land(&mut s, read).unwrap();
    assert!(s.map().layer_by_name("places Annotation").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_conversion_prepared_tilted_and_landing_straight_down_is_refused() {
    let mut s = world();
    s.map_mut().camera.pitch = 30.0;
    let read = prepared_convert(&mut s, &json!({"layer": "Cities"}), &rustgis_analysis::control::Control::new()).unwrap();
    // Straight down again before it lands: placed then, it would be placed on the app's thread.
    s.map_mut().camera.pitch = 0.0;
    let error = crate::cmd::reads::read_land(&mut s, read).unwrap_err().to_string();
    assert!(error.contains("changed while the labels were placed"), "{error}");
    assert!(s.map().layer_by_name("Cities Annotation").is_none());
}

#[test]
fn a_conversion_prepared_without_label_text_and_landing_with_it_is_refused() {
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().labels.default.field.clear();
    let read = prepared_convert(&mut s, &json!({"layer": "Cities"}), &rustgis_analysis::control::Control::new()).unwrap();
    // Still no label text at landing: reports the missing label field.
    let error = crate::cmd::reads::read_land(&mut s, read).unwrap_err().to_string();
    assert!(error.contains("no label field"), "{error}");
    assert!(s.map().layer_by_name("Cities Annotation").is_none());

    // Label text configured before it lands: refused as changed rather than placing on the UI thread.
    let read = prepared_convert(&mut s, &json!({"layer": "Cities"}), &rustgis_analysis::control::Control::new()).unwrap();
    s.map_mut().layer_mut(id).unwrap().labels.default.field = "name".into();
    let error = crate::cmd::reads::read_land(&mut s, read).unwrap_err().to_string();
    assert!(error.contains("changed while the labels were placed"), "{error}");
    assert!(s.map().layer_by_name("Cities Annotation").is_none());
}

/// Each label of the layer in the command's view: its text, centre and drawn size.
fn shown_labels(s: &Session, layer: &str) -> Vec<(String, (f32, f32), f32)> {
    let mut map = s.map().detached();
    let id = map.layer_by_name(layer).unwrap().id;
    map.layer_mut(id).unwrap().labels.enabled = true;
    let (width, height) = s.view_size;
    let view = rustgis_render::View { width, height, pixels_per_point: 1.0, camera: map.camera, sky: false };
    let frame = rustgis_render::render_offscreen(&mut map, &view).expect("a frame");
    frame.keyed_labels().filter(|(k, _)| k.0 == id).map(|(_, l)| (l.text.clone(), (l.center_x(), l.y), l.size)).collect()
}

/// Converts Countries with stacking and a smallest size; returns its labels as they were drawn.
fn convert_reshaped(s: &mut Session, stack: bool, min_size: Value) -> Vec<(String, (f32, f32), f32)> {
    s.run("labels.placement", &json!({"layer": "Countries", "stack": stack, "minSize": min_size})).unwrap();
    let before = shown_labels(s, "Countries");
    s.run("labels.convert", &json!({"layer": "Countries"})).unwrap();
    before
}

/// Every label has a point at its place with its text, and its size in SIZE, times `factor`
/// (the layer's reference scale's), or else the class's.
fn assert_same_form(s: &Session, before: &[(String, (f32, f32), f32)], factor: f32) {
    let layer = s.map().layer_by_name("Countries Annotation").unwrap();
    let (ds, labels) = (&layer.dataset, &layer.labels);
    let points = points(s, "Countries Annotation");
    let (size, class) = (ds.field_index("SIZE"), ds.field_index("CLASS"));
    for (text, at, drawn) in before {
        let row = points.iter().position(|(t, p)| t == text && near(*p, *at));
        let row = row.unwrap_or_else(|| panic!("{text:?}: no point with its text at {at:?}"));
        let of = class.and_then(|f| labels.classes.iter().find(|c| c.name == ds.value(row, f).to_string()));
        let kept = size.and_then(|f| ds.value(row, f).as_f64()).map_or(of.unwrap_or(&labels.default).size, |v| v as f32);
        assert!((kept * factor - drawn).abs() < 0.01, "{text:?}: {kept} for a label drawn at {drawn}");
    }
}

fn class_size(s: &Session) -> f32 {
    s.map().layer_by_name("Countries").unwrap().labels.default.size
}

#[test]
fn a_shrunk_and_a_stacked_label_convert_as_drawn() {
    let mut s = world();
    let full = class_size(&s);
    let before = convert_reshaped(&mut s, true, json!(4));
    assert!(before.iter().any(|(t, ..)| t.contains('\n')), "the sample stacks some");
    assert!(before.iter().any(|(.., z)| *z < full), "and shrinks some");
    assert_same_form(&s, &before, 1.0);
    // And the annotation draws them so (one the layer didn't place is at its label point).
    let (mut smaller, mut broken) = (false, false);
    for (text, at, size) in shown_labels(&s, "Countries Annotation") {
        if let Some((.., was)) = before.iter().find(|(t, a, _)| *t == text && near(*a, at)) {
            assert!((was - size).abs() < 0.01, "{text:?}: {size}, was {was}");
            (smaller, broken) = (smaller || size < full, broken || text.contains('\n'));
        }
    }
    assert!(smaller && broken, "some of each are drawn");
}

#[test]
fn stacking_alone_adds_no_size_field() {
    let mut s = world();
    let before = convert_reshaped(&mut s, true, Value::Null);
    assert!(before.iter().any(|(t, ..)| t.contains('\n')));
    assert_same_form(&s, &before, 1.0);
    assert!(s.map().layer_by_name("Countries Annotation").unwrap().dataset.field_index("SIZE").is_none());
}

#[test]
fn a_shrunk_label_by_size_expression_keeps_the_smaller_size() {
    let mut s = world();
    let id = s.map().layer_by_name("Countries").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().labels.default.by.size = Some("14".into());
    let before = convert_reshaped(&mut s, false, json!(4));
    assert!(before.iter().any(|(.., z)| *z < 14.0) && before.iter().any(|(.., z)| *z == 14.0));
    assert_same_form(&s, &before, 1.0);
}

/// The annotation takes no reference scale, so SIZE is the size before the layer's.
#[test]
fn a_shrunk_label_under_a_reference_scale_keeps_its_unscaled_size() {
    let mut s = world();
    let id = s.map().layer_by_name("Countries").unwrap().id;
    let scale = s.map().scale();
    s.map_mut().layer_mut(id).unwrap().reference_scale = Some(scale * 1.5);
    let full = class_size(&s);
    let before = convert_reshaped(&mut s, false, json!(4));
    assert!(before.iter().any(|(.., z)| *z < full * 1.5));
    assert!(before.iter().any(|(.., z)| (*z - full * 1.5).abs() < 0.01), "and some aren't shrunk");
    assert_same_form(&s, &before, 1.5);
}

#[test]
fn each_class_keeps_its_own_labels_sizes() {
    let mut s = world();
    s.run("labels.class.add", &json!({"layer": "Countries", "name": "Big", "where": "pop_est > 20000000"})).unwrap();
    let id = s.map().layer_by_name("Countries").unwrap().id;
    let labels = &mut s.map_mut().layer_mut(id).unwrap().labels;
    (labels.classes[0].size, labels.classes[0].by.size) = (20.0, Some("18".into()));
    for c in std::iter::once(&mut labels.default).chain(labels.classes.iter_mut()) {
        c.min_size = Some(4.0);
    }
    let full = labels.default.size;
    let before = shown_labels(&s, "Countries");
    assert!(before.iter().any(|(.., z)| *z == full) && before.iter().any(|(.., z)| *z == 18.0));
    assert!(before.iter().any(|(.., z)| *z < full));
    s.run("labels.convert", &json!({"layer": "Countries"})).unwrap();
    assert_same_form(&s, &before, 1.0);
}

/// Crowded names that `repel` broke into lines (#4528) keep them in TEXT, each at its label.
#[test]
fn a_name_repel_broke_keeps_its_lines() {
    let names = ["Santa Maria de Itabira", "Conceição do Mato Dentro", "São Gonçalo do Rio Abaixo", "Bom Jesus do Amparo"];
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value};
    let mut towns = Dataset::new("towns", GeometryType::Point, vec![Field::new("nome", FieldType::Text)]);
    for i in 0..12usize {
        let at = rustgis_geom::Coord::new((i % 4) as f64 * 0.03, (i / 4) as f64 * 0.012);
        towns.push(Some(Geometry::Point(at)), vec![Value::Text(names[i % 4].into())]);
    }
    let mut s = Session::new(Project::default());
    s.map_mut().add_dataset(towns);
    s.run("labels.field", &json!({"layer": "towns", "field": "nome"})).unwrap();
    s.run("map.zoomToExtent", &json!({"extent": [-0.1, -0.1, 0.2, 0.13]})).unwrap();
    s.run("labels.placement", &json!({"layer": "towns", "repel": true})).unwrap();
    let before = placed(&s, "towns");
    assert!(before.iter().any(|(t, _)| t.contains('\n')), "{before:?}");
    s.run("labels.convert", &json!({"layer": "towns"})).unwrap();
    assert_eq!(assert_on_labels(&s, &before, "towns Annotation"), before.len());
}

/// Wrapping that leaves a name on one line keeps the stacking's break in TEXT; wrapping that breaks
/// it is the annotation class's to do again, so TEXT stays whole.
#[test]
fn a_wrapped_label_keeps_its_text_whole() {
    for (length, broken_in_text) in [(60, true), (5, false)] {
        let mut s = world();
        let id = s.map().layer_by_name("Countries").unwrap().id;
        s.map_mut().layer_mut(id).unwrap().labels.default.wrap_length = length;
        let before = convert_reshaped(&mut s, true, Value::Null);
        assert!(before.iter().any(|(t, ..)| t.contains('\n')), "{length}");
        let ds = &s.map().layer_by_name("Countries Annotation").unwrap().dataset;
        let text = ds.field_index("TEXT").unwrap();
        let broken = (0..ds.features.len()).any(|row| ds.value(row, text).to_string().contains('\n'));
        assert_eq!(broken, broken_in_text, "{length}");
        // Every label drawn: which ones the annotation's own placement leaves out where they crowd
        // varies by platform, and can be all the stacked ones.
        let id = s.map().layer_by_name("Countries Annotation").unwrap().id;
        s.map_mut().layer_mut(id).unwrap().labels.default.show_all = true;
        assert!(shown_labels(&s, "Countries Annotation").iter().any(|(t, ..)| t.contains('\n')), "{length}: drawn broken");
    }
}
