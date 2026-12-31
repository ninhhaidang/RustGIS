//! Labeling > Lock and pictures of the live map at a size of their own (#5115): they draw with the
//! lock the map has and take none.

use super::common::{new_session, world};
use rustgis_engine::{Project, Session};
use serde_json::json;

/// [`world`] with labels on Cities and Lock on, no lock taken yet.
fn locked() -> Session {
    let mut s = world();
    s.run("labels.enable", &json!({"layer": "Cities", "on": true})).unwrap();
    s.run("labels.lock", &json!({"on": true})).unwrap();
    assert!(s.map().label_lock.is_none());
    s
}

#[test]
fn a_sized_picture_takes_no_lock() {
    for (width, height) in [(Some(200.0), Some(150.0)), (Some(200.0), None), (None, Some(150.0))] {
        let mut s = locked();
        rustgis_engine::cmd::share::map_png(&mut s, width, height, None).unwrap();
        assert!(s.map().label_lock.is_none(), "{width:?} x {height:?} took the lock");
        assert!(s.map().label_lock_line_anchors.is_empty());
    }
}

#[test]
fn a_sized_picture_keeps_the_lock_held() {
    let mut s = locked();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let key = (id, 0, 0, 0);
    s.map_mut().label_lock = Some(vec![(key, rustgis_map::LockedPlace::default())]);
    s.map_mut().label_lock_line_anchors.insert(key, rustgis_geom::Coord::new(1.0, 2.0));
    let (lock, anchors) = (s.map().label_lock.clone(), s.map().label_lock_line_anchors.clone());
    rustgis_engine::cmd::share::map_png(&mut s, Some(200.0), Some(150.0), None).unwrap();
    assert_eq!((&s.map().label_lock, &s.map().label_lock_line_anchors), (&lock, &anchors));
}

#[test]
fn a_sized_picture_that_fails_takes_no_lock() {
    let mut s = locked();
    // Cancelled, so refused once drawn.
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let drawn = {
        let _cancelled = rustgis_data::progress::also_stop_when(stop);
        rustgis_engine::cmd::share::map_png(&mut s, Some(200.0), Some(150.0), None)
    };
    assert!(drawn.is_err(), "the cancelled picture was made");
    assert!(s.map().label_lock.is_none(), "a picture that failed took the lock");
}

/// The view's own picture still takes it headless (no live view), but leaves a live view's lock alone.
#[test]
fn a_picture_of_the_view_takes_the_lock() {
    let mut s = locked();
    rustgis_engine::cmd::share::map_png(&mut s, None, None, None).unwrap();
    assert!(s.map().label_lock.is_some());

    let mut s = locked();
    s.live_view = true;
    rustgis_engine::cmd::share::map_png(&mut s, None, None, None).unwrap();
    assert!(s.map().label_lock.is_none(), "in-app capture must leave the live map's lock alone");
    assert!(s.map().label_lock_line_anchors.is_empty());
}

/// Nor does a time animation, drawn on the live map a frame at a time.
#[test]
fn a_time_animation_takes_no_lock() {
    let mut s = locked();
    s.run("time.set", &json!({"dates": ["2001-01-01", "2001-02-01"], "date": "2001-01-01"})).unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-lock-animation-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let zip = dir.join("time.zip");
    s.run("time.export", &json!({"path": zip, "width": 200, "height": 150})).unwrap();
    assert!(zip.exists());
    let _ = std::fs::remove_dir_all(&dir);
    assert!(s.map().label_lock.is_none(), "the animation took the lock");
    assert!(s.map().label_lock_line_anchors.is_empty());
}

fn export(s: &mut Session, path: &std::path::Path) {
    s.run("share.exportMap", &json!({"path": path})).unwrap();
    assert!(path.exists());
}

/// With no live view, the first export's lock is the one later exports draw with.
#[test]
fn exports_without_a_live_view_keep_the_first_ones_labels() {
    let dir = scratch(line!());
    for name in ["map.png", "map.tif"] {
        let mut s = locked();
        export(&mut s, &dir.join(name));
        let first = (s.map().label_lock.clone(), s.map().label_lock_line_anchors.clone());
        assert!(first.0.as_ref().is_some_and(|l| !l.is_empty()), "{name}: no lock kept");
        s.run("map.zoomOut", &json!({})).unwrap();
        export(&mut s, &dir.join(format!("again-{name}")));
        assert_eq!((s.map().label_lock.clone(), s.map().label_lock_line_anchors.clone()), first, "{name}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_export_with_a_live_view_leaves_its_lock_alone() {
    let mut s = locked();
    s.live_view = true;
    let dir = scratch(line!());
    export(&mut s, &dir.join("map.png"));
    assert!(s.map().label_lock.is_none() && s.map().label_lock_line_anchors.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The map's PDF ([`share.exportMap`] to a `.pdf`), written beside the test.
fn map_pdf(s: &mut Session) -> Vec<u8> {
    let path = std::env::temp_dir().join(format!("rustgis-lock-{}-{}.pdf", std::process::id(), s.map().instance_id()));
    s.run("share.exportMap", &json!({"path": path, "dpi": 96})).unwrap();
    let pdf = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(path);
    pdf
}

/// A map's PDF is drawn on a detached copy: where a front end draws the map its label lock is left
/// alone, and elsewhere the first export takes its own, as a PNG's does.
#[test]
fn a_map_pdf_takes_the_first_lock_only_where_no_view_draws_the_map() {
    for live_view in [false, true] {
        let mut s = locked();
        s.live_view = live_view;
        let pdf = map_pdf(&mut s);
        assert!(!pdf.is_empty());
        assert_eq!(s.map().label_lock.is_none(), live_view, "live_view {live_view}");
    }
}

/// An export written on a worker keeps its lock only if nothing changed while it was drawn.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_export_the_map_changed_under_keeps_no_lock() {
    use rustgis_engine::cmd::exports::{export_land, export_start};
    let dir = scratch(line!());
    for changed in [false, true] {
        let mut s = locked();
        let path = dir.join(format!("map-{changed}.png"));
        let run = export_start(&mut s, "share.exportMap", &json!({"path": path})).unwrap();
        let (started, control) = (run.started(), std::sync::Arc::new(rustgis_analysis::control::Control::new()));
        let done = run.run(&control);
        if changed {
            s.run("map.zoomOut", &json!({})).unwrap();
        }
        export_land(&mut s, started, done).unwrap();
        assert_eq!(s.map().label_lock.is_some(), !changed, "changed: {changed}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A failed first headless locked export still reports its error and keeps no lock.
#[test]
fn a_failed_headless_locked_export_keeps_no_lock() {
    let dir = scratch(line!());
    let blocker = dir.join("not-a-folder");
    std::fs::write(&blocker, b"x").unwrap();
    for name in ["map.png", "map.tif"] {
        let mut s = locked();
        let path = blocker.join(name);
        let res = s.run("share.exportMap", &json!({"path": path}));
        assert!(res.is_err(), "{name}: write under a file succeeded");
        assert!(s.map().label_lock.is_none(), "{name}: a failed export kept a lock");
        assert!(s.map().label_lock_line_anchors.is_empty(), "{name}: a failed export kept anchors");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A presentation's pages draw the live maps, the active one or not: none takes a lock (#6002).
#[test]
fn a_presentation_export_takes_no_maps_lock() {
    let dir = scratch(line!());
    for live_view in [false, true] {
        for name in ["pages.pdf", "pages.html", "pages.png"] {
            let mut s = locked();
            s.live_view = live_view;
            s.run("presentation.new", &json!({})).unwrap();
            s.run("presentation.mapPage", &json!({})).unwrap();
            // The new presentation's title page goes, so the PNG (the first page) draws the map's.
            s.run("presentation.removePage", &json!({"page": 0})).unwrap();
            // Another map shown when it exports: the page's own is the one that must keep none.
            let shown = s.map().name.clone();
            s.run("map.new", &json!({"name": "Other"})).unwrap();
            s.run("presentation.export", &json!({"path": dir.join(name)})).unwrap();
            let map = s.project.maps.iter().find(|m| m.name == shown).unwrap();
            assert!(map.label_lock.is_none() && map.label_lock_line_anchors.is_empty(), "{name}, live view {live_view}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Nor does it drop or change a lock a map holds that isn't the active one (#6002).
#[test]
fn a_presentation_export_keeps_another_maps_lock() {
    let dir = scratch(line!());
    let mut s = locked();
    s.run("presentation.new", &json!({})).unwrap();
    s.run("presentation.mapPage", &json!({})).unwrap();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let key = (id, 0, 0, 0);
    s.map_mut().label_lock = Some(vec![(key, rustgis_map::LockedPlace::default())]);
    s.map_mut().label_lock_line_anchors.insert(key, rustgis_geom::Coord::new(1.0, 2.0));
    let shown = s.map().name.clone();
    let held = (s.map().label_lock.clone(), s.map().label_lock_line_anchors.clone());
    s.run("map.new", &json!({"name": "Other"})).unwrap();
    s.run("presentation.export", &json!({"path": dir.join("pages.pdf")})).unwrap();
    let map = s.project.maps.iter().find(|m| m.name == shown).unwrap();
    assert_eq!((&map.label_lock, &map.label_lock_line_anchors), (&held.0, &held.1));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A layout's frame of a map that isn't the active one takes none either (#6002).
#[test]
fn a_layout_export_takes_no_other_maps_lock() {
    let dir = scratch(line!());
    for name in ["page.pdf", "page.png", "page.svg"] {
        let mut s = locked();
        let shown = s.map().name.clone();
        s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
        s.run("map.new", &json!({"name": "Other"})).unwrap();
        s.run("layout.export", &json!({"path": dir.join(name)})).unwrap();
        let map = s.project.maps.iter().find(|m| m.name == shown).unwrap();
        assert!(map.label_lock.is_none() && map.label_lock_line_anchors.is_empty(), "{name}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A folder of its own for one test's files.
fn scratch(test: u32) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rustgis-lock-export-{}-{test}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// #5115: a headless first export that keeps a label lock reports `DroppedLockedLabel` naming
/// labelled streamed layers whose rows failed, were still pending, or were sampled; a clean
/// streamed layer emits none.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn headless_first_export_lock_names_incomplete_streamed_layers() {
    use rustgis_data::loss::LossCode;
    use rustgis_data::source::{Batch, FeatureSource, Request, SourceInfo};
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};
    use rustgis_geom::{Coord, Extent};
    use rustgis_map::source::{PostgisOrigin, SourceLayer};

    #[derive(Clone, Copy)]
    enum Mode {
        Clean,
        Failed,
        Sampled,
    }

    struct MockSource {
        info: SourceInfo,
        rows: Vec<rustgis_data::Feature>,
        mode: Mode,
    }

    impl FeatureSource for MockSource {
        fn info(&self) -> &SourceInfo {
            &self.info
        }
        fn walks_views(&self) -> bool {
            true
        }
        fn read(&self, _req: &Request) -> rustgis_data::Result<Batch> {
            match self.mode {
                Mode::Failed => Err(rustgis_data::DataError::Format("the server went away".into())),
                Mode::Clean | Mode::Sampled => Ok(Batch {
                    matched: if matches!(self.mode, Mode::Sampled) { 100 } else { self.rows.len() as u64 },
                    features: self.rows.clone(),
                    complete: matches!(self.mode, Mode::Clean),
                    skipped: 0,
                    unread_dates: Vec::new(),
                    rounded_dates: Vec::new(),
                    null_text: Vec::new(),
                    notes: Default::default(),
                    not_utf8: Vec::new(),
                    every_row: None,
                }),
            }
        }
    }

    let make_session = |source: SourceLayer| {
        let mut s = new_session(Project::default());
        s.map_mut().basemap = rustgis_map::Basemap::Blank;
        s.map_mut().add_streamed("Sites", source);
        s.view_size = (300.0, 200.0);
        assert!(s.zoom_to(&Extent::new(-35.0, -15.0, 35.0, 15.0)));
        s.run("labels.enable", &json!({"layer": "Sites", "on": true})).unwrap();
        s.run("labels.lock", &json!({"on": true})).unwrap();
        assert!(s.map().label_lock.is_none());
        s
    };

    let mock_source = |mode: Mode| {
        let mut ds = Dataset::new("Sites", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.push(Some(Geometry::Point(Coord::new(-10.0, 0.0))), vec![Attr::Text("Alpha".into())]);
        ds.push(Some(Geometry::Point(Coord::new(10.0, 0.0))), vec![Attr::Text("Beta".into())]);
        let info = SourceInfo {
            name: "Sites".into(),
            geometry_type: GeometryType::Point,
            fields: ds.fields.clone(),
            crs: "EPSG:4326".into(),
            extent: Extent::new(-30.0, -10.0, 30.0, 10.0),
            count: Some(2),
            format: "Mock",
            indexed: false,
            notes: Default::default(),
            zm_dropped: false,
            crs_block: None,
        };
        SourceLayer::from_path("sites.gpkg", None, Box::new(MockSource { info, rows: ds.features.to_vec(), mode }))
    };

    let dropped_notices = |s: &Session, mark: u64| -> Vec<String> {
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedLockedLabel)).map(|n| n.text.clone()).collect()
    };

    let dir = scratch(line!());

    // Failed and sampled streamed layers emit DroppedLockedLabel naming the layer (PNG and GeoTIFF).
    for (tag, mode, file) in [
        ("failed-png", Mode::Failed, "failed.png"),
        ("failed-tif", Mode::Failed, "failed.tif"),
        ("sampled-png", Mode::Sampled, "sampled.png"),
    ] {
        let mut s = make_session(mock_source(mode));
        let mark = s.notice_mark();
        export(&mut s, &dir.join(file));
        assert!(s.map().label_lock.is_some(), "{tag}: lock kept");
        let said = dropped_notices(&s, mark);
        assert_eq!(said.len(), 1, "{tag}: expected one DroppedLockedLabel notice: {said:?}");
        assert!(said[0].contains("Sites"), "{tag}: notice names layer: {said:?}");
    }

    // Pending streamed layer (still opening, reads left untouched on the drawn copy): emits DroppedLockedLabel naming it.
    {
        let mut src = SourceLayer::default();
        src.postgis = Some(PostgisOrigin {
            database: "postgres://127.0.0.1:1/test".into(),
            table: "public.sites".into(),
            crs: None,
            family: Some(rustgis_data::source::Family::Points),
        });
        let _open = src.defer_database_open().expect("deferred open");
        assert!(src.is_pending(), "source is pending while opening");
        let mut s = make_session(src);
        s.map_mut().leave_reads();
        let mark = s.notice_mark();
        export(&mut s, &dir.join("pending.png"));
        assert!(s.map().label_lock.is_some(), "pending: lock kept");
        let said = dropped_notices(&s, mark);
        assert_eq!(said.len(), 1, "pending: expected one DroppedLockedLabel notice: {said:?}");
        assert!(said[0].contains("Sites"), "pending: notice names layer: {said:?}");
    }

    // Sized export (600x400 vs 300x200 view) doubles resolution: a sampled layer whose min_scale
    // draws only at the export scale must still emit DroppedLockedLabel (PNG and GeoTIFF).
    for file in ["sized-sampled.png", "sized-sampled.tif"] {
        let mut s = make_session(mock_source(Mode::Sampled));
        let session_scale = s.map().ground_res_at(&s.map().camera) / rustgis_geom::PIXEL_M;
        let id = s.map().layer_by_name("Sites").unwrap().id;
        // Session scale is ~2x export scale; midpoint excludes session camera and includes export camera.
        s.map_mut().layer_mut(id).unwrap().min_scale = Some(session_scale * 0.75);
        let mark = s.notice_mark();
        let path = dir.join(file);
        s.run("share.exportMap", &json!({"path": path, "width": 600, "height": 400})).unwrap();
        assert!(path.exists());
        assert!(s.map().label_lock.is_some(), "{file}: lock kept");
        let said = dropped_notices(&s, mark);
        assert_eq!(said.len(), 1, "{file}: expected DroppedLockedLabel at export scale: {said:?}");
        assert!(said[0].contains("Sites"), "{file}: notice names layer: {said:?}");
    }

    // A sampled layer whose only visible label class is outside its scale range emits no notice.
    {
        let mut s = make_session(mock_source(Mode::Sampled));
        let scale = s.map().ground_res_at(&s.map().camera) / rustgis_geom::PIXEL_M;
        let id = s.map().layer_by_name("Sites").unwrap().id;
        s.map_mut().layer_mut(id).unwrap().labels.default.min_scale = Some(scale * 0.5);
        let mark = s.notice_mark();
        export(&mut s, &dir.join("out-of-class-scale.png"));
        assert!(s.map().label_lock.is_some(), "class out of range: lock kept");
        let said = dropped_notices(&s, mark);
        assert!(said.is_empty(), "class out of range must emit no DroppedLockedLabel: {said:?}");
    }

    // Clean streamed layer emits no DroppedLockedLabel notice (PNG and GeoTIFF).
    for file in ["clean.png", "clean.tif"] {
        let mut s = make_session(mock_source(Mode::Clean));
        let mark = s.notice_mark();
        export(&mut s, &dir.join(file));
        assert!(s.map().label_lock.is_some(), "{file}: lock kept");
        let said = dropped_notices(&s, mark);
        assert!(said.is_empty(), "{file}: clean export must emit no DroppedLockedLabel notice: {said:?}");
    }

    // Printing a map PDF leaves the live map's label lock alone while keeping live streamed read
    // notes and errors intact on the live source (never dropped on a detached copy).
    {
        struct NotedSource {
            info: SourceInfo,
            rows: Vec<rustgis_data::Feature>,
        }
        impl FeatureSource for NotedSource {
            fn info(&self) -> &SourceInfo {
                &self.info
            }
            fn walks_views(&self) -> bool {
                true
            }
            fn read(&self, _req: &Request) -> rustgis_data::Result<Batch> {
                let mut notes = rustgis_data::loss::Notes::default();
                notes.push(rustgis_data::loss::Note::loss(LossCode::DroppedGeometry, "1 invalid feature skipped"));
                Ok(Batch {
                    matched: self.rows.len() as u64,
                    features: self.rows.clone(),
                    complete: true,
                    skipped: 1,
                    unread_dates: Vec::new(),
                    rounded_dates: Vec::new(),
                    null_text: Vec::new(),
                    notes,
                    not_utf8: Vec::new(),
                    every_row: None,
                })
            }
        }
        let mut ds = Dataset::new("Sites", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.push(Some(Geometry::Point(Coord::new(-10.0, 0.0))), vec![Attr::Text("Alpha".into())]);
        let info = SourceInfo {
            name: "Sites".into(),
            geometry_type: GeometryType::Point,
            fields: ds.fields.clone(),
            crs: "EPSG:4326".into(),
            extent: Extent::new(-30.0, -10.0, 30.0, 10.0),
            count: Some(1),
            format: "Mock",
            indexed: false,
            notes: Default::default(),
            zm_dropped: false,
            crs_block: None,
        };
        let src = SourceLayer::from_path("sites.gpkg", None, Box::new(NotedSource { info, rows: ds.features.to_vec() }));
        let mut s = make_session(src);
        let pdf = map_pdf(&mut s);
        assert!(!pdf.is_empty());
        // Drawn on a copy, as a PNG is: what its read lost is said of the export.
        assert!(s.notices.iter().any(|n| n.loss() == Some(LossCode::DroppedGeometry)), "{:?}", s.notices);

        let mut s = make_session(mock_source(Mode::Failed));
        let pdf = map_pdf(&mut s);
        assert!(!pdf.is_empty());
        let failed = |n: &rustgis_engine::Notice| n.text.contains("Sites") && n.text.contains("the server went away");
        assert!(s.notices.iter().any(failed), "the failed read is said: {:?}", s.notices);
    }

    let _ = std::fs::remove_dir_all(&dir);
}
