use super::*;
use rustgis_data::source::{Batch, FeatureSource, Request, SourceInfo};
use rustgis_data::{Dataset, Feature, Field, FieldType, Value};
use rustgis_map::{Layer, Renderer, source::SourceLayer};

thread_local! {
    /// Complete chunks drawing from display geometry, and chunks retaining a full projection.
    pub(super) static LOD_PATHS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

struct Chunks {
    info: SourceInfo,
    ds: Dataset,
    size: usize,
}

impl FeatureSource for Chunks {
    fn info(&self) -> &SourceInfo {
        &self.info
    }
    fn read(&self, _: &Request) -> rustgis_data::Result<Batch> {
        Ok(Batch {
            features: self.ds.features.iter().take(1).cloned().collect(),
            matched: self.ds.features.len() as u64,
            complete: false,
            skipped: 0,
            unread_dates: Vec::new(),
            rounded_dates: Vec::new(),
            null_text: Vec::new(),
            notes: Default::default(),
            not_utf8: Vec::new(),
            every_row: None,
        })
    }
    fn streams_chunks(&self) -> bool {
        true
    }
    fn visit_chunks(
        &self,
        _: Option<Extent>,
        _: usize,
        visit: &mut dyn FnMut(Vec<Feature>) -> rustgis_data::Result<()>,
    ) -> rustgis_data::Result<Batch> {
        if self.size == 0 {
            visit(self.ds.features.iter().take(1).cloned().collect())?;
            return Err(rustgis_data::DataError::Format("cancelled after a source failure".into()));
        }
        for chunk in self.ds.features.chunks(self.size) {
            visit(chunk.to_vec())?;
        }
        Ok(Batch { complete: self.size != usize::MAX, matched: self.ds.features.len() as u64, ..Default::default() })
    }
}
fn streamed(layer: &Layer, size: usize) -> Layer {
    streamed_kind(layer, size, false)
}

/// Lets the streamed layers' background reads of `view` land first, as the screen does between
/// frames. A render then finds the view read and starts no read of its own, which could land
/// mid-test (on a busy machine) and replace the owner's rows.
fn settle(map: &mut Map, view: &View) {
    for _ in 0..2000 {
        let pending = if view.camera.pitch > 0.0 {
            sync_tilted_view(map, view)
        } else {
            let scale = map.ground_res_at(&view.camera) / rustgis_geom::PIXEL_M;
            map.sync_sources(&view_lonlat(map, view), scale, false)
        };
        if !pending {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: legacy polling for streamed map reads
    }
    panic!("the background reads did not land");
}

fn streamed_kind(layer: &Layer, size: usize, native: bool) -> Layer {
    let ds = layer.dataset.clone();
    let info = SourceInfo {
        name: ds.name.clone(),
        format: "test",
        geometry_type: ds.geometry_type,
        fields: ds.fields.clone(),
        extent: ds.extent(),
        count: Some(ds.features.len() as u64),
        crs: if native { "EPSG:3857".into() } else { "EPSG:4326".into() },
        indexed: true,
        notes: Default::default(),
        zm_dropped: false,
        crs_block: None,
    };
    let mut l = layer.clone();
    l.dataset.features = ds.features.iter().take(1).cloned().collect::<Vec<_>>().into();
    l.source = Some(SourceLayer::from_path("test.shp", None, Box::new(Chunks { info, ds, size })));
    l
}

#[test]
fn complete_chunks_preserve_painter_order_filters_transparency_labels_and_selection() {
    // Keep selected interaction rows authoritative even if source synchronization completes
    // during this test. Complete traversal still emits the original file order.
    struct SelectedSample(Chunks);
    impl FeatureSource for SelectedSample {
        fn info(&self) -> &SourceInfo {
            self.0.info()
        }
        fn read(&self, _: &Request) -> rustgis_data::Result<Batch> {
            Ok(Batch {
                features: [5, 3].iter().filter_map(|row| self.0.ds.features.get(*row).cloned()).collect(),
                matched: self.0.ds.features.len() as u64,
                complete: false,
                skipped: 0,
                unread_dates: Vec::new(),
                rounded_dates: Vec::new(),
                null_text: Vec::new(),
                notes: Default::default(),
                not_utf8: Vec::new(),
                every_row: None,
            })
        }
        fn streams_chunks(&self) -> bool {
            true
        }
        fn visit_chunks(
            &self,
            extent: Option<Extent>,
            bytes: usize,
            visit: &mut dyn FnMut(Vec<Feature>) -> rustgis_data::Result<()>,
        ) -> rustgis_data::Result<Batch> {
            self.0.visit_chunks(extent, bytes, visit)
        }
    }
    let mut ds =
        Dataset::new("overlap", GeometryType::Polygon, vec![Field::new("name", FieldType::Text), Field::new("value", FieldType::Integer)]);
    for i in 0..37 {
        let x = (i % 7) as f64 * 0.015 - 0.05;
        let y = (i % 5) as f64 * 0.015 - 0.03;
        ds.push(
            Some(Geometry::Polygon(vec![vec![vec![
                Coord::new(x, y),
                Coord::new(x + 0.04, y),
                Coord::new(x + 0.04, y + 0.04),
                Coord::new(x, y + 0.04),
                Coord::new(x, y),
            ]]])),
            vec![Value::Text(format!("p{i}")), Value::Int(i)],
        );
    }
    let mut m = Map::new("test");
    m.add_dataset(ds);
    m.camera = Camera::new(rustgis_geom::lonlat_to_merc(Coord::new(0.02, 0.02)), 80.0);
    let l = &mut m.layers[0];
    l.transparency = 0.35;
    l.selection = vec![5, 3];
    l.definition_query = Some("value >= 3".into());
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    l.renderer = Renderer::Single(Symbol { fill: Rgba::new(210, 60, 25, 120), ..Symbol::default_for(GeometryType::Polygon, l.id) });
    let view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: m.camera, sky: false };
    for extrusion in [None, Some(true), Some(false)] {
        m.layers[0].extrusion = extrusion.map(|shadows| rustgis_map::effects::Extrusion { height: 1500.0, shadows, ..Default::default() });
        let expected = render(&mut m.clone(), &view).unwrap();
        for size in [1, 3, 11, 100] {
            let mut actual = m.clone();
            actual.layers[0] = streamed(&m.layers[0], size);
            // Selected source rows are deliberately ordered differently from file order.
            actual.layers[0].dataset.features =
                [5, 3].iter().map(|row| m.layers[0].dataset.features[*row].clone()).collect::<Vec<_>>().into();
            actual.layers[0].selection = vec![0, 1];
            let info = actual.layers[0].source.as_ref().unwrap().info().unwrap().clone();
            actual.layers[0].source = Some(SourceLayer::from_path(
                "selected.shp",
                None,
                Box::new(SelectedSample(Chunks { info, ds: m.layers[0].dataset.clone(), size })),
            ));

            let Some(RenderOutput::Cpu(got)) = render_with_backend(&mut actual, &view, true, Backend::Cpu) else {
                panic!("complete selected frame");
            };
            assert!(got.pixmap.data() == expected.pixmap.data(), "chunk size {size} changed pixels");
            assert_eq!(got.labels.iter().map(|l| &l.text).collect::<Vec<_>>(), expected.labels.iter().map(|l| &l.text).collect::<Vec<_>>());
        }
    }
}

type ReportAttempt = fn(&mut FrameReports, bool);

thread_local! {
    static REPORT_ATTEMPT: std::cell::Cell<Option<ReportAttempt>> = const { std::cell::Cell::new(None) };
}

pub(super) fn report_test_attempt(reports: &mut FrameReports, retry: bool) {
    if let Some(report) = REPORT_ATTEMPT.get() {
        report(reports, retry);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn linked_projection_is_rebuilt_when_geometry_changes_during_a_draw() {
    use std::sync::{
        Arc,
        atomic::{AtomicU8, Ordering::Relaxed},
    };

    // Exercise both budgets in fresh processes before the memory planner reads its override.
    const CHILD: &str = "RUSTGIS_TEST_LINKED_PROJECTION_BUDGET";
    let reuse = match std::env::var_os(CHILD) {
        None => {
            for (case, bytes) in [("retry", "8589934592"), ("uncached", "1")] {
                let child = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "stream_tests::linked_projection_is_rebuilt_when_geometry_changes_during_a_draw"])
                    .env(CHILD, case)
                    .env(rustgis_data::memory::OVERRIDE, bytes)
                    .output()
                    .unwrap();
                assert!(
                    child.status.success(),
                    "{case}: {}{}",
                    String::from_utf8_lossy(&child.stdout),
                    String::from_utf8_lossy(&child.stderr)
                );
            }
            return;
        }
        Some(case) => case == "retry",
    };

    // The file is unchanged at the beginning of the second frame. Once that frame reads its
    // chunk, the source reports a changed version and subsequent reads see the moved feature.
    struct Changing {
        first: Chunks,
        moved: Chunks,
        phase: Arc<AtomicU8>,
        discarded_read: Option<u32>,
    }
    impl FeatureSource for Changing {
        fn info(&self) -> &SourceInfo {
            self.first.info()
        }
        fn read(&self, request: &Request) -> rustgis_data::Result<Batch> {
            if self.phase.load(Relaxed) == 2 { self.moved.read(request) } else { self.first.read(request) }
        }
        fn streams_chunks(&self) -> bool {
            true
        }
        fn visits_ids(&self) -> bool {
            true
        }
        fn same_as_opened(&self) -> rustgis_data::Result<bool> {
            Ok(self.phase.load(Relaxed) != 2)
        }
        fn visit_chunks(
            &self,
            extent: Option<Extent>,
            bytes: usize,
            visit: &mut dyn FnMut(Vec<Feature>) -> rustgis_data::Result<()>,
        ) -> rustgis_data::Result<Batch> {
            match self.phase.load(Relaxed) {
                2 => self.moved.visit_chunks(extent, bytes, visit),
                phase => {
                    let read = self.first.visit_chunks(extent, bytes, visit)?;
                    if phase == 1
                        && let Some(held) = self.discarded_read
                    {
                        // Simulate results reported during the abandoned draw. Their underlying
                        // jobs may have finished by the time the new source is drawn.
                        note_held_id(held);
                        fonts::PENDING_CJK_HIT.set(true);
                        self.phase.store(2, Relaxed);
                    }
                    Ok(read)
                }
            }
        }
    }

    let mut ds = Dataset::new("changing", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    let mut obstacles = Dataset::new("obstacles", GeometryType::Point, vec![]);
    obstacles.push(Some(Geometry::Point(Coord::new(-0.04, 0.03))), vec![]);
    let mut map = Map::new("changing");
    let mut held = Dataset::new("held", GeometryType::Point, vec![]);
    held.held_in = rustgis_data::raster::Crs::Epsg(31467);
    held.push(Some(Geometry::Point(Coord::new(1e15, 5_400_000.0))), vec![]);
    let held_id = map.add_dataset(held);
    map.layer_mut(held_id).unwrap().visible = false;
    let obstacle_layer = map.add_dataset(obstacles);
    map.layer_mut(obstacle_layer).unwrap().labels.obstacle_weight = 5;
    let mut one_line = Dataset::new("dashes", GeometryType::Polyline, vec![]);
    let line = |y| Some(Geometry::Line(vec![vec![Coord::new(-0.06, y), Coord::new(0.06, y)]]));
    one_line.push(line(-0.04), vec![]);
    let mut two_lines = one_line.clone();
    two_lines.push(line(-0.02), vec![]);
    let dash_layer = map.add_dataset(one_line.clone());
    map.layer_mut(dash_layer).unwrap().line_strokes =
        vec![LineStroke { dash: rustgis_map::symbology::Dash::new(&[0.2, 0.2]), ..Default::default() }];
    map.add_dataset(ds.clone());
    map.camera = Camera::new(Coord::new(0.0, 0.0), 80.0);
    let view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: map.camera, sky: false };

    let mut moved = ds.clone();
    moved.features.set_geometry(0, Some(Geometry::Point(Coord::new(0.05, 0.0))), &mut rustgis_data::ZmDrops::default());
    let mut reference = map.clone();
    reference.layers[0].dataset.features = moved.features.clone();
    // Keep the frame's picture out of this test so every attempt gathers its own obstacles.
    let draw = |map: &mut Map| render_cpu(map, &view, true, false, &mut None, &Env::default());
    let expected = draw(&mut reference).unwrap();
    approximations::take();
    let info = SourceInfo {
        name: ds.name.clone(),
        format: "test",
        geometry_type: ds.geometry_type,
        fields: vec![],
        extent: ds.extent().union(&moved.extent()),
        count: Some(1),
        crs: "EPSG:4326".into(),
        indexed: false,
        notes: Default::default(),
        zm_dropped: false,
        crs_block: None,
    };
    let phase = Arc::new(AtomicU8::new(0));
    let dash_info = SourceInfo {
        name: two_lines.name.clone(),
        geometry_type: two_lines.geometry_type,
        extent: two_lines.extent(),
        count: Some(2),
        ..info.clone()
    };
    map.layer_mut(dash_layer).unwrap().source = Some(SourceLayer::from_path(
        "dashes.shp",
        None,
        Box::new(Changing {
            first: Chunks { info: dash_info.clone(), ds: two_lines, size: 2 },
            moved: Chunks { info: dash_info, ds: one_line, size: 2 },
            phase: Arc::clone(&phase),
            discarded_read: None,
        }),
    ));
    map.layers[0].source = Some(SourceLayer::from_path(
        "changing.shp",
        None,
        Box::new(Changing {
            first: Chunks { info: info.clone(), ds, size: 1 },
            moved: Chunks { info, ds: moved, size: 1 },
            phase: Arc::clone(&phase),
            discarded_read: Some(held_id),
        }),
    ));

    let first = draw(&mut map).unwrap();
    assert!(first.pixmap.data() != expected.pixmap.data(), "the moved point changes the frame");
    let cached = map.layers[0].source.as_ref().unwrap().projected_bytes();
    if reuse {
        assert!(cached > 0, "the first draw must warm the projection cache");
        phase.store(1, Relaxed);
    } else {
        assert_eq!(cached, 0, "the tiny budget must disable projection caching");
        phase.store(2, Relaxed);
    }

    let warm_notes = approximations::take();
    assert!(warm_notes.iter().any(|n| n.text.starts_with("dashes: 2 dashed line(s) drawn solid")), "{warm_notes:?}");
    approximations::note("earlier".into(), "An earlier frame's notice".into());
    approximations::obstacles_left_out("earlier frame", 3);
    let previous_limit = OBSTACLE_LIMIT.replace(Some(0));
    SHADOW_NOTICES.with_borrow_mut(|notes| notes.push("earlier shadow notice".into()));
    REPORT_ATTEMPT.set(Some(|reports, retry| {
        if retry {
            reports.shadow_notices.push("abandoned shadow notice".into());
            reports.shadows_pending = true;
            reports.turns_pending = true;
        } else {
            reports.shadow_notices.push("kept shadow notice".into());
        }
    }));
    let (retried, cjk_pending) = fonts::track_pending_cjk(|| draw(&mut map));
    REPORT_ATTEMPT.set(None);
    OBSTACLE_LIMIT.set(previous_limit);
    let counted = approximations::obstacles_counted();
    let notes = approximations::take();
    assert!(notes.iter().any(|n| n.text == "An earlier frame's notice"), "{notes:?}");
    assert!(
        notes.iter().any(|n| n.text.starts_with("dashes: 1 dashed line(s) drawn solid")),
        "only the accepted frame's dash notice survives: {notes:?}"
    );
    assert_eq!(counted.get("earlier frame"), Some(&3));
    assert_eq!(counted.get("obstacles"), Some(&1), "only the accepted frame counts its omissions");
    assert_eq!(
        (SHADOWS_TO_COME.replace(false), TURNS_TO_COME.replace(false), take_shadow_notices()),
        (false, false, vec!["earlier shadow notice".to_string(), "kept shadow notice".to_string()]),
        "the abandoned frame's reports must be discarded"
    );
    assert!(map.layer(held_id).unwrap().unplaced_drawn().is_none(), "the held layer was read only by the abandoned frame");
    assert!(!cjk_pending, "only the abandoned frame was waiting for CJK fonts");
    let retried = retried.unwrap();
    assert_eq!(phase.load(Relaxed), 2);
    assert!(retried.pixmap.data() == expected.pixmap.data());
    let source = map.layers[0].source.as_ref().unwrap();
    assert!(source.error.is_none());
    assert_eq!(source.projected_bytes(), 0);

    // Pending flags from kept attempts are combined with those of previous frames.
    REPORT_ATTEMPT.set(Some(|reports, _| reports.shadows_pending = true));
    TURNS_TO_COME.set(true);
    let next = draw(&mut map).unwrap();
    REPORT_ATTEMPT.set(None);
    assert_eq!((SHADOWS_TO_COME.replace(false), TURNS_TO_COME.replace(false)), (true, true));
    assert!(next.pixmap.data() == expected.pixmap.data());
    assert_eq!(map.layers[0].source.as_ref().unwrap().projected_bytes(), 0);
}

#[test]
fn complete_chunks_accumulate_point_bins_across_boundaries() {
    let mut ds = Dataset::new("points", GeometryType::Point, vec![]);
    for i in 0..211 {
        ds.push(Some(Geometry::Point(Coord::new((i % 13) as f64 * 0.002, (i % 7) as f64 * 0.002))), vec![]);
    }
    let mut m = Map::new("test");
    m.add_dataset(ds);
    m.camera = Camera::new(Coord::new(0.0, 0.0), 30.0);
    m.layers[0].aggregation = Some(rustgis_map::effects::Aggregation::bins(false, 18.0));
    m.layers[0].selection = vec![0];
    let view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: m.camera, sky: false };
    let expected = render(&mut m.clone(), &view).unwrap();
    for size in [1, 17, 300] {
        let mut actual = m.clone();
        actual.layers[0] = streamed(&m.layers[0], size);

        let got = render(&mut actual, &view).unwrap();
        assert!(
            got.pixmap.data() == expected.pixmap.data(),
            "aggregation changed across chunks: {:?}",
            got.pixmap.data().iter().zip(expected.pixmap.data()).position(|(a, b)| a != b)
        );
    }
}

/// A heat map read in place sums every batch's points before it is coloured (#882 piece 8b):
/// the picture is the one the whole layer gives, however the source cuts its chunks.
#[test]
fn complete_chunks_accumulate_a_heat_map_across_boundaries() {
    let mut ds = Dataset::new("points", GeometryType::Point, vec![]);
    for i in 0..211 {
        ds.push(Some(Geometry::Point(Coord::new((i % 13) as f64 * 0.002, (i % 7) as f64 * 0.002))), vec![]);
    }
    let mut m = Map::new("test");
    m.add_dataset(ds);
    m.camera = Camera::new(Coord::new(0.0, 0.0), 30.0);
    // Weighed by `@row_number`, which keeps its place in the layer in every chunk.
    let heat = rustgis_map::effects::HeatMap { radius: 12.0, weight: Some("@row_number".into()), ..Default::default() };
    m.layers[0].aggregation =
        Some(rustgis_map::effects::Aggregation { heat: Some(heat), ..rustgis_map::effects::Aggregation::bins(true, 24.0) });
    let view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: m.camera, sky: false };
    let expected = render(&mut m.clone(), &view).unwrap();
    let mut hidden = m.clone();
    hidden.layers[0].visible = false;
    assert!(render(&mut hidden, &view).unwrap().pixmap.data() != expected.pixmap.data(), "the heat map draws");
    for size in [1, 17, 300] {
        let mut actual = m.clone();
        actual.layers[0] = streamed(&m.layers[0], size);
        let got = render(&mut actual, &view).unwrap();
        assert!(
            got.pixmap.data() == expected.pixmap.data(),
            "the heat map changed across chunks of {size}: {:?}",
            got.pixmap.data().iter().zip(expected.pixmap.data()).position(|(a, b)| a != b)
        );
    }
}

#[test]
fn complete_chunks_use_the_entire_mask_source() {
    let rectangle = |x: f64, y: f64, w: f64, h: f64| {
        Geometry::Polygon(vec![vec![vec![
            Coord::new(x, y),
            Coord::new(x + w, y),
            Coord::new(x + w, y + h),
            Coord::new(x, y + h),
            Coord::new(x, y),
        ]]])
    };
    let mut m = Map::new("mask");
    let mut ds = Dataset::new("ink", GeometryType::Polygon, vec![]);
    ds.push(Some(rectangle(-0.2, -0.15, 0.4, 0.3)), vec![]);
    let ink = m.add_dataset(ds);
    let mut ds = Dataset::new("mask", GeometryType::Polygon, vec![]);
    for i in 0..5 {
        ds.push(Some(rectangle(i as f64 * 0.05 - 0.12, -0.08, 0.025, 0.16)), vec![]);
    }
    let mask = m.add_dataset(ds);
    m.layer_mut(mask).unwrap().visible = false;
    m.layer_mut(ink).unwrap().mask = Some("mask".into());
    m.camera = Camera::new(Coord::new(0.0, 0.0), 100.0);
    let view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: m.camera, sky: false };
    let expected = render(&mut m.clone(), &view).unwrap();
    for size in [1, 3, 10] {
        let mut actual = m.clone();
        *actual.layer_mut(mask).unwrap() = streamed(m.layer(mask).unwrap(), size);

        let got = render(&mut actual, &view).unwrap();
        assert!(got.pixmap.data() == expected.pixmap.data(), "a mask lost features across chunks");
    }
}

#[test]
fn complete_chunks_preserve_reused_stroke_paths_with_overlap_and_alpha() {
    let mut ds = Dataset::new("overlapping lines", GeometryType::Polyline, vec![Field::new("value", FieldType::Integer)]);
    for i in 0..37 {
        let y = (i % 5) as f64 * 0.006 - 0.012;
        ds.push(
            Some(Geometry::Line(vec![
                vec![Coord::new(-0.06, y), Coord::new(0.0, y + 0.02), Coord::new(0.06, y)],
                vec![Coord::new(-0.04, -y), Coord::new(0.04, -y)],
            ])),
            vec![Value::Int(i)],
        );
    }
    let mut base = Map::new("stroke paths");
    base.basemap = rustgis_map::Basemap::Blank;
    base.add_dataset(ds);
    let layer = &mut base.layers[0];
    layer.definition_query = Some("value < 34".into());
    layer.selection = vec![0];
    layer.line_strokes = vec![
        LineStroke { offset: 3.0, width: Some(6.0), color: Some(Rgba::new(20, 40, 180, 120)), ..Default::default() },
        LineStroke { offset: 3.0, width: Some(2.0), color: Some(Rgba::new(220, 30, 40, 180)), ..Default::default() },
        LineStroke { offset: -2.0, width: Some(1.5), color: Some(Rgba::new(40, 180, 80, 200)), ..Default::default() },
    ];
    for transparency in [0.0, 0.35] {
        base.layers[0].transparency = transparency;
        for ppp in [1.0, 1.5, 2.0] {
            let view =
                View { width: 240.0, height: 180.0, pixels_per_point: ppp, camera: Camera::new(Coord::new(0.0, 0.0), 80.0), sky: false };
            let expected = render(&mut base.clone(), &view).unwrap();
            for size in [1, 3, 11, 100] {
                let mut actual = base.clone();
                actual.layers[0] = streamed(&base.layers[0], size);
                settle(&mut actual, &view);
                let owner = actual.layers[0].dataset.features.clone();
                let got = render(&mut actual, &view).unwrap();
                assert!(got.pixmap.data() == expected.pixmap.data(), "size={size} ppp={ppp} transparency={transparency}");
                assert_eq!(actual.layers[0].dataset.features, owner);
                assert_eq!(render_png(&mut actual, &view).unwrap(), render_png(&mut base.clone(), &view).unwrap());
            }
        }
    }
}

#[test]
fn complete_chunks_preserve_label_classes_projection_rotation_and_png_export() {
    let mut ds =
        Dataset::new("lines", GeometryType::Polyline, vec![Field::new("name", FieldType::Text), Field::new("value", FieldType::Integer)]);
    for i in 0..23 {
        let y = i as f64 * 0.004 - 0.04;
        ds.push(
            Some(Geometry::Line(vec![vec![Coord::new(-0.06, y), Coord::new(0.0, y + 0.006), Coord::new(0.06, y)]])),
            vec![Value::Text(format!("line {i}")), Value::Int(i)],
        );
    }
    let mut base = Map::new("classes");
    base.add_dataset(ds);
    let l = &mut base.layers[0];
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    let mut class = l.labels.default.clone();
    class.name = "large".into();
    class.where_ = Some("value >= 10".into());
    class.size = 18.0;
    class.color = Rgba::rgb(180, 20, 30);
    class.bold = true;
    l.labels.classes.push(class);
    l.display_filters.push(rustgis_map::effects::DisplayFilter {
        name: "subset".into(),
        min_scale: None,
        max_scale: None,
        where_: "value < 20".into(),
    });
    l.selection = vec![0];
    l.line_strokes = vec![
        rustgis_map::LineStroke { color: Some(Rgba::rgb(20, 20, 20)), width: Some(5.0), offset: 3.0, ..Default::default() },
        rustgis_map::LineStroke { color: Some(Rgba::rgb(240, 180, 40)), width: Some(2.0), offset: 3.0, ..Default::default() },
    ];
    let view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 80.0), sky: false };
    for projection in [rustgis_map::Projection::default(), rustgis_map::Projection::Custom("robinson".into())] {
        base.projection = projection;
        for bearing in [0.0, 25.0] {
            let view = View { camera: Camera { bearing, ..view.camera }, ..view };
            let expected = render(&mut base.clone(), &view).unwrap();
            assert!(!expected.labels.is_empty());
            assert!(expected.labels.iter().any(|l| l.bold));
            for size in [1, 3, 11, 100] {
                let mut actual = base.clone();
                actual.layers[0] = streamed(&base.layers[0], size);
                let got = render(&mut actual, &view).unwrap();
                assert_eq!(got.labels, expected.labels, "label class or placement changed");
                assert!(got.pixmap.data() == expected.pixmap.data(), "line rendering changed");
                assert_eq!(render_png(&mut actual, &view).unwrap(), render_png(&mut base.clone(), &view).unwrap(), "PNG export changed");
            }
        }
    }
}

#[test]
fn complete_chunks_fail_without_publishing_a_partial_frame() {
    let mut ds = Dataset::new("failure", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    let mut map = Map::new("failure");
    map.add_dataset(ds);
    map.layers[0] = streamed(&map.layers[0], 0);
    let view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: map.camera, sky: false };
    assert!(render(&mut map, &view).is_none());
    assert!(map.layers[0].source.as_ref().unwrap().error.as_ref().unwrap().contains("cancelled"));
}

/// Complete drawing clears the chunk source and uses its display budget independently
/// of the interaction window, even when that window can retain only one byte.
#[test]
fn complete_chunks_use_whole_layer_lod_decisions() {
    let mut ds = Dataset::new("detailed", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    for row in 0..11 {
        let points = (0..20_001).map(|i| Coord::new(-0.1 + i as f64 * 0.00001, row as f64 * 0.004 + (i % 2) as f64 * 0.000001)).collect();
        ds.push(Some(Geometry::Line(vec![points])), vec![Value::Text(format!("line {row}"))]);
    }
    let mut base = Map::new("LOD");
    base.add_dataset(ds);
    let view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 80.0), sky: false };
    for labelled in [false, true] {
        let mut variant = base.clone();
        variant.layers[0].labels.enabled = labelled;
        variant.layers[0].labels.default.field = "name".into();
        let expected = render(&mut variant.clone(), &view).unwrap();
        if labelled {
            assert!(!expected.labels.is_empty(), "the exact-consumer case must place real labels");
        }
        for size in [1, 3, 20] {
            for budget in [0, 1] {
                let mut actual = variant.clone();
                actual.layers[0] = streamed(&variant.layers[0], size);
                actual.layers[0].source.as_mut().unwrap().byte_budget = budget;
                LOD_PATHS.set((0, 0));
                let got = render(&mut actual, &view).unwrap();
                let chunks = 11usize.div_ceil(size);
                let paths = if labelled { (0, chunks) } else { (chunks, 0) };
                assert_eq!(LOD_PATHS.get(), paths, "label consumers must select exact projection, plain chunks the display path");
                assert_eq!(got.labels, expected.labels);
                assert!(
                    got.pixmap.data() == expected.pixmap.data(),
                    "whole-layer LOD changed at chunk size {size}, interaction budget {budget}, labelled {labelled}"
                );
            }
        }
    }
}

#[test]
fn perspective_uses_complete_isolated_fallback() {
    let mut ds = Dataset::new("upright", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    for i in 0..13 {
        ds.push(Some(Geometry::Point(Coord::new((i % 5) as f64 * 0.01, (i / 5) as f64 * 0.01))), vec![Value::Text(format!("point {i}"))]);
    }
    let mut base = Map::new("perspective");
    base.add_dataset(ds);
    base.layers[0].labels.enabled = true;
    base.layers[0].labels.default.field = "name".into();
    base.layers[0].selection = vec![0];
    let view = View {
        width: 320.0,
        height: 240.0,
        pixels_per_point: 1.0,
        camera: Camera { pitch: 35.0, ..Camera::new(Coord::new(0.0, 0.0), 80.0) },
        sky: false,
    };
    let expected = render(&mut base.clone(), &view).unwrap();
    for size in [1, 3, 20] {
        let mut actual = base.clone();
        actual.layers[0] = streamed(&base.layers[0], size);
        settle(&mut actual, &view);
        let before = actual.layers[0].dataset.features.clone();
        let got = render(&mut actual, &view).unwrap();
        assert_eq!(got.labels, expected.labels);
        assert!(got.pixmap.data() == expected.pixmap.data());
        // The complete chunks never reach the interaction rows. Compared by value, not by
        // allocation: the layer's background read can finish mid-render and install the same
        // one-row sample again as a new allocation.
        assert_eq!(actual.layers[0].dataset.features, before);
        assert_eq!(actual.layers[0].selection, vec![0]);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn actual_shapefile_export_is_complete_despite_one_row_interaction_limit() {
    // Keep this Shapefile's index out of the user's cache (#1230).
    rustgis_data::source::shp::use_temporary_index_dir();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("complete.shp");
    let mut ds =
        Dataset::new("complete", GeometryType::Point, vec![Field::new("name", FieldType::Text), Field::new("value", FieldType::Integer)]);
    for i in 0..29 {
        ds.push(
            Some(Geometry::Point(Coord::new((i % 7) as f64 * 0.02 - 0.06, (i / 7) as f64 * 0.02 - 0.04))),
            vec![Value::Text(format!("p{i}")), Value::Int(i)],
        );
    }
    for (ext, bytes) in rustgis_data::io::shapefile_parts(&ds).unwrap().0 {
        std::fs::write(path.with_extension(ext), bytes).unwrap();
    }
    let source = rustgis_data::source::shp::ShpSource::open_path(&path, "complete").unwrap();
    ds.fields = source.info().fields.clone();
    ds.features = source.read(&Request::all()).unwrap().features.into();
    let mut base = Map::new("complete");
    base.add_dataset(ds);
    base.layers[0].labels.enabled = true;
    base.layers[0].labels.default.field = "name".into();
    base.layers[0].selection = vec![0];
    let symbol = base.layers[0].symbol(0);
    let renderers = vec![
        Renderer::Single(symbol),
        Renderer::unique(&base.layers[0].dataset, &[], "value", rustgis_map::Ramp::Ember, symbol).unwrap(),
        Renderer::graduated(
            &base.layers[0].dataset,
            &[],
            "value",
            4,
            rustgis_map::ClassMethod::EqualInterval,
            rustgis_map::Ramp::Ember,
            symbol,
        )
        .unwrap(),
        Renderer::proportional(&base.layers[0].dataset, &[], "value", symbol).unwrap(),
    ];
    let view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 100.0), sky: false };
    for renderer in renderers {
        base.layers[0].renderer = renderer;
        let expected = render(&mut base.clone(), &view).unwrap();
        assert!(expected.labels.len() > 1);
        let mut actual = base.clone();
        actual.layers[0].dataset.features = base.layers[0].dataset.features.iter().take(1).cloned().collect::<Vec<_>>().into();
        let mut source = SourceLayer::from_path(
            path.to_string_lossy(),
            None,
            Box::new(rustgis_data::source::shp::ShpSource::open_path(&path, "complete").unwrap()),
        );
        source.limit = 1;
        actual.layers[0].source = Some(source);
        let bytes = render_png(&mut actual, &view).unwrap();
        assert_eq!(bytes, render_png(&mut base.clone(), &view).unwrap());
        assert_eq!(actual.layers[0].dataset.features.len(), 1, "export must not replace the interaction window");
        if let Ok(path) = std::env::var("RUSTGIS_CHUNK_TEST_PNG") {
            std::fs::write(path, bytes).unwrap();
        }
    }
}

#[test]
fn partial_source_failure_and_incomplete_summary_reach_unchanged_owner() {
    let mut ds = Dataset::new("failure", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    let mut base = Map::new("failure");
    base.add_dataset(ds);
    for (size, message) in [(0, "cancelled"), (usize::MAX, "incomplete")] {
        let mut map = base.clone();
        map.layers[0] = streamed(&base.layers[0], size);
        let view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: map.camera, sky: false };
        settle(&mut map, &view);
        let mut worker = map.clone();
        assert!(render(&mut worker, &view).is_none());
        // The error below can only come from the worker.
        assert!(map.layers[0].source.as_ref().unwrap().error.is_none());
        map.adopt_caches(&worker);
        assert!(map.layers[0].source.as_ref().unwrap().error.as_ref().unwrap().contains(message));
        map.layers[0].source.as_mut().unwrap().error = None;
        map.layers[0].touch_geometry();
        map.adopt_caches(&worker);
        assert!(map.layers[0].source.as_ref().unwrap().error.is_none());
    }
}

/// An export says a chart's notices of the rows its page drew (#3156): a streamed layer holding
/// none before the page is drawn is listed with those the frame read.
#[test]
fn drawn_charts_list_the_rows_a_streamed_layer_held_as_drawn() {
    use rustgis_map::layout::{ElementKind, Layout};
    let mut ds = Dataset::new("points", GeometryType::Point, vec![Field::new("value", FieldType::Integer)]);
    ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Int(5)]);
    let mut map = Map::new("streamed");
    map.add_dataset(ds);
    map.layers[0] = streamed(&map.layers[0], 1);
    map.layers[0].dataset.features = Vec::new().into();
    let mut page = Layout::new("page", 140.0, 100.0);
    let frame = serde_json::json!({"MapFrame": {"map": "streamed", "center": {"x": 0.0, "y": 0.0}, "scale": 300000.0}});
    let frame = page.add("map", (0.0, 0.0, 60.0, 60.0), serde_json::from_value(frame).unwrap());
    let chart = serde_json::json!({"Chart": {"frame": frame, "layer": "points", "field": "value"}});
    let chart: ElementKind = serde_json::from_value(chart).unwrap();
    let id = page.add("chart", (70.0, 0.0, 60.0, 40.0), chart);
    let mut maps = [map];
    let (drawn, charts) = layout::drawn_charts(|| layout::render(&page, &mut maps, 72.0, &layout::PageInfo::default()));
    drawn.unwrap();
    let [(listed, data)] = &charts[..] else { panic!("{charts:?}") };
    assert_eq!((*listed, data.bars.len()), (id, 1));
}

#[test]
fn layout_export_keeps_all_drawn_legend_classes() {
    use rustgis_map::layout::{ElementKind, FrameShape, INDICATOR_COLOR, INDICATOR_WIDTH, Layout};
    let mut ds = Dataset::new("classes", GeometryType::Point, vec![Field::new("value", FieldType::Integer)]);
    for i in 0..12 {
        ds.push(Some(Geometry::Point(Coord::new((i % 4) as f64 * 0.02, (i / 4) as f64 * 0.02))), vec![Value::Int(i)]);
    }
    let mut base = Map::new("legend");
    base.add_dataset(ds);
    let layer = &mut base.layers[0];
    layer.renderer = Renderer::unique(&layer.dataset, &[], "value", rustgis_map::Ramp::Ember, layer.symbol(0)).unwrap();
    layer.definition_query = Some("value >= 2".into());
    let mut page = Layout::new("page", 140.0, 100.0);
    let frame = page.add(
        "map",
        (0.0, 0.0, 85.0, 95.0),
        ElementKind::MapFrame {
            map: base.name.clone(),
            center: Coord::new(0.02, 0.02),
            scale: 300000.0,
            shape: FrameShape::Rectangle,
            grid: None,
            grids: Vec::new(),
            sections: Vec::new(),
            extent_of: None,
            extent_color: INDICATOR_COLOR,
            extent_width: INDICATOR_WIDTH,
            extent_fill: None,
            more_extents: Vec::new(),
            extent_numbers: false,
            hide_graticule: false,
            theme: None,
            border_color: rustgis_map::layout::FRAME_BORDER_COLOR,
            border_width: rustgis_map::layout::FRAME_BORDER_WIDTH,
            bearing: 0.0,
            pitch: 0.0,
        },
    );
    page.add(
        "legend",
        (90.0, 0.0, 45.0, 95.0),
        ElementKind::Legend {
            frame,
            title: "classes".into(),
            all_classes: false,
            hide_other: false,
            show_no_data: false,
            exclude: vec![],
            layer_order: Default::default(),
            column_breaks: Default::default(),
            one_row: false,
            columns: 1,
            labels: Default::default(),
            color: None,
            text_size: rustgis_map::layout::LEGEND_TEXT_PT,
            fit: rustgis_map::layout::LegendFit::Manual,
            show_layer_names: rustgis_map::layout::LayerNames::Shown,
            class_labels: Default::default(),
            hidden_classes: Default::default(),
            headings: Default::default(),
            class_details: Default::default(),
            patches: Default::default(),
            show_counts: Default::default(),
            subtitle: Default::default(),
            sizes: Default::default(),
            patch_width: rustgis_map::layout::LEGEND_PATCH_WIDTH_PT,
            patch_height: rustgis_map::layout::LEGEND_PATCH_HEIGHT_PT,
            patch_shape: Default::default(),
            line_patch: Default::default(),
            scaling: Default::default(),
            wrap_width: None,
            font: Default::default(),
            font_name: None,
            styles: Default::default(),
            halo: Default::default(),
        },
    );
    let expected = layout::render(&page, &mut [base.clone()], 96.0, &layout::PageInfo::default()).unwrap();
    for size in [1, 3, 20] {
        let mut actual = base.clone();
        actual.layers[0] = streamed(&base.layers[0], size);
        let got = layout::render(&page, &mut [actual], 96.0, &layout::PageInfo::default()).unwrap();
        assert!(got.data() == expected.data(), "layout/legend changed at chunk size {size}");
    }
    let mut failed = base.clone();
    failed.layers[0] = streamed(&base.layers[0], 0);
    assert!(layout::render(&page, &mut [failed], 96.0, &layout::PageInfo::default()).is_err());

    #[cfg(not(target_arch = "wasm32"))]
    {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("classes.shp");
        rustgis_data::io::write_path(&base.layers[0].dataset, &path).unwrap();
        let source = SourceLayer::from_path(path.to_string_lossy(), None, rustgis_data::source::open_path(&path, None).unwrap());
        // SVG records elements separately: visit the legend before the frame can fail instead.
        page.elements.reverse();
        for missing in [false, true] {
            if missing {
                std::fs::remove_file(&path).unwrap();
            }
            for format in ["png", "pdf", "svg"] {
                let mut map = base.clone();
                map.layers[0].name = "Survey classes".into();
                map.layers[0].source = Some(source.clone());
                let info = layout::PageInfo::default();
                let maps = std::slice::from_mut(&mut map);
                let result = match format {
                    "png" => layout::render(&page, maps, 96.0, &info).map(|_| ()),
                    "pdf" => layout::render_drawing(&page, maps, 96.0, &info).map(|_| ()),
                    _ => crate::svg::layout_svg(&page, maps, 96.0, &info).map(|_| ()),
                };
                if missing {
                    let error = result.unwrap_err();
                    assert!(error.starts_with("Survey classes: "), "{format}: {error}");
                    for detail in [path.to_str().unwrap(), "moved or deleted", "Repair Data Source"] {
                        assert!(error.contains(detail), "{format}: missing {detail:?} in {error:?}");
                    }
                } else {
                    assert!(result.is_ok(), "{format}: {result:?}");
                }
            }
        }
    }
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn legend_sizing_clears_recovered_source_errors_and_reports_a_later_failure() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("classes.shp");
    let moved = dir.path().join("moved.shp");
    let mut ds = Dataset::new("classes", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let source = SourceLayer::from_path(path.to_string_lossy(), None, rustgis_data::source::open_path(&path, None).unwrap());
    let mut map = Map::new("legend recovery");
    let id = map.add_streamed("Survey classes", source);
    let mut first_error = None;
    for missing in [false, true, false, true] {
        if missing {
            std::fs::rename(&path, &moved).unwrap();
        } else if moved.exists() {
            std::fs::rename(&moved, &path).unwrap();
        }
        // Size the legend alone: no frame read, reopen or notice pass can clear the error.
        let sizes = layout::legend_sizes_with_no_data_mm(
            &mut map,
            300000.0,
            false,
            false,
            (false, rustgis_map::layout::LEGEND_TEXT_PT),
            (&[], &Default::default()),
        );
        let source = map.layer_mut(id).unwrap().source.as_mut().unwrap();
        if missing {
            assert!(sizes.is_none());
            let error = source.error_unsaid().expect("each failed traversal after recovery must be reportable");
            assert!(source.error_unsaid().is_none());
            if let Some(first) = &first_error {
                assert_eq!(&error, first);
            } else {
                first_error = Some(error);
            }
        } else {
            assert!(sizes.is_some());
            assert!(source.error.is_none());
        }
    }
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn legend_sizing_reads_no_source_the_legend_leaves_out() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("classes.shp");
    let mut ds = Dataset::new("classes", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let source = SourceLayer::from_path(path.to_string_lossy(), None, rustgis_data::source::open_path(&path, None).unwrap());
    let mut map = Map::new("legend exclude");
    let id = map.add_streamed("Survey classes", source);
    // A listed layer beside it, so the legend has rows to measure.
    map.add_dataset(ds);
    std::fs::remove_file(&path).unwrap();
    let mut sized = |exclude: &[String]| {
        layout::legend_sizes_with_no_data_mm(
            &mut map,
            300000.0,
            false,
            false,
            (false, rustgis_map::layout::LEGEND_TEXT_PT),
            (exclude, &Default::default()),
        )
    };
    // Left out, under any capitalisation: not read, and the layers listed are measured.
    assert!(sized(&["survey CLASSES".to_string()]).is_some());
    assert!(sized(&[]).is_none());
    assert!(map.layer_mut(id).unwrap().source.as_ref().unwrap().error.is_some());
}

#[test]
fn chunked_label_compaction_keeps_late_priorities_stable_ties_and_nan_order() {
    let candidates: Vec<Candidate> = (0..50_003)
        .map(|i| {
            (
                PlacedLabel {
                    text: format!("label {i}"),
                    x: 100.0,
                    y: 100.0,
                    size: 10.0,
                    color: Rgba::rgb(0, 0, 0),
                    halo: None,
                    halo_width: None,
                    bold: false,
                    icon: None,
                    align: 0.0,
                    framed: false,
                    italic: false,
                    spacing: 0.0,
                    font: None,
                    line_align: TextAlign::Left,
                    angle: None,
                    collide: Default::default(),
                    glyphs: Vec::new(),
                    background: None,
                },
                if i % 17 == 0 { f64::NAN } else { (i % 7) as f64 },
                (1, i, 0, 0),
            )
                .into()
        })
        // The last to come rank highest among the few that rank at all (#4826).
        .map(|c: Candidate| Candidate { rank: if c.key.1 % 1000 == 999 { (c.key.1 as f64).into() } else { Rank::NONE }, ..c })
        .collect();
    let expected = place_labels(candidates.clone(), vec![], 320.0, 240.0, false);
    let mut compacted = Vec::new();
    let mut dropped = Vec::new();
    for batch in candidates.chunks(1001) {
        compacted.extend_from_slice(batch);
        compact_label_candidates(&mut compacted, &mut dropped);
    }
    let got = place_labels(compacted, vec![], 320.0, 240.0, false);
    assert_eq!(got.labels, expected.labels);
    assert_eq!(got.unplaced, expected.unplaced);
    assert_eq!(got.keys, expected.keys);
}

#[test]
fn perspective_does_not_read_unused_hidden_sources() {
    let mut ds = Dataset::new("visible", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    let mut base = Map::new("hidden");
    base.add_dataset(ds.clone());
    let hidden = base.add_dataset(ds);
    base.layer_mut(hidden).unwrap().visible = false;
    let view = View {
        width: 320.0,
        height: 240.0,
        pixels_per_point: 1.0,
        camera: Camera { pitch: 35.0, ..Camera::new(Coord::new(0.0, 0.0), 80.0) },
        sky: false,
    };
    let expected = render(&mut base.clone(), &view).unwrap();
    let mut actual = base.clone();
    for layer in &mut actual.layers {
        *layer = streamed(layer, if layer.id == hidden { 0 } else { 1 });
    }
    let got = render(&mut actual, &view).unwrap();
    assert!(got.pixmap.data() == expected.pixmap.data());
    assert!(actual.layer(hidden).unwrap().source.as_ref().unwrap().error.is_none());
}

#[test]
fn extrusion_spool_failures_retain_the_actual_source_diagnostic() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            effects::SPOOL_FAILURE.with(|s| s.set(None));
        }
    }
    let _reset = Reset;
    let mut ds = Dataset::new("extrusion failure", GeometryType::Polygon, vec![]);
    ds.push(
        Some(Geometry::Polygon(vec![vec![vec![
            Coord::new(0.0, 0.0),
            Coord::new(0.01, 0.0),
            Coord::new(0.01, 0.01),
            Coord::new(0.0, 0.0),
        ]]])),
        vec![],
    );
    let mut base = Map::new("spool failure");
    base.add_dataset(ds);
    base.layers[0].extrusion = Some(rustgis_map::effects::Extrusion {
        height: 100.0,
        field: None,
        factor: 1.0,
        face_culling: true,
        lighting: true,
        shadows: true,
        ..Default::default()
    });
    let view = View { width: 120.0, height: 90.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 80.0), sky: false };
    for stage in ["create", "insert", "draw"] {
        let mut map = base.clone();
        map.layers[0] = streamed(&base.layers[0], 1);
        effects::SPOOL_FAILURE.with(|s| s.set(Some(stage)));
        assert!(render(&mut map, &view).is_none());
        assert!(map.layers[0].source.as_ref().unwrap().error.as_ref().unwrap().contains(&format!("spool {stage} failure")));
        effects::SPOOL_FAILURE.with(|s| s.set(None));
        assert!(render(&mut map, &view).is_some());
        assert!(map.layers[0].source.as_ref().unwrap().error.is_none());
    }
}

#[test]
fn perspective_reports_shapefile_open_failure() {
    let mut ds = Dataset::new("visible", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    let mut map = Map::new("open failure");
    map.add_dataset(ds);
    let view = View {
        width: 120.0,
        height: 90.0,
        pixels_per_point: 1.0,
        camera: Camera { pitch: 35.0, ..Camera::new(Coord::new(0.0, 0.0), 80.0) },
        sky: false,
    };
    let dir = tempfile::tempdir().unwrap();
    let mut source = SourceLayer::default();
    source.path = Some(dir.path().join("missing.shp").display().to_string());
    map.layers[0].source = Some(source);
    assert!(render(&mut map, &view).is_none());
    assert!(map.layers[0].source.as_ref().unwrap().error.is_some());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn hidden_source_error_does_not_replace_an_unrelated_drawing_failure() {
    let mut map = Map::new("hidden source");
    let id = map.add_dataset(Dataset::new("broken", GeometryType::Point, vec![]));
    let dir = tempfile::tempdir().unwrap();
    let mut source = SourceLayer::default();
    source.path = Some(dir.path().join("missing.shp").display().to_string());
    map.layer_mut(id).unwrap().source = Some(source);
    let mut view = View { width: 120.0, height: 90.0, pixels_per_point: 1.0, camera: map.camera, sky: false };
    assert!(render_png(&mut map, &view).unwrap_err().contains("missing.shp"));
    map.layer_mut(id).unwrap().visible = false;
    assert!(render_png(&mut map, &view).is_ok(), "the hidden source does not break a normal drawing");
    // A non-finite width makes canvas allocation fail independently of the hidden source's
    // retained read error. Report that drawing failure, rather than blaming the hidden layer.
    view.width = f64::NAN;
    assert_eq!(render_png(&mut map, &view).unwrap_err(), "could not draw the map");
    assert_eq!(render_drawing(&mut map, &view).map(|_| ()).unwrap_err(), "could not draw the map");
    assert_eq!(
        layout::frame_map(&mut map, view.camera, view.width, view.height, view.pixels_per_point).unwrap_err(),
        "could not draw the map frame"
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn source_failure_names_the_layer_that_stopped_the_current_render() {
    let mut data = Dataset::new("Current sites", GeometryType::Point, vec![]);
    data.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    let mut base = Map::new("source failures");
    let current = base.add_dataset(data);
    *base.layer_mut(current).unwrap() = streamed(base.layer(current).unwrap(), 0);
    base.layer_mut(current).unwrap().source.as_mut().unwrap().path = Some("current.shp".into());
    let old = base.add_dataset(Dataset::new("Earlier sites", GeometryType::Point, vec![]));
    let mut source = SourceLayer::default();
    source.path = Some("earlier.fgb".into());
    source.error = Some("an earlier window read failed".into());
    base.layer_mut(old).unwrap().source = Some(source);
    // Earlier sites is first in map.layers, still visible, and retains its window read error.
    // Current sites draws first in painter order and fails during this complete traversal.
    assert_eq!(base.layers[0].id, old);
    for (pitch, bearing) in [(0.0, 0.0), (0.0, 25.0), (35.0, 0.0)] {
        let mut map = base.clone();
        let mut view = View {
            width: 120.0,
            height: 90.0,
            pixels_per_point: 1.0,
            camera: Camera { pitch, bearing, ..Camera::new(Coord::new(0.0, 0.0), 80.0) },
            sky: false,
        };
        let why = render_png(&mut map, &view).unwrap_err();
        assert!(why.starts_with("Current sites: ") && why.contains("current.shp"), "{why}");
        assert!(!why.contains("Earlier sites") && !why.contains("earlier.fgb"), "{why}");
        assert!(map.layer(old).unwrap().source.as_ref().unwrap().error.is_some());
        // A later allocation failure isn't a source failure, even while the old source is visible.
        map.layer_mut(current).unwrap().visible = false;
        view.width = f64::NAN;
        assert_eq!(render_png(&mut map, &view).unwrap_err(), "could not draw the map");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pitched_mixed_sources_keep_windows_and_pending_on_the_owner() {
    use std::sync::{Arc, Condvar, Mutex};
    struct WindowSource {
        chunks: Chunks,
        gate: Arc<(Mutex<bool>, Condvar)>,
    }
    impl FeatureSource for WindowSource {
        fn info(&self) -> &SourceInfo {
            &self.chunks.info
        }
        fn read(&self, _: &Request) -> rustgis_data::Result<Batch> {
            let (lock, wake) = &*self.gate;
            let mut ready = lock.lock().unwrap();
            while !*ready {
                ready = wake.wait(ready).unwrap();
            }
            Ok(Batch {
                features: self.chunks.ds.features.to_vec(),
                matched: self.chunks.ds.features.len() as u64,
                complete: true,
                skipped: 0,
                unread_dates: Vec::new(),
                rounded_dates: Vec::new(),
                null_text: Vec::new(),
                notes: Default::default(),
                not_utf8: Vec::new(),
                every_row: None,
            })
        }
    }
    struct Release(Arc<(Mutex<bool>, Condvar)>);
    impl Drop for Release {
        fn drop(&mut self) {
            *self.0.0.lock().unwrap() = true;
            self.0.1.notify_all();
        }
    }
    let mut ds = Dataset::new("mixed", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    ds.push(Some(Geometry::Point(Coord::new(0.01, 0.01))), vec![]);
    let mut base = Map::new("mixed");
    base.add_dataset(ds.clone());
    base.add_dataset(ds);
    let view = View {
        width: 120.0,
        height: 90.0,
        pixels_per_point: 1.0,
        camera: Camera { pitch: 35.0, ..Camera::new(Coord::new(0.0, 0.0), 80.0) },
        sky: false,
    };
    for (backend, total) in [(Backend::Cpu, Some(2)), (Backend::Gpu, Some(2)), (Backend::Cpu, None), (Backend::Gpu, None)] {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Release(gate.clone());
        let mut map = base.clone();
        map.layers[0] = streamed(&base.layers[0], 1);
        let mut info = map.layers[0].source.as_ref().unwrap().info().unwrap().clone();
        info.count = total;
        map.layers[0].source = Some(SourceLayer::from_path(
            "test.shp",
            None,
            Box::new(Chunks { info: info.clone(), ds: base.layers[0].dataset.clone(), size: 1 }),
        ));
        map.layers[1].dataset.features = Vec::new().into();
        map.layers[1].source = Some(SourceLayer::from_path(
            "mixed.gpkg",
            None,
            Box::new(WindowSource { chunks: Chunks { info, ds: base.layers[1].dataset.clone(), size: 1 }, gate }),
        ));
        let output = render_with_backend(&mut map, &view, false, backend).unwrap();
        let pending = match output {
            RenderOutput::Cpu(r) => r.data_pending,
            RenderOutput::Gpu(s) => s.data_pending,
        };
        assert!(pending);
        assert!(map.layers[1].source.as_ref().unwrap().is_pending());
        drop(release);
        // Wait for the same owning request, then verify the next frame retains its window.
        let bands = view.camera.tilt_bands(view.width, view.height);
        sync_tilted(&mut map, &view, &bands, true, &Default::default());
        assert_eq!(map.layers[1].dataset.features.len(), 2);
        assert!(map.layers[1].source.as_ref().unwrap().reads > 0);
        let output = render_with_backend(&mut map, &view, true, backend).unwrap();
        let pending = match output {
            RenderOutput::Cpu(r) => r.data_pending,
            RenderOutput::Gpu(s) => s.data_pending,
        };
        assert!(!pending);
        assert_eq!(map.layers[1].dataset.features.len(), 2);
    }
}

#[test]
fn perspective_snapshot_budget_counts_all_layers_capacity_and_nested_values() {
    let row = Feature::new(1, Some(Geometry::MultiPoint(vec![Coord::new(0.0, 0.0); 8])), vec![Value::Text("large attribute".repeat(16))]);
    let row_bytes = rustgis_data::source::chunk_memory::feature_bytes(&row) + std::mem::size_of::<Feature>();
    let mut budget = SnapshotBudget::new(row_bytes);
    let mut first = Vec::new();
    budget.append(&mut first, vec![row.clone()]).unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(budget.used, row_bytes);
    let mut second = Vec::new();
    assert!(budget.append(&mut second, vec![row.clone()]).is_err());
    assert!(second.is_empty());
    assert!(budget.append(&mut first, vec![row]).is_err());
    assert_eq!(first.len(), 1);
    assert_eq!(budget.used, row_bytes);
}

#[test]
fn perspective_snapshot_budget_failure_reaches_source_without_partial_output() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            SNAPSHOT_TEST_LIMIT.with(|s| s.set(None));
        }
    }
    let _reset = Reset;
    let mut ds = Dataset::new("snapshot", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    let mut base = Map::new("snapshot");
    base.add_dataset(ds);
    let view = View {
        width: 120.0,
        height: 90.0,
        pixels_per_point: 1.0,
        camera: Camera { pitch: 35.0, ..Camera::new(Coord::new(0.0, 0.0), 80.0) },
        sky: false,
    };
    for backend in [Backend::Cpu, Backend::Gpu] {
        let mut map = base.clone();
        map.layers[0] = streamed(&base.layers[0], 1);
        SNAPSHOT_TEST_LIMIT.with(|s| s.set(Some(0)));
        assert!(render_with_backend(&mut map, &view, true, backend).is_none());
        assert!(map.layers[0].source.as_ref().unwrap().error.as_ref().unwrap().contains("snapshot exceeds"));
        assert!(map.layers[0].source.as_ref().unwrap().chunk_source().is_some());
        SNAPSHOT_TEST_LIMIT.with(|s| s.set(None));
        assert!(render_with_backend(&mut map, &view, true, backend).is_some());
        assert!(map.layers[0].source.as_ref().unwrap().error.is_none());
    }
}

#[test]
fn masks_skip_undrawn_targets_and_reuse_one_complete_source_with_distinct_swipes() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    struct Counted {
        chunks: Chunks,
        calls: Arc<AtomicUsize>,
    }
    impl FeatureSource for Counted {
        fn info(&self) -> &SourceInfo {
            self.chunks.info()
        }
        fn read(&self, request: &Request) -> rustgis_data::Result<Batch> {
            self.chunks.read(request)
        }
        fn streams_chunks(&self) -> bool {
            true
        }
        fn visit_chunks(
            &self,
            extent: Option<Extent>,
            bytes: usize,
            visit: &mut dyn FnMut(Vec<Feature>) -> rustgis_data::Result<()>,
        ) -> rustgis_data::Result<Batch> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.chunks.visit_chunks(extent, bytes, visit)
        }
    }
    let mut ds = Dataset::new("target", GeometryType::Polygon, vec![]);
    ds.push(
        Some(Geometry::Polygon(vec![vec![vec![
            Coord::new(-0.02, -0.02),
            Coord::new(0.02, -0.02),
            Coord::new(0.02, 0.02),
            Coord::new(-0.02, 0.02),
            Coord::new(-0.02, -0.02),
        ]]])),
        vec![],
    );
    let mut base = Map::new("shared masks");
    let first = base.add_dataset(ds.clone());
    let second = base.add_dataset(ds.clone());
    ds.name = "mask".into();
    let mask = base.add_dataset(ds.clone());
    base.layer_mut(mask).unwrap().visible = false;
    for id in [first, second] {
        base.layer_mut(id).unwrap().mask = Some("mask".into());
    }
    base.swipe = Some((first, 0.35));
    let view = View { width: 120.0, height: 90.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 80.0), sky: false };
    let ctx = Ctx {
        view: &view,
        ppp: 1.0,
        wireframe: false,
        cull: Extent::EMPTY,
        past: 0.0,
        globe: None,
        sprites: Default::default(),
        bursts: Default::default(),
    };
    let flat = base.flat();
    let scale = base.ground_res_at(&view.camera) / rustgis_geom::PIXEL_M;
    let expected =
        layer_masks(&mut base.clone(), &ctx, 120, 90, &flat, "test", scale, &Env::default(), 0.0, false, &mut None, None).unwrap();
    let info = streamed(base.layer(mask).unwrap(), 1).source.unwrap().info().unwrap().clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut actual = base.clone();
    actual.layer_mut(mask).unwrap().source =
        Some(SourceLayer::from_path("mask.shp", None, Box::new(Counted { chunks: Chunks { info, ds, size: 1 }, calls: calls.clone() })));
    let got = layer_masks(&mut actual, &ctx, 120, 90, &flat, "test", scale, &Env::default(), 0.0, false, &mut None, None).unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(got.len(), 2);
    for ((id, got), (expected_id, expected)) in got.iter().zip(&expected) {
        assert_eq!(id, expected_id);
        assert_eq!(got.data(), expected.data());
    }
    assert_ne!(got[0].1.data(), got[1].1.data(), "swipe remains target-specific");
    for mode in 0..5 {
        let mut map = base.clone();
        *map.layer_mut(mask).unwrap() = streamed(base.layer(mask).unwrap(), 0);
        for id in [first, second] {
            match mode {
                0 => map.layer_mut(id).unwrap().visible = false,
                1 => map.layer_mut(id).unwrap().max_scale = Some(scale * 2.0),
                2 | 3 => {
                    let mut group = rustgis_map::LayerGroup::new(format!("group {id}"));
                    group.id = id;
                    group.children = vec![id];
                    if mode == 2 {
                        group.visible = false;
                    } else {
                        group.max_scale = Some(scale * 2.0);
                    }
                    map.groups.push(group);
                }
                _ => {}
            }
        }
        let got = layer_masks(&mut map, &ctx, 120, 90, &flat, "test", scale, &Env::default(), 0.0, false, &mut None, None);
        if mode == 4 {
            assert!(got.is_none(), "a failed required mask must still fail the frame");
        } else {
            assert!(got.unwrap().is_empty());
            assert!(map.layer(mask).unwrap().source.as_ref().unwrap().error.is_none());
        }
    }
}

#[test]
fn pitched_plain_chunks_bypass_depth_budget_alone_and_with_upright_markers() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            SNAPSHOT_TEST_LIMIT.with(|s| s.set(None));
        }
    }
    let _reset = Reset;
    let view = View {
        width: 120.0,
        height: 90.0,
        pixels_per_point: 1.0,
        camera: Camera { pitch: 35.0, ..Camera::new(Coord::new(0.0, 0.0), 80.0) },
        sky: false,
    };
    for kind in [GeometryType::Polyline, GeometryType::Polygon] {
        let mut ds = Dataset::new("ground", kind, vec![Field::new("text", FieldType::Text)]);
        for i in 0..5 {
            let x = i as f64 * 0.005 - 0.01;
            let ring = vec![
                Coord::new(x, -0.01),
                Coord::new(x + 0.004, -0.01),
                Coord::new(x + 0.004, 0.01),
                Coord::new(x, 0.01),
                Coord::new(x, -0.01),
            ];
            let g = if kind == GeometryType::Polyline { Geometry::Line(vec![ring]) } else { Geometry::Polygon(vec![vec![ring]]) };
            ds.push(Some(g), vec![Value::Text("attribute".repeat(256))]);
        }
        let mut base = Map::new("depth eligibility");
        let ground = base.add_dataset(ds);
        base.layer_mut(ground).unwrap().selection = vec![0];
        base.layer_mut(ground).unwrap().transparency = 0.35;
        for mixed in [false, true] {
            let mut full = base.clone();
            if mixed {
                let mut ds = Dataset::new("upright", GeometryType::Point, vec![]);
                ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
                full.add_dataset(ds);
            }
            for backend in [Backend::Cpu, Backend::Gpu] {
                let pixels = |output: RenderOutput| match output {
                    RenderOutput::Cpu(r) => (r.pixmap.data().to_vec(), r.labels),
                    RenderOutput::Gpu(_) => panic!("complete chunk painter uses the CPU fallback"),
                };
                // Always use a CPU reference; a plain in-memory ground layer may be GPU eligible.
                let expected_cpu = render_with_backend(&mut full.clone(), &view, true, Backend::Cpu).unwrap();
                let (expected_pixels, expected_labels) = pixels(expected_cpu);
                let mut map = full.clone();
                for layer in &mut map.layers {
                    *layer = streamed(layer, 1);
                }
                SNAPSHOT_TEST_LIMIT.with(|s| s.set(Some(std::mem::size_of::<Feature>() * 2)));
                let got = render_with_backend(&mut map, &view, true, backend).unwrap();
                let (got_pixels, got_labels) = pixels(got);
                assert_eq!(got_pixels, expected_pixels, "kind {kind:?}, mixed {mixed}, backend {backend:?}");
                assert_eq!(got_labels, expected_labels);

                let mut failed = full.clone();
                for layer in &mut failed.layers {
                    *layer = streamed(layer, if layer.id == ground { 0 } else { 1 });
                }
                let lock = Some(vec![((ground, 0, 0, 0), rustgis_map::LockedPlace::default())]);
                failed.label_lock = lock.clone();
                assert!(render_with_backend(&mut failed, &view, true, backend).is_none());
                assert_eq!(failed.label_lock, lock);
                assert!(failed.layer(ground).unwrap().source.as_ref().unwrap().error.as_ref().unwrap().contains("cancelled"));
                SNAPSHOT_TEST_LIMIT.with(|s| s.set(None));
            }
        }
    }
}

#[test]
fn pitched_large_or_unknown_point_sources_use_total_rows_not_the_interaction_window() {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            SNAPSHOT_TEST_LIMIT.with(|s| s.set(None));
        }
    }
    let _reset = Reset;
    let mut ds = Dataset::new("many points", GeometryType::Point, vec![]);
    for i in 0..=MAX_UPRIGHT_POINTS {
        let c = if i < 3 { Coord::new(i as f64 * 0.005, 0.0) } else { Coord::new(179.0, 80.0) };
        ds.push(Some(Geometry::Point(c)), vec![]);
    }
    let mut full = Map::new("source total");
    full.add_dataset(ds.clone());
    let view = View {
        width: 96.0,
        height: 64.0,
        pixels_per_point: 1.0,
        camera: Camera { pitch: 35.0, ..Camera::new(Coord::new(0.0, 0.0), 80.0) },
        sky: false,
    };
    // Exercise the direct GPU path as well as the selected CPU fallback.
    for selected in [false, true] {
        full.layers[0].selection = if selected { vec![0] } else { Vec::new() };
        let expected = render(&mut full.clone(), &view).unwrap();
        assert!(!stands_up(&full, &full.layers[0]));
        for total in [Some(MAX_UPRIGHT_POINTS as u64 + 1), None] {
            for window in [1, 3] {
                for backend in [Backend::Cpu, Backend::Gpu] {
                    let mut map = full.clone();
                    map.layers[0] = streamed(&full.layers[0], 2048);
                    map.layers[0].dataset.features = ds.features.iter().take(window).cloned().collect::<Vec<_>>().into();
                    let mut info = map.layers[0].source.as_ref().unwrap().info().unwrap().clone();
                    info.count = total;
                    map.layers[0].source =
                        Some(SourceLayer::from_path("points.shp", None, Box::new(Chunks { info, ds: ds.clone(), size: 2048 })));
                    assert!(!stands_up(&map, &map.layers[0]));
                    SNAPSHOT_TEST_LIMIT.with(|s| s.set(Some(0)));
                    match render_with_backend(&mut map, &view, true, backend).expect("complete large-source render") {
                        RenderOutput::Cpu(got) => {
                            assert!(got.pixmap.data() == expected.pixmap.data());
                            assert_eq!(got.labels, expected.labels);
                            assert!(!got.data_pending);
                        }
                        RenderOutput::Gpu(scene) => {
                            assert_eq!(backend, Backend::Gpu);
                            let Some(RenderOutput::Gpu(reference)) = render_with_backend(&mut full.clone(), &view, true, backend) else {
                                panic!("the resident GPU reference should use the same ground-marker path");
                            };
                            let count = |scene: &gpu_scene::GpuScene| {
                                scene
                                    .cmds
                                    .iter()
                                    .map(|cmd| match cmd {
                                        gpu_scene::DrawCmd::Points { instances, .. } => instances.len(),
                                        _ => 0,
                                    })
                                    .sum::<usize>()
                            };
                            assert!(scene.tilt.is_some());
                            assert!(scene.clips.iter().all(|clip| !clip.upright));
                            assert!(count(&scene) > 0);
                            assert_eq!(count(&scene), count(&reference), "the GPU scene must include all visible source markers");
                            assert_eq!(scene.labels, reference.labels);
                            assert_eq!(scene.clear, reference.clear);
                            assert!(!scene.data_pending);
                        }
                    }
                    assert!(!stands_up(&map, &map.layers[0]));
                    assert!(map.layers[0].source.as_ref().unwrap().error.is_none());
                }
            }
        }
    }
}

#[test]
fn layout_failure_policy_only_requires_active_complete_sources_and_masks() {
    let mut ds = Dataset::new("plain", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    let mut map = Map::new("layout policy");
    let plain = map.add_dataset(ds);
    let mut ds = Dataset::new("mask", GeometryType::Polygon, vec![]);
    ds.push(
        Some(Geometry::Polygon(vec![vec![vec![
            Coord::new(-0.01, -0.01),
            Coord::new(0.01, -0.01),
            Coord::new(0.01, 0.01),
            Coord::new(-0.01, -0.01),
        ]]])),
        vec![],
    );
    let mask = map.add_dataset(ds);
    *map.layer_mut(mask).unwrap() = streamed(map.layer(mask).unwrap(), 1);
    map.layer_mut(mask).unwrap().visible = false;
    let view = View { width: 120.0, height: 90.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 80.0), sky: false };
    assert!(!layout::frame_requires_complete(&map, &view), "an unused hidden source cannot change ordinary frame failure behavior");
    map.layer_mut(plain).unwrap().mask = Some("mask".into());
    assert!(layout::frame_requires_complete(&map, &view), "a needed hidden complete mask is authoritative");
    map.layer_mut(plain).unwrap().visible = false;
    assert!(!layout::frame_requires_complete(&map, &view));
    // A tone's mask (#5200) as a layer's own, of a tone that shows.
    let mut tiles = rustgis_map::TileLayer::new("tiles", rustgis_map::TileKind::Raster, "https://tiles.test/{z}/{x}/{y}.png");
    let by = rustgis_map::effects::ToneMask { layer: "mask".into(), inside: false, feather: 0.0 };
    tiles.tone = Some(rustgis_map::effects::Tone { mask: Some(by), ..Default::default() });
    map.tiles.push(tiles);
    assert!(!layout::frame_requires_complete(&map, &view));
    map.tiles[0].tone.as_mut().unwrap().saturation = -100.0;
    assert!(layout::frame_requires_complete(&map, &view));
    map.tiles.clear();
    map.layer_mut(mask).unwrap().visible = true;
    assert!(layout::frame_requires_complete(&map, &view));
    let mut group = rustgis_map::LayerGroup::new("hidden group");
    group.visible = false;
    group.children = vec![mask];
    map.groups.push(group);
    assert!(!layout::frame_requires_complete(&map, &view));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn layout_export_rejects_unopened_local_shapefiles_and_required_masks() {
    use rustgis_map::layout::{ElementKind, FrameShape, INDICATOR_COLOR, INDICATOR_WIDTH, Layout};
    let dir = tempfile::tempdir().unwrap();
    let mut base = Map::new("persisted sources");
    let mut points = Dataset::new("points", GeometryType::Point, vec![]);
    points.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    let point = base.add_dataset(points);
    let mask = base.add_dataset(Dataset::new("mask", GeometryType::Polygon, vec![]));
    base.layer_mut(mask).unwrap().visible = false;
    for pitch in [0.0, 35.0] {
        let mut page = Layout::new("page", 30.0, 20.0);
        page.add(
            "map",
            (0.0, 0.0, 30.0, 20.0),
            ElementKind::MapFrame {
                map: base.name.clone(),
                center: Coord::new(0.0, 0.0),
                scale: 300000.0,
                shape: FrameShape::Rectangle,
                grid: None,
                grids: Vec::new(),
                sections: Vec::new(),
                extent_of: None,
                extent_color: INDICATOR_COLOR,
                extent_width: INDICATOR_WIDTH,
                extent_fill: None,
                more_extents: Vec::new(),
                extent_numbers: false,
                hide_graticule: false,
                theme: None,
                border_color: rustgis_map::layout::FRAME_BORDER_COLOR,
                border_width: rustgis_map::layout::FRAME_BORDER_WIDTH,
                bearing: 0.0,
                pitch,
            },
        );
        for masked in [false, true] {
            let mut map = base.clone();
            let owner = if masked { mask } else { point };
            let mut source = SourceLayer::default();
            let path = dir.path().join("missing.SHP").display().to_string();
            source.path = Some(path.clone());
            map.layer_mut(owner).unwrap().source = Some(source);
            if masked {
                map.layer_mut(point).unwrap().mask = Some("MASK".into());
            }
            for format in ["png", "pdf", "svg"] {
                let maps = std::slice::from_mut(&mut map);
                let info = layout::PageInfo::default();
                let error = match format {
                    "png" => layout::render(&page, maps, 96.0, &info).err(),
                    "pdf" => layout::render_drawing(&page, maps, 96.0, &info).err(),
                    _ => crate::svg::layout_svg(&page, maps, 96.0, &info).err(),
                }
                .unwrap_or_else(|| panic!("missing source must fail the page: pitch {pitch}, masked {masked}, format {format}"));
                let layer = map.layer(owner).unwrap();
                assert!(error.starts_with(&format!("{}: ", layer.name)), "{error}");
                for detail in [layer.name.as_str(), path.as_str(), "moved or deleted", "Repair Data Source"] {
                    assert!(error.contains(detail), "missing {detail:?} in {error:?}");
                }
            }
            assert!(map.layer(owner).unwrap().source.as_ref().unwrap().error.is_some());
        }
        let mut unused = base.clone();
        let mut source = SourceLayer::default();
        source.path = Some(dir.path().join("unused.shp").display().to_string());
        unused.layer_mut(mask).unwrap().source = Some(source);
        assert!(
            layout::render(&page, &mut [unused], 96.0, &layout::PageInfo::default()).is_ok(),
            "an unused hidden Shapefile must not fail export"
        );

        let mut ordinary = base.clone();
        let mut source = SourceLayer::default();
        source.path = Some(dir.path().join("missing.gpkg").display().to_string());
        ordinary.layer_mut(point).unwrap().source = Some(source);
        assert!(
            layout::render(&page, &mut [ordinary], 96.0, &layout::PageInfo::default()).is_ok(),
            "ordinary sources retain upstream best-effort behavior"
        );
    }
}

#[test]
fn gpu_mesh_limit_spans_a_streamed_layers_batches() {
    // 72,900 triangles about a pixel across, streamed in batches that each mesh well under
    // MAX_LAYER_VERTICES but together pass it: the batches past the limit draw on the CPU.
    let mut ds = Dataset::new("dense", GeometryType::Polygon, vec![]);
    for i in 0..270 {
        for j in 0..270 {
            let (x, y) = (i as f64 * 0.01, j as f64 * 0.01);
            let ring = vec![Coord::new(x, y), Coord::new(x + 0.008, y), Coord::new(x, y + 0.008)];
            ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        }
    }
    let mut map = Map::new("dense");
    map.add_dataset(ds);
    map.layers[0] = streamed(&map.layers[0], 72_900 / 8 + 1);
    let camera = Camera { center: lonlat_to_merc(Coord::new(1.35, 1.35)), res: 1000.0, bearing: 0.0, pitch: 0.0 };
    let view = View { width: 400.0, height: 400.0, pixels_per_point: 1.0, camera, sky: false };
    let Some(RenderOutput::Gpu(scene)) = render_backend(&mut map, &view, Backend::Gpu) else { panic!("gpu scene") };
    let meshed: Vec<usize> = scene
        .cmds
        .iter()
        .filter_map(|c| match c {
            gpu_scene::DrawCmd::Mesh { vertices, .. } => Some(vertices.len()),
            _ => None,
        })
        .collect();
    assert!(!meshed.is_empty(), "the first batches still mesh");
    assert!(meshed.iter().sum::<usize>() <= mesh::MAX_LAYER_VERTICES, "the layer's meshes: {meshed:?}");
    assert!(scene.cmds.iter().any(|c| matches!(c, gpu_scene::DrawCmd::Image { .. })), "the rest drawn on the CPU");
}

/// A tilted view of a streamed layer too dense to mesh, on the GPU backend, is drawn on the CPU
/// as the CPU backend draws it. The GPU frame tried first stops at the layer's batch past the
/// limit (#2540), which is no error of its source.
#[test]
fn a_tilted_view_of_a_streamed_layer_too_dense_to_mesh_is_drawn_on_the_cpu() {
    let mut ds = Dataset::new("dense", GeometryType::Polygon, vec![]);
    for i in 0..270 {
        for j in 0..270 {
            let (x, y) = (i as f64 * 0.01, j as f64 * 0.01);
            let ring = vec![Coord::new(x, y), Coord::new(x + 0.008, y), Coord::new(x, y + 0.008)];
            ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        }
    }
    let mut map = Map::new("dense");
    map.add_dataset(ds);
    map.layers[0] = streamed(&map.layers[0], 72_900 / 8 + 1);
    let camera = Camera { center: lonlat_to_merc(Coord::new(1.35, 1.35)), res: 1000.0, bearing: 0.0, pitch: 50.0 };
    let view = View { width: 400.0, height: 400.0, pixels_per_point: 1.0, camera, sky: false };
    // The GPU attempt alone: it declines, with no error for the source and no failed source.
    crate::MESHED.with(|m| m.borrow_mut().clear());
    let mut failed = None;
    assert!(crate::gpu_turned(&mut map, &view, false, false, &mut failed, &crate::Env::default()).is_none());
    assert!(crate::MESHED.with(|m| m.borrow().iter().any(|(_, too_dense)| *too_dense)), "a batch past the limit");
    assert!(failed.is_none() && map.layers[0].source.as_ref().is_some_and(|s| s.error.is_none()), "no error: {failed:?}");
    let Some(RenderOutput::Cpu(gpu)) = render_backend(&mut map, &view, Backend::Gpu) else { panic!("drawn on the CPU") };
    let cpu = render_backend(&mut map, &view, Backend::Cpu);
    let Some(RenderOutput::Cpu(cpu)) = cpu else { panic!("cpu") };
    assert!(gpu.pixmap.data() == cpu.pixmap.data(), "as the CPU backend draws it");
}

/// A streamed layer whose first batch is drawn on the CPU (markers too far apart for f32) and
/// whose next one meshes, putting that picture in the scene: the GPU frame tried first for a turned
/// view stops there, before the layer above (#2540), and the view is drawn as the CPU backend draws
/// it. (A tilted view stands markers up, drawn otherwise.)
#[test]
fn a_turned_view_stops_trying_the_gpu_at_a_picture_already_in_the_scene() {
    let square = |x: f64, y: f64, s: f64| {
        Some(Geometry::Polygon(vec![vec![vec![Coord::new(x, y), Coord::new(x + s, y), Coord::new(x + s, y + s), Coord::new(x, y + s)]]]))
    };
    let mut map = Map::new("mixed");
    map.basemap = rustgis_map::Basemap::Blank;
    let mut ds = Dataset::new("mixed", GeometryType::Point, vec![]);
    // About 5 km apart, then one in the view.
    ds.push(Some(Geometry::MultiPoint(vec![Coord::new(1.0 - 0.025, 0.5), Coord::new(1.0 + 0.025, 0.5)])), vec![]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 0.5))), vec![]);
    map.add_dataset(ds);
    map.layers[0] = streamed(&map.layers[0], 1);
    let mut top = Dataset::new("top", GeometryType::Polygon, vec![]);
    top.push(square(1.0 + 2e-7, 0.5, 1e-7), vec![]);
    map.add_dataset(top);
    let camera = Camera { center: lonlat_to_merc(Coord::new(1.0, 0.5)), res: rustgis_map::camera::MIN_RES, bearing: 30.0, pitch: 0.0 };
    let view = View { width: 400.0, height: 400.0, pixels_per_point: 1.0, camera, sky: false };
    crate::MESHED.with(|m| m.borrow_mut().clear());
    let Some(RenderOutput::Cpu(gpu)) = render_backend(&mut map, &view, Backend::Gpu) else { panic!("drawn on the CPU") };
    let meshed = crate::MESHED.with(|m| m.borrow().clone());
    assert!(meshed.iter().filter(|(n, _)| n == "mixed").count() >= 2, "both batches tried: {meshed:?}");
    assert!(!meshed.iter().any(|(n, _)| n == "top"), "went on: {meshed:?}");
    let Some(RenderOutput::Cpu(cpu)) = render_backend(&mut map, &view, Backend::Cpu) else { panic!("cpu") };
    assert!(gpu.pixmap.data() == cpu.pixmap.data(), "as the CPU backend draws it");
}

/// Counts full render traversals independently of interaction-window reads.
struct CountedLod {
    chunks: Chunks,
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl FeatureSource for CountedLod {
    /// Preserves the source metadata used to choose the streamed render path.
    fn info(&self) -> &SourceInfo {
        self.chunks.info()
    }
    /// Interaction-window reads do not count as full render traversals.
    fn read(&self, request: &Request) -> rustgis_data::Result<Batch> {
        self.chunks.read(request)
    }
    /// Advertises the same complete traversal capability as the wrapped source.
    fn streams_chunks(&self) -> bool {
        true
    }
    /// Counts each complete render request, including failed traversals.
    fn visit_chunks(
        &self,
        extent: Option<Extent>,
        bytes: usize,
        visit: &mut dyn FnMut(Vec<Feature>) -> rustgis_data::Result<()>,
    ) -> rustgis_data::Result<Batch> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.chunks.visit_chunks(extent, bytes, visit)
    }
}

/// Wraps the whole dataset while leaving only its interaction sample on the layer.
fn counted_lod(layer: &Layer, size: usize) -> (Layer, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    let ds = layer.dataset.clone();
    let mut layer = streamed(layer, size);
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let info = layer.source.as_ref().unwrap().info().unwrap().clone();
    let chunks = Chunks { info, ds, size };
    layer.source = Some(SourceLayer::from_path("counted.shp", None, Box::new(CountedLod { chunks, calls: calls.clone() })));
    (layer, calls)
}

/// Independent worker snapshots share both useful and ineffective thinning decisions while panning.
#[test]
fn streamed_lod_reuses_decisions_across_render_snapshots_and_pans() {
    use std::sync::atomic::Ordering;
    for detailed in [false, true] {
        let mut ds = Dataset::new("LOD visits", GeometryType::Polyline, vec![]);
        let n = if detailed { 210_001 } else { 101 };
        ds.push(Some(Geometry::Line(vec![(0..n).map(|i| Coord::new(i as f64 / n as f64 * 0.2 - 0.1, 0.0)).collect()])), vec![]);
        let mut base = Map::new("LOD visits");
        base.basemap = rustgis_map::Basemap::Blank;
        base.add_dataset(ds);
        let (layer, calls) = counted_lod(&base.layers[0], 1);
        let mut actual = base.clone();
        actual.layers[0] = layer;
        let mut view =
            View { width: 120.0, height: 90.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 80.0), sky: false };
        for frame in 0..3 {
            // A fresh worker snapshot each time must still reuse the source's decision.
            let got = render(&mut actual.clone(), &view).unwrap();
            let expected = render(&mut base.clone(), &view).unwrap();
            assert_eq!(got.pixmap.data(), expected.pixmap.data());
            assert_eq!(calls.load(Ordering::Relaxed), frame + 2, "detailed={detailed} frame={frame}");
            view.camera.center.x += 100.0;
        }
    }
}

/// Density and projection changes select separate decisions; refresh and replacement invalidate them.
#[test]
fn streamed_lod_separates_levels_projections_and_source_resets() {
    use std::sync::atomic::Ordering;
    let mut ds = Dataset::new("LOD invalidation", GeometryType::Polyline, vec![]);
    ds.push(Some(Geometry::Line(vec![vec![Coord::new(-0.1, 0.0), Coord::new(0.1, 0.0)]])), vec![]);
    let mut base = Map::new("LOD invalidation");
    base.basemap = rustgis_map::Basemap::Blank;
    base.add_dataset(ds);
    let (layer, calls) = counted_lod(&base.layers[0], 1);
    let mut actual = base.clone();
    actual.layers[0] = layer;
    let mut view = View { width: 120.0, height: 90.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 80.0), sky: false };
    let mut total = 0;
    // Resolutions 80 and 90 share a level. Density 2 selects the next finer level;
    // a different projection needs its own counts, even at the same tolerance.
    for (res, ppp, projection, visits) in [
        (80.0, 1.0, rustgis_map::Projection::default(), 2),
        (90.0, 1.0, rustgis_map::Projection::default(), 1),
        (80.0, 2.0, rustgis_map::Projection::default(), 2),
        (80.0, 2.0, rustgis_map::Projection::Custom("robinson".into()), 2),
        (80.0, 2.0, rustgis_map::Projection::default(), 1),
    ] {
        view.camera.res = res;
        view.pixels_per_point = ppp;
        base.projection = projection.clone();
        actual.projection = projection;
        let got = render(&mut actual, &view).unwrap();
        let expected = render(&mut base.clone(), &view).unwrap();
        assert_eq!(got.pixmap.data(), expected.pixmap.data());
        total += visits;
        assert_eq!(calls.load(Ordering::Relaxed), total);
    }
    // Re-evaluate after a refresh even if the open handle and projection stay the same.
    actual.layers[0].source.as_mut().unwrap().reset();
    assert!(render(&mut actual, &view).is_some());
    total += 2;
    assert_eq!(calls.load(Ordering::Relaxed), total);
    // A newly opened source at the same path must not inherit the old decision.
    let (replacement, replacement_calls) = counted_lod(&base.layers[0], 1);
    actual.layers[0].replace_source(replacement.source.unwrap());
    assert!(render(&mut actual, &view).is_some());
    assert_eq!(replacement_calls.load(Ordering::Relaxed), 2);
}

/// Failed fills stay retryable, negative results are cached, and LRU hits refresh recency.
#[test]
fn streamed_lod_retries_failed_decisions_and_bounds_retained_levels() {
    let mut ds = Dataset::new("cache", GeometryType::Polyline, vec![]);
    ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]])), vec![]);
    let (layer, _) = counted_lod(&Layer::new(1, ds), 1);
    let source = layer.source.as_ref().unwrap();
    for _ in 0..2 {
        assert!(source.cached_thinning("mercator", 0, || Err(rustgis_data::DataError::Format("incomplete".into()))).is_err());
    }
    assert!(!source.cached_thinning("mercator", 0, || Ok(false)).unwrap());
    assert!(!source.cached_thinning("mercator", 0, || panic!("negative decisions must be cached")).unwrap());
    for level in 1..=rustgis_map::lod::LEVELS_KEPT as i32 {
        assert!(source.cached_thinning("mercator", level, || Ok(true)).unwrap());
    }
    // The oldest negative entry was evicted; recomputation may now return a different value.
    assert!(source.cached_thinning("mercator", 0, || Ok(true)).unwrap());
    // Keep recently reused levels, rather than evicting in insertion order: level 1 went for 0,
    // so 2 is the oldest until it is reused, and a new level then pushes out 3 instead.
    assert!(source.cached_thinning("mercator", 2, || panic!("recent level should remain")).unwrap());
    let new_level = rustgis_map::lod::LEVELS_KEPT as i32 + 1;
    assert!(source.cached_thinning("mercator", new_level, || Ok(true)).unwrap());
    assert!(source.cached_thinning("mercator", 2, || panic!("hit must refresh recency")).unwrap());
    assert!(!source.cached_thinning("mercator", 3, || Ok(false)).unwrap(), "the least recent level is evicted");
}

/// A source panic must not disable caching for later successful frames in the same session.
#[test]
fn streamed_lod_recovers_caching_after_an_escaped_source_panic() {
    let ds = Dataset::new("panic recovery", GeometryType::Polyline, vec![]);
    let (layer, _) = counted_lod(&Layer::new(1, ds), 1);
    let source = layer.source.as_ref().unwrap();
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        source.cached_thinning("mercator", 0, || panic!("injected source panic"))
    }));
    assert!(failed.is_err());
    assert!(source.cached_thinning("mercator", 0, || Ok(true)).unwrap());
    assert!(source.cached_thinning("mercator", 0, || panic!("recovered decision must be cached")).unwrap());
}

/// A streamed extruded layer's charts go over its extrusions, which its spool draws once every
/// chunk is read: none is covered by a roof (#1596).
#[test]
fn streamed_extrusions_keep_their_charts_on_top() {
    let magenta = Rgba::rgb(255, 0, 255);
    let mut ds = Dataset::new("blocks", GeometryType::Polygon, vec![Field::new("n", FieldType::Double)]);
    for i in 0..12 {
        let x = (i % 4) as f64 * 0.05 - 0.1;
        let y = (i / 4) as f64 * 0.05 - 0.07;
        ds.push(
            Some(Geometry::Polygon(vec![vec![vec![
                Coord::new(x, y),
                Coord::new(x + 0.03, y),
                Coord::new(x + 0.03, y + 0.03),
                Coord::new(x, y + 0.03),
                Coord::new(x, y),
            ]]])),
            vec![Value::Float(5.0)],
        );
    }
    let mut m = Map::new("test");
    m.basemap = rustgis_map::Basemap::Blank;
    m.add_dataset(ds);
    m.camera = Camera::new(rustgis_geom::lonlat_to_merc(Coord::new(-0.03, -0.02)), 60.0);
    let l = &mut m.layers[0];
    l.extrusion = Some(rustgis_map::effects::Extrusion {
        height: 1500.0,
        field: None,
        factor: 1.0,
        face_culling: true,
        lighting: true,
        shadows: false,
        ..Default::default()
    });
    l.diagram = Some(rustgis_map::DiagramSettings {
        kind: rustgis_map::DiagramKind::Pie,
        categories: vec![rustgis_map::DiagramCategory { field: "n".into(), colour: magenta }],
        size: rustgis_map::DiagramSize::Fixed(8.0),
        start_angle: 0.0,
        background: None,
        stroke: rustgis_map::DiagramSettings::default_stroke(),
        stroke_width: 0.75,
        labels: rustgis_map::DiagramLabel::None,
    });
    let view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: m.camera, sky: false };
    let magentas =
        |pm: &Pixmap| pm.pixels().iter().filter(|p| p.red() > 200 && p.green() < 60 && p.blue() > 200 && p.alpha() > 200).count();
    let whole = magentas(&render(&mut m.clone(), &view).unwrap().pixmap);
    assert!(whole > 100, "the resident layer's charts: {whole} px");
    for size in [1, 5] {
        let mut actual = m.clone();
        actual.layers[0] = streamed(&m.layers[0], size);
        let Some(RenderOutput::Cpu(got)) = render_with_backend(&mut actual, &view, true, Backend::Cpu) else {
            panic!("complete frame");
        };
        let n = magentas(&got.pixmap);
        assert!(n * 10 >= whole * 9, "chunks of {size}: {n} chart px, {whole} resident");
    }
}

/// A frame stopped while a streamed layer is read reads no further chunk (#1750), and the stop
/// isn't taken for a failure of the source.
#[test]
fn a_stopped_frame_reads_no_further_chunk_and_leaves_its_source_unfailed() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    /// Chunks that set the frame's stop flag once the first is drawn.
    struct StopAfterFirst {
        chunks: Chunks,
        stop: Arc<AtomicBool>,
    }
    impl FeatureSource for StopAfterFirst {
        fn info(&self) -> &SourceInfo {
            self.chunks.info()
        }
        fn read(&self, r: &Request) -> rustgis_data::Result<Batch> {
            self.chunks.read(r)
        }
        fn streams_chunks(&self) -> bool {
            true
        }
        fn visit_chunks(
            &self,
            e: Option<Extent>,
            n: usize,
            visit: &mut dyn FnMut(Vec<Feature>) -> rustgis_data::Result<()>,
        ) -> rustgis_data::Result<Batch> {
            self.chunks.visit_chunks(e, n, &mut |chunk| {
                let r = visit(chunk);
                self.stop.store(true, Ordering::Relaxed);
                r
            })
        }
    }
    let mut m = Map::new("m");
    if let Some(d) = world_dataset("Countries", sample_data::COUNTRIES) {
        m.add_dataset(d);
    }
    let ds = m.layers[0].dataset.clone();
    assert!(ds.features.len() > 100);
    let info = SourceInfo {
        name: ds.name.clone(),
        format: "test",
        geometry_type: ds.geometry_type,
        fields: ds.fields.clone(),
        extent: ds.extent(),
        count: Some(ds.features.len() as u64),
        crs: "EPSG:4326".into(),
        indexed: true,
        notes: Default::default(),
        zm_dropped: false,
        crs_block: None,
    };
    let stop = Arc::new(AtomicBool::new(false));
    let mut layer = m.layers[0].clone();
    layer.dataset.features = ds.features.iter().take(1).cloned().collect::<Vec<_>>().into();
    layer.source = Some(SourceLayer::from_path(
        "test.shp",
        None,
        Box::new(StopAfterFirst { chunks: Chunks { info, ds, size: 20 }, stop: stop.clone() }),
    ));
    m.layers[0] = layer;
    let view = View { width: 64.0, height: 48.0, pixels_per_point: 1.0, camera: Camera::world(), sky: false };
    settle(&mut m, &view);
    stop.store(false, Ordering::Relaxed);
    let _guard = crate::cancel::install(stop.clone());
    crate::cancel::DRAWN.set(0);
    assert!(render(&mut m, &view).is_none(), "a stopped frame is no frame");
    let drawn = crate::cancel::DRAWN.get();
    assert!(drawn <= 20, "{drawn} features drawn: the read went on past the first chunk");
    assert!(m.layers[0].source.as_ref().is_some_and(|s| s.error.is_none()), "a stop isn't a source error");
}

/// A source that reads only the features whose boxes meet the extent asked for, as a Shapefile's
/// index does, and keeps each extent asked for.
struct Near {
    chunks: Chunks,
    asked: std::sync::Arc<std::sync::Mutex<Vec<Option<Extent>>>>,
    /// Whether a read by area finds every feature a whole read does.
    all_by_area: bool,
}

impl FeatureSource for Near {
    fn info(&self) -> &SourceInfo {
        self.chunks.info()
    }
    fn read(&self, r: &Request) -> rustgis_data::Result<Batch> {
        self.chunks.read(r)
    }
    fn streams_chunks(&self) -> bool {
        true
    }
    fn finds_all_by_area(&self) -> bool {
        self.all_by_area
    }
    fn same_as_opened(&self) -> rustgis_data::Result<bool> {
        Ok(true)
    }
    /// Keeps `extent`, then gives the features whose boxes meet it (all of them for `None`), in
    /// file order.
    fn visit_chunks(
        &self,
        extent: Option<Extent>,
        _: usize,
        visit: &mut dyn FnMut(Vec<Feature>) -> rustgis_data::Result<()>,
    ) -> rustgis_data::Result<Batch> {
        self.asked.lock().unwrap().push(extent);
        let near: Vec<Feature> = self
            .chunks
            .ds
            .features
            .iter()
            .filter(|f| extent.is_none_or(|e| f.geometry.as_ref().is_some_and(|g| g.extent().intersects(&e))))
            .cloned()
            .collect();
        let matched = near.len() as u64;
        for chunk in near.chunks(7) {
            visit(chunk.to_vec())?;
        }
        Ok(Batch { complete: true, matched, ..Default::default() })
    }
}

/// A streamed layer that draws nothing from beyond the view reads only the features near it on
/// Web Mercator, and draws what the layer held in memory draws (#1065); one whose labels, stacked
/// strokes, selection or row numbers reach in from beyond the view, or on another projection,
/// reads them all.
#[test]
fn a_streamed_layer_reads_only_the_view_when_nothing_it_draws_reaches_in() {
    use std::sync::{Arc, Mutex};
    // A grid of squares and of points, a degree apart, across 40 degrees.
    let mut squares = Dataset::new("squares", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    let mut points = Dataset::new("points", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    for i in 0..40 {
        for j in 0..40 {
            let (x, y) = (i as f64 - 20.0, j as f64 - 20.0);
            let ring =
                vec![Coord::new(x, y), Coord::new(x + 0.6, y), Coord::new(x + 0.6, y + 0.6), Coord::new(x, y + 0.6), Coord::new(x, y)];
            squares.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Text(format!("s{i}-{j}"))]);
            points.push(Some(Geometry::Point(Coord::new(x + 0.3, y + 0.3))), vec![Value::Text(format!("p{i}-{j}"))]);
        }
    }
    // A view of a few squares near the grid's centre, on Web Mercator and a curved projection,
    // north up and turned.
    let camera = Camera::new(rustgis_geom::lonlat_to_merc(Coord::new(0.3, 0.3)), 2_000.0);
    let total = squares.features.len();
    let cases: [(Dataset, fn(&mut Layer), bool); 7] = [
        (squares.clone(), |_| {}, true),
        (points.clone(), |_| {}, true),
        (squares.clone(), |l| l.labels.enabled = true, false),
        (points.clone(), |l| l.line_strokes = vec![LineStroke { offset: 3.0, width: Some(2.0), ..Default::default() }], false),
        // A selection is drawn from the rows the layer holds: the frame still reads only the view.
        (points, |l| l.selection = vec![0], true),
        (squares.clone(), |l| l.selection = vec![0], true),
        (squares.clone(), |l| l.definition_query = Some("@row_number > 0".into()), false),
    ];
    let views = [rustgis_map::Projection::default(), rustgis_map::Projection::Custom("robinson".into())].into_iter().flat_map(|p| {
        [0.0, 25.0].map(|bearing| {
            (p.clone(), View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: Camera { bearing, ..camera }, sky: false })
        })
    });
    for ((projection, view), (n, (ds, style, near))) in
        views.flat_map(|v| cases.clone().into_iter().enumerate().map(move |c| (v.clone(), c)))
    {
        let mut m = Map::new("near");
        // Only Web Mercator keeps a box of longitude/latitude whole.
        let near = near && projection == rustgis_map::Projection::default();
        m.projection = projection;
        m.basemap = rustgis_map::Basemap::Blank;
        m.add_dataset(ds.clone());
        m.layers[0].labels.default.field = "name".into();
        style(&mut m.layers[0]);
        let expected = render(&mut m.clone(), &view).unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let mut actual = m.clone();
        let mut layer = streamed(&m.layers[0], usize::MAX);
        let info = layer.source.as_ref().unwrap().info().unwrap().clone();
        let features = ds.features.clone();
        let chunks = Chunks { info, ds, size: usize::MAX };
        layer.source = Some(SourceLayer::from_path("near.shp", None, Box::new(Near { chunks, asked: asked.clone(), all_by_area: true })));
        layer.selection = m.layers[0].selection.clone();
        actual.layers[0] = layer;
        let Some(RenderOutput::Cpu(got)) = render_with_backend(&mut actual, &view, true, Backend::Cpu) else {
            panic!("case {n}, {view:?}: a complete frame");
        };
        assert!(got.pixmap.data() == expected.pixmap.data(), "case {n}, {view:?}: the pixels changed");
        let asked = asked.lock().unwrap();
        let drawn = asked.last().copied().flatten();
        if near {
            let e = drawn.unwrap_or_else(|| panic!("case {n}: the whole source was read"));
            let read = features.iter().filter(|f| f.geometry.as_ref().is_some_and(|g| g.extent().intersects(&e))).count();
            // A fifth: the view is read a quarter of its size wider on each side, to be kept.
            assert!(read * 5 < total, "case {n}, {view:?}: {read} of {total} features read for a view of a few");
        } else {
            assert_eq!(drawn, None, "case {n}: a layer reaching in from beyond the view reads everything");
        }
    }
    // A view over most of the grid reads all of it, in file order.
    let mut m = Map::new("whole");
    m.basemap = rustgis_map::Basemap::Blank;
    m.add_dataset(squares.clone());
    let view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: Camera { res: 15_000.0, ..camera }, sky: false };
    let expected = render(&mut m.clone(), &view).unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let mut layer = streamed(&m.layers[0], usize::MAX);
    let info = layer.source.as_ref().unwrap().info().unwrap().clone();
    let chunks = Chunks { info, ds: squares, size: usize::MAX };
    layer.source = Some(SourceLayer::from_path("whole.shp", None, Box::new(Near { chunks, asked: asked.clone(), all_by_area: true })));
    m.layers[0] = layer;
    let Some(RenderOutput::Cpu(got)) = render_with_backend(&mut m, &view, true, Backend::Cpu) else { panic!("a complete frame") };
    assert!(got.pixmap.data() == expected.pixmap.data(), "the pixels changed");
    assert_eq!(asked.lock().unwrap().last().copied().flatten(), None, "a view over most of the layer reads it all");
    // A source whose reads by area leave features out, and a view reaching the latitudes Web
    // Mercator clamps (a point at 88°N drawn on its edge), read everything too.
    let mut far = Dataset::new("far", GeometryType::Point, vec![]);
    for x in 0..200 {
        far.push(Some(Geometry::Point(Coord::new(f64::from(x) * 0.5 - 50.0, 0.0))), vec![]);
    }
    far.push(Some(Geometry::Point(Coord::new(60.0, 88.0))), vec![]);
    let edge = rustgis_geom::lonlat_to_merc(Coord::new(60.0, 88.0));
    for (all_by_area, center) in [(false, rustgis_geom::lonlat_to_merc(Coord::new(0.0, 0.0))), (true, edge)] {
        let mut m = Map::new("far");
        m.basemap = rustgis_map::Basemap::Blank;
        m.add_dataset(far.clone());
        let view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: Camera::new(center, 1_000.0), sky: false };
        let expected = render(&mut m.clone(), &view).unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let mut layer = streamed(&m.layers[0], usize::MAX);
        let info = layer.source.as_ref().unwrap().info().unwrap().clone();
        let chunks = Chunks { info, ds: far.clone(), size: usize::MAX };
        layer.source = Some(SourceLayer::from_path("far.shp", None, Box::new(Near { chunks, asked: asked.clone(), all_by_area })));
        m.layers[0] = layer;
        let Some(RenderOutput::Cpu(got)) = render_with_backend(&mut m, &view, true, Backend::Cpu) else { panic!("a complete frame") };
        assert!(got.pixmap.data() == expected.pixmap.data(), "all by area {all_by_area}: the pixels changed");
        assert_eq!(asked.lock().unwrap().last().copied().flatten(), None, "all by area {all_by_area}: reads everything");
    }
}

/// A streamed layer's view is kept with the geometry drawn from it: the same view again, a short
/// pan, a zoom in and a restyle draw from it without reading the source, as the layer held in
/// memory draws; a pan out of it or the source reset reads again (#1065).
#[test]
fn a_kept_view_draws_the_frames_inside_it_without_reading_the_source() {
    use std::sync::{Arc, Mutex};
    let mut squares = Dataset::new("squares", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    for i in 0..40 {
        for j in 0..40 {
            let (x, y) = (i as f64 - 20.0, j as f64 - 20.0);
            let ring =
                vec![Coord::new(x, y), Coord::new(x + 0.6, y), Coord::new(x + 0.6, y + 0.6), Coord::new(x, y + 0.6), Coord::new(x, y)];
            squares.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Text(format!("s{i}-{j}"))]);
        }
    }
    let mut base = Map::new("kept");
    base.basemap = rustgis_map::Basemap::Blank;
    base.add_dataset(squares.clone());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let mut actual = base.clone();
    let mut layer = streamed(&base.layers[0], usize::MAX);
    let info = layer.source.as_ref().unwrap().info().unwrap().clone();
    layer.source = Some(SourceLayer::from_path(
        "kept.shp",
        None,
        Box::new(Near { chunks: Chunks { info, ds: squares, size: usize::MAX }, asked: asked.clone(), all_by_area: true }),
    ));
    actual.layers[0] = layer;
    let camera = Camera::new(rustgis_geom::lonlat_to_merc(Coord::new(0.3, 0.3)), 2_000.0);
    let mut view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera, sky: false };
    // What drawing `view` reads from the source: the boxes asked for, none for a kept view.
    let frame = |base: &mut Map, actual: &mut Map, view: &View, what: &str| -> Vec<bool> {
        let before = asked.lock().unwrap().len();
        let expected = render(&mut base.clone(), view).unwrap();
        let Some(RenderOutput::Cpu(got)) = render_with_backend(&mut actual.clone(), view, true, Backend::Cpu) else {
            panic!("{what}: a complete frame");
        };
        assert!(got.pixmap.data() == expected.pixmap.data(), "{what}: the pixels changed");
        let asked = asked.lock().unwrap();
        // Each read: whether by area. A whole read is the thinning decision's, made once a
        // projection and level of detail, or a frame reading everything.
        asked[before..].iter().map(Option::is_some).collect()
    };
    assert_eq!(frame(&mut base, &mut actual, &view, "first"), [false, true], "the first frame reads the view");
    assert_eq!(frame(&mut base, &mut actual, &view, "again"), [false; 0], "the same view draws from the kept one");
    view.camera.center.x += view.width * view.camera.res * 0.1;
    assert_eq!(frame(&mut base, &mut actual, &view, "short pan"), [false; 0], "a short pan draws from the kept view");
    view.camera.res /= 2.0;
    assert_eq!(frame(&mut base, &mut actual, &view, "zoom in"), [false], "a zoom in decides its level and draws from the kept view");
    for map in [&mut base, &mut actual] {
        map.layers[0].renderer =
            Renderer::Single(Symbol { fill: Rgba::new(30, 160, 90, 200), ..Symbol::default_for(GeometryType::Polygon, map.layers[0].id) });
    }
    assert_eq!(frame(&mut base, &mut actual, &view, "restyle"), [false; 0], "a restyled layer draws from the kept view");
    view.camera.center.x += view.width * view.camera.res * 3.0;
    assert_eq!(frame(&mut base, &mut actual, &view, "far pan"), [true], "a pan out of the kept view reads again");
    // Robinson reads everything (no box), and leaves the Web Mercator view kept.
    for map in [&mut base, &mut actual] {
        map.projection = rustgis_map::Projection::Custom("robinson".into());
    }
    assert_eq!(frame(&mut base, &mut actual, &view, "robinson"), [false, false], "another projection decides and reads everything");
    for map in [&mut base, &mut actual] {
        map.projection = rustgis_map::Projection::default();
    }
    assert_eq!(frame(&mut base, &mut actual, &view, "back"), [false; 0], "the Web Mercator view is still kept");
    actual.layers[0].source.as_mut().unwrap().reset();
    assert_eq!(frame(&mut base, &mut actual, &view, "reset"), [false, true], "a reset source reads again");
    // A view of nowhere in the layer, past the grid's east edge, is kept with nothing in it.
    view.camera.center = rustgis_geom::lonlat_to_merc(Coord::new(30.0, 0.3));
    assert_eq!(frame(&mut base, &mut actual, &view, "empty"), [true], "an empty view is read");
    assert_eq!(frame(&mut base, &mut actual, &view, "empty again"), [false; 0], "and kept, with nothing in it");
}

/// A streamed layer with a drop shadow reads, for the view it keeps, as far past the map as its
/// shadows reach: a feature past the kept margin casts its shadow onto the map, in the frame that
/// keeps the view and in the one drawn from it.
#[test]
fn a_kept_view_holds_the_features_whose_shadows_reach_the_map() {
    use std::sync::{Arc, Mutex};
    let center = rustgis_geom::lonlat_to_merc(Coord::new(0.0, 0.0));
    let res = 2_000.0;
    let view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: Camera::new(center, res), sky: false };
    // A square from `left` to `left + 10` points right of the map's centre, 10 points tall.
    let square = |left: f64| {
        let (x0, x1) = (center.x + left * res, center.x + (left + 10.0) * res);
        let ring: Vec<Coord> = [(x0, -5.0 * res), (x1, -5.0 * res), (x1, 5.0 * res), (x0, 5.0 * res), (x0, -5.0 * res)]
            .into_iter()
            .map(|(x, y)| rustgis_geom::merc_to_lonlat(Coord::new(x, y)))
            .collect();
        Some(Geometry::Polygon(vec![vec![ring]]))
    };
    let mut squares = Dataset::new("squares", GeometryType::Polygon, vec![]);
    // One in the map; one 85 points past its right edge, past the kept margin (a quarter of its
    // width, 80 points) but within its shadow's reach (100 points to the left); one far away, so
    // that the kept view isn't most of the layer.
    for left in [-5.0, 160.0 + 85.0, 160.0 + 3_000.0] {
        squares.push(square(left), vec![]);
    }
    let mut base = Map::new("kept shadow");
    base.basemap = rustgis_map::Basemap::Blank;
    base.add_dataset(squares.clone());
    base.layers[0].renderer = Renderer::Single(Symbol {
        fill: Rgba::rgb(220, 30, 30),
        stroke_width: 0.0,
        ..Symbol::default_for(GeometryType::Polygon, base.layers[0].id)
    });
    base.layers[0].shadow = Some(rustgis_map::effects::DropShadow { dx: -100.0, dy: 0.0, blur: 0.0, opacity: 1.0, ..Default::default() });
    let expected = render(&mut base.clone(), &view).unwrap();
    // The far square's shadow, 5 to 15 points in from the map's right edge, at mid-height.
    let shade = expected.pixmap.pixel(320 - 10, 120).unwrap();
    assert!(shade.red() < 60, "the square past the margin casts its shadow onto the map: {shade:?}");
    let asked = Arc::new(Mutex::new(Vec::new()));
    let mut actual = base.clone();
    let mut layer = streamed(&base.layers[0], usize::MAX);
    let info = layer.source.as_ref().unwrap().info().unwrap().clone();
    layer.source = Some(SourceLayer::from_path(
        "kept.shp",
        None,
        Box::new(Near { chunks: Chunks { info, ds: squares, size: usize::MAX }, asked: asked.clone(), all_by_area: true }),
    ));
    actual.layers[0] = layer;
    for what in ["the frame keeping the view", "the frame drawn from it"] {
        let before = asked.lock().unwrap().len();
        let Some(RenderOutput::Cpu(got)) = render_with_backend(&mut actual.clone(), &view, true, Backend::Cpu) else {
            panic!("{what}: a complete frame")
        };
        let reads: Vec<bool> = asked.lock().unwrap()[before..].iter().map(Option::is_some).collect();
        assert!(got.pixmap.data() == expected.pixmap.data(), "{what} (reads {reads:?}): the pixels changed");
    }
    assert!(asked.lock().unwrap().iter().any(Option::is_some), "the view was read by area");
}

/// A source that keeps each request a complete read asks, and answers as the one it wraps.
struct Asked {
    inner: Box<dyn FeatureSource>,
    asked: std::sync::Arc<std::sync::Mutex<Vec<Option<Request>>>>,
}

impl FeatureSource for Asked {
    fn info(&self) -> &SourceInfo {
        self.inner.info()
    }
    fn read(&self, r: &Request) -> rustgis_data::Result<Batch> {
        self.inner.read(r)
    }
    fn coord_crs(&self) -> rustgis_data::raster::Crs {
        self.inner.coord_crs()
    }
    fn reads_own_box(&self) -> bool {
        self.inner.reads_own_box()
    }
    fn streams_chunks(&self) -> bool {
        self.inner.streams_chunks()
    }
    fn finds_all_by_area(&self) -> bool {
        self.inner.finds_all_by_area()
    }
    fn same_as_opened(&self) -> rustgis_data::Result<bool> {
        self.inner.same_as_opened()
    }
    fn visit_chunks(
        &self,
        extent: Option<Extent>,
        bytes: usize,
        visit: &mut dyn FnMut(Vec<Feature>) -> rustgis_data::Result<()>,
    ) -> rustgis_data::Result<Batch> {
        self.asked.lock().unwrap().push(extent.map(|extent| Request { extent: Some(extent), limit: usize::MAX, own: None }));
        self.inner.visit_chunks(extent, bytes, visit)
    }
    fn visits_ids(&self) -> bool {
        self.inner.visits_ids()
    }
    /// Kept as a request of no extent with the number of ids as its limit (a read by ids), then
    /// answered.
    fn visit_ids_chunks(
        &self,
        ids: &[u64],
        bytes: usize,
        visit: &mut dyn FnMut(Vec<Feature>) -> rustgis_data::Result<()>,
    ) -> rustgis_data::Result<Batch> {
        self.asked.lock().unwrap().push(Some(Request { extent: None, limit: ids.len(), own: None }));
        self.inner.visit_ids_chunks(ids, bytes, visit)
    }
    /// Kept as asked, then answered by the wrapped source.
    fn visit_request_chunks(
        &self,
        req: &Request,
        bytes: usize,
        visit: &mut dyn FnMut(Vec<Feature>) -> rustgis_data::Result<()>,
    ) -> rustgis_data::Result<Batch> {
        self.asked.lock().unwrap().push(Some(*req));
        self.inner.visit_request_chunks(req, bytes, visit)
    }
}

/// A projected Shapefile on a map drawn in its own system reads only the view, by the view's box
/// in the file's units, and draws what reading the whole file drew (#2788); on a map in another
/// system it reads by no box (by its index of boxes as drawn). A Web Mercator file on Web
/// Mercator reads by its box too.
#[test]
fn a_shapefile_on_a_map_in_its_own_system_reads_the_view_in_its_units() {
    use rustgis_data::raster::Crs;
    use std::sync::{Arc, Mutex};
    rustgis_data::source::shp::use_temporary_index_dir();
    let dir = tempfile::tempdir().unwrap();
    for (crs, projection, own) in [
        (Crs::from_epsg(32631).unwrap(), rustgis_map::Projection::Custom("EPSG:32631".into()), true),
        (Crs::from_epsg(32631).unwrap(), rustgis_map::Projection::default(), false),
        (Crs::WebMercator, rustgis_map::Projection::default(), true),
    ] {
        // Squares 600 m wide, 1 km apart, over 40 km around Paris, in the file's own units.
        let (x0, y0) = if crs == Crs::WebMercator { (250_000.0, 6_230_000.0) } else { (440_000.0, 5_400_000.0) };
        let mut ds = Dataset::new("squares", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        for i in 0..40 {
            for j in 0..40 {
                let (x, y) = (x0 + f64::from(i) * 1000.0, y0 + f64::from(j) * 1000.0);
                let ring = vec![
                    Coord::new(x, y),
                    Coord::new(x + 600.0, y),
                    Coord::new(x + 600.0, y + 600.0),
                    Coord::new(x, y + 600.0),
                    Coord::new(x, y),
                ];
                ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Text(format!("s{i}-{j}"))]);
            }
        }
        ds.held_in = crs;
        let path = dir.path().join(format!("squares-{}.shp", crs.label().replace([':', ' ', '/'], "_")));
        rustgis_data::io::write_path_in(&ds, &path, crs).unwrap();
        let mut base = Map::new("own");
        base.basemap = rustgis_map::Basemap::Blank;
        base.projection = projection.clone();
        let opened = rustgis_data::source::shp::ShpSource::open_path(&path, "squares").unwrap();
        let mut held = ds.clone();
        held.fields = opened.info().fields.clone();
        base.add_dataset(held);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let mut actual = base.clone();
        let mut layer = streamed(&base.layers[0], usize::MAX);
        layer.source =
            Some(SourceLayer::from_path(path.to_string_lossy(), None, Box::new(Asked { inner: Box::new(opened), asked: asked.clone() })));
        actual.layers[0] = layer;
        // A view of a few squares in the middle of the grid.
        let middle = if crs == Crs::WebMercator {
            Coord::new(x0 + 20_300.0, y0 + 20_300.0)
        } else {
            rustgis_geom::lonlat_to_merc(Coord::new(2.35, 48.85))
        };
        let center = if own && crs != Crs::WebMercator { Coord::new(x0 + 20_300.0, y0 + 20_300.0) } else { middle };
        let view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: Camera::new(center, 15.0), sky: false };
        let what = format!("{} on {projection:?}", crs.label());
        // The first frame reads the whole file (its stored boxes checked); the ones after only
        // the view, and draw what it drew.
        let mut whole = None;
        for frame in 0..3 {
            let Some(RenderOutput::Cpu(got)) = render_with_backend(&mut actual.clone(), &view, true, Backend::Cpu) else {
                panic!("{what}: a complete frame");
            };
            let whole = whole.get_or_insert_with(|| got.pixmap.data().to_vec());
            assert!(got.pixmap.data() == whole.as_slice(), "{what}, frame {frame}: the pixels changed");
        }
        let asked = asked.lock().unwrap();
        let by_box: Vec<&Request> = asked.iter().flatten().collect();
        if own {
            let req = by_box.last().unwrap_or_else(|| panic!("{what}: never read by a box"));
            let (asked_crs, b) = req.own.unwrap_or_else(|| panic!("{what}: read by longitude/latitude"));
            assert_eq!(asked_crs, crs, "{what}");
            assert!(b.width() < 10_000.0 && b.intersects(&Extent::new(x0, y0, x0 + 40_000.0, y0 + 40_000.0)), "{what}: {b:?}");
        } else {
            // A map in another system reads by the features' boxes as drawn (#2788), not by a box.
            assert!(
                by_box.iter().all(|r| r.own.is_none() && r.extent.is_none()),
                "{what}: a map in another system reads by its index, not {by_box:?}"
            );
        }
    }
}

/// How many reads a recording source has been asked.
fn asked_len(asked: &std::sync::Mutex<Vec<Option<Request>>>) -> usize {
    asked.lock().unwrap().len()
}

/// A streamed Shapefile on a map that doesn't draw it as it is (a UTM file on Web Mercator or
/// Robinson, a longitude/latitude file on Robinson) reads every feature on its first frame and
/// indexes their boxes as drawn; the frames after read only the features that index finds in the
/// view, by id, and draw what the whole read drew (#2788). That includes a long line drawn
/// straight across the view on Robinson while its box in the file misses the view's box.
#[test]
fn a_shapefile_on_another_map_reads_the_view_by_its_boxes_as_drawn() {
    use rustgis_data::raster::Crs;
    use std::sync::{Arc, Mutex};
    rustgis_data::source::shp::use_temporary_index_dir();
    let dir = tempfile::tempdir().unwrap();
    let utm = Crs::from_epsg(32631).unwrap();
    let robinson = rustgis_map::Projection::Custom("robinson".into());
    let squares = |x0: f64, y0: f64, step: f64| {
        let mut ds = Dataset::new("squares", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        for i in 0..40 {
            for j in 0..40 {
                let (x, y) = (x0 + f64::from(i) * step, y0 + f64::from(j) * step);
                let w = step * 0.6;
                let ring = vec![Coord::new(x, y), Coord::new(x + w, y), Coord::new(x + w, y + w), Coord::new(x, y + w), Coord::new(x, y)];
                ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Text(format!("s{i}-{j}"))]);
            }
        }
        ds
    };
    // A line from 60°E on the equator to 60°E at 80°N, beside squares of a degree.
    let mut lines = Dataset::new("lines", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    lines.push(Some(Geometry::Line(vec![vec![Coord::new(60.0, 0.0), Coord::new(60.0, 80.0)]])), vec![Value::Text("long".into())]);
    for i in 0..40 {
        for j in 0..40 {
            let (x, y) = (f64::from(i) - 20.0, f64::from(j) - 20.0);
            lines.push(
                Some(Geometry::Line(vec![vec![Coord::new(x, y), Coord::new(x + 0.6, y + 0.6)]])),
                vec![Value::Text(format!("l{i}-{j}"))],
            );
        }
    }
    let cases: [(&str, Dataset, Crs, rustgis_map::Projection); 3] = [
        ("utm on web mercator", squares(440_000.0, 5_400_000.0, 1000.0), utm, rustgis_map::Projection::default()),
        ("utm on robinson", squares(440_000.0, 5_400_000.0, 1000.0), utm, robinson.clone()),
        ("long line on robinson", lines, Crs::LonLat, robinson),
    ];
    for (what, mut ds, crs, projection) in cases {
        ds.held_in = crs;
        let path = dir.path().join(format!("{}.shp", what.replace(' ', "-")));
        rustgis_data::io::write_path_in(&ds, &path, crs).unwrap();
        let mut base = Map::new("drawn");
        base.basemap = rustgis_map::Basemap::Blank;
        base.projection = projection;
        let opened = rustgis_data::source::shp::ShpSource::open_path(&path, "drawn").unwrap();
        let mut held = ds.clone();
        held.fields = opened.info().fields.clone();
        base.add_dataset(held);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let asked_handle = Arc::clone(&asked);
        let mut actual = base.clone();
        let mut layer = streamed(&base.layers[0], usize::MAX);
        layer.source =
            Some(SourceLayer::from_path(path.to_string_lossy(), None, Box::new(Asked { inner: Box::new(opened), asked: asked.clone() })));
        actual.layers[0] = layer;
        let flat = actual.flat();
        // The long line's middle as drawn (its two ends' places, halfway), else the squares' middle.
        let center = if what.starts_with("long") {
            let (a, b) = (flat.forward(Coord::new(60.0, 0.0)).unwrap(), flat.forward(Coord::new(60.0, 80.0)).unwrap());
            Coord::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0)
        } else {
            flat.forward(Coord::new(2.25, 48.9)).unwrap()
        };
        let view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: Camera::new(center, 40.0), sky: false };
        // The first frame reads every feature and has their boxes indexed off the frame; the
        // frames after read every feature until the index lands, then only those it finds.
        let by_ids = |r: &Option<Request>| r.is_some_and(|r| r.extent.is_none() && r.own.is_none());
        let mut whole = None;
        let mut frames = 0;
        loop {
            let Some(RenderOutput::Cpu(got)) = render_with_backend(&mut actual.clone(), &view, true, Backend::Cpu) else {
                panic!("{what}: a complete frame");
            };
            let data = got.pixmap.data();
            let whole = whole.get_or_insert_with(|| data.to_vec());
            assert!(data == whole.as_slice(), "{what}, frame {frames}: the pixels changed");
            assert!(data.chunks(4).any(|p| p != &data[..4]), "{what}: nothing drawn");
            // Every read of the first frame is of every feature: there is no index yet.
            if frames == 0 {
                let first = asked.lock().unwrap().clone();
                assert!(!first.is_empty() && first.iter().all(Option::is_none), "{what}: the first frame read {first:?}");
            }
            frames += 1;
            if asked.lock().unwrap().last().is_some_and(by_ids) {
                break;
            }
            assert!(frames < 2_000, "{what}: never read by ids");
            std::thread::sleep(std::time::Duration::from_millis(2)); // test-wait: the index is packed on a worker
        }
        // One more frame, read by ids too, draws the same.
        let Some(RenderOutput::Cpu(got)) = render_with_backend(&mut actual.clone(), &view, true, Backend::Cpu) else {
            panic!("{what}: a complete frame");
        };
        assert!(Some(got.pixmap.data()) == whole.as_deref(), "{what}: the pixels changed");
        let asked = asked.lock().unwrap();
        assert_eq!(asked.first(), Some(&None), "{what}: the first frame reads every feature");
        let last = asked.last().copied().flatten().filter(|r| by_ids(&Some(*r)));
        // A fifth at most: the view is read a quarter of its size wider on each side, to be kept.
        let ids = last.map_or(0, |r| r.limit);
        assert!(ids > 0 && ids * 5 < ds.features.len(), "{what}: {ids} of {} features read for the view", ds.features.len());
        drop(asked);
        // Zoomed in, a new level of detail decides its thinning from every feature (once a level,
        // #1121); the view itself is read by ids, or drawn from the view kept, never whole.
        let before = asked_len(&asked_handle);
        let zoomed = View { camera: Camera { res: view.camera.res / 2.0, ..view.camera }, ..view };
        let Some(RenderOutput::Cpu(got)) = render_with_backend(&mut actual.clone(), &zoomed, true, Backend::Cpu) else {
            panic!("{what}: a zoomed frame");
        };
        // Exactly one read of every feature (the new level's decision), the view itself read by
        // ids or drawn from the view kept: a whole read of it would be a second.
        let asked = asked_handle.lock().unwrap();
        let zoom = &asked[before..];
        assert!(zoom.iter().filter(|r| r.is_none()).count() == 1 && zoom.iter().all(|r| r.is_none() || by_ids(r)), "{what}: {zoom:?}");
        // And it draws what a source opened afresh, read whole, draws at that zoom.
        let mut fresh = base.clone();
        let mut layer = streamed(&base.layers[0], usize::MAX);
        layer.source = Some(SourceLayer::from_path(
            path.to_string_lossy(),
            None,
            Box::new(rustgis_data::source::shp::ShpSource::open_path(&path, "drawn").unwrap()),
        ));
        fresh.layers[0] = layer;
        let Some(RenderOutput::Cpu(whole_zoomed)) = render_with_backend(&mut fresh, &zoomed, true, Backend::Cpu) else {
            panic!("{what}: a zoomed whole frame");
        };
        assert!(got.pixmap.data() == whole_zoomed.pixmap.data(), "{what}: the zoomed pixels changed");
    }
}

/// `@row_number` keeps each feature's position in the layer across chunks (#3271): a definition
/// query or display filter like `@row_number <= 3` draws the same features as the whole layer.
#[test]
fn streamed_row_number_keeps_layer_position_across_chunks() {
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..8 {
        ds.push(Some(Geometry::Point(Coord::new(-3.5 + i as f64, 0.0))), vec![Value::Int(i)]);
    }
    let view = View {
        width: 240.0,
        height: 120.0,
        pixels_per_point: 1.0,
        camera: Camera::new(rustgis_geom::lonlat_to_merc(Coord::new(0.0, 0.0)), 6_000.0),
        sky: false,
    };
    let cases: [(&str, fn(&mut Layer)); 2] = [
        ("definition query", |l| l.definition_query = Some("@row_number <= 3".into())),
        ("display filter", |l| {
            l.display_filters = vec![rustgis_map::effects::DisplayFilter {
                name: "first three".into(),
                min_scale: None,
                max_scale: None,
                where_: "@row_number <= 3".into(),
            }];
        }),
    ];
    for (name, configure) in cases {
        let mut whole = Map::new("whole");
        whole.basemap = rustgis_map::Basemap::Blank;
        whole.add_dataset(ds.clone());
        configure(&mut whole.layers[0]);
        let expected = render(&mut whole.clone(), &view).unwrap();

        let mut chunked = whole.clone();
        chunked.layers[0] = streamed(&whole.layers[0], 2);
        let Some(RenderOutput::Cpu(got)) = render_with_backend(&mut chunked, &view, true, Backend::Cpu) else {
            panic!("{name}: expected complete streamed frame");
        };
        assert!(got.pixmap.data() == expected.pixmap.data(), "{name}: streamed pixels differed from whole layer");
    }
}

/// The production streamed painter still sees fields used by expressions and labels.
#[test]
fn shapefile_draw_fields_match_resident_pixels() {
    rustgis_data::source::shp::use_temporary_index_dir();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("styled.shp");
    let mut ds = Dataset::new(
        "styled",
        GeometryType::Point,
        vec![Field::new("spare", FieldType::Text), Field::new("score", FieldType::Integer), Field::new("name", FieldType::Text)],
    );
    for i in 0..4 {
        ds.push(
            Some(Geometry::Point(Coord::new(i as f64 - 1.5, 0.0))),
            vec![Value::Text("unused".into()), Value::Int(i), Value::Text(format!("Site {i}"))],
        );
    }
    rustgis_data::io::write_path_in(&ds, &path, rustgis_data::raster::Crs::LonLat).unwrap();
    let source = rustgis_data::source::shp::ShpSource::open_path(&path, "styled").unwrap();
    ds.fields = source.info().fields.clone();
    let mut resident = Map::new("styles");
    resident.basemap = rustgis_map::Basemap::Blank;
    resident.add_dataset(ds);
    let layer = &mut resident.layers[0];
    layer.definition_query = Some("score > 0".into());
    layer.symbol_by.size = Some("5 + score".into());
    layer.labels.enabled = true;
    layer.labels.default.field = "name".into();
    assert_eq!(draw_fields(layer), Some(vec![1, 2]));
    let view = View { width: 360.0, height: 120.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 1500.0), sky: false };
    let expected = render_cpu(&mut resident.clone(), &view, true, false, &mut None, &Env::default()).unwrap();
    resident.layers[0].source = Some(SourceLayer::from_path(path.to_string_lossy(), None, Box::new(source)));
    let rendered = render_cpu(&mut resident, &view, true, false, &mut None, &Env::default()).unwrap();
    assert_eq!(rendered.pixmap.data(), expected.pixmap.data());
}

#[test]
fn streamed_label_fields_include_the_guide_key_and_text_expression() {
    let fields = ["spare", "route", "name"].map(|n| Field::new(n, FieldType::Text));
    let mut layer = rustgis_map::Layer::new(1, Dataset::new("stops", GeometryType::Point, fields.into()));
    layer.labels.default.field.clear();
    layer.labels.default.guide = Some(rustgis_map::LabelGuide { layer: "Routes".into(), field: Some("route".into()) });
    layer.labels.default.by.text = Some("name".into());
    layer.labels.enabled = false;
    assert_eq!(draw_fields(&layer), Some(vec![]));
    layer.labels.enabled = true;
    assert_eq!(draw_fields(&layer), Some(vec![1, 2]));
}

/// A streamed draw reads the fields a label class's callout line starts at (#4558).
#[test]
fn a_streamed_draw_reads_the_callout_line_fields() {
    let ds = Dataset::new(
        "lines",
        GeometryType::Point,
        vec![Field::new("spare", FieldType::Text), Field::new("FROM_X", FieldType::Double), Field::new("FROM_Y", FieldType::Double)],
    );
    let mut map = Map::new("lines");
    map.basemap = rustgis_map::Basemap::Blank;
    map.add_dataset(ds);
    let layer = &mut map.layers[0];
    layer.labels.enabled = true;
    layer.labels.default.field = "spare".into();
    assert_eq!(draw_fields(layer), Some(vec![0]));
    layer.labels.default.callout_from = Some(["FROM_X".into(), "FROM_Y".into()]);
    assert_eq!(draw_fields(layer), Some(vec![0, 1, 2]));
}

/// A broad interactive draw says when it samples, and a zoomed view within the same
/// layer renders every match once the independent index count is below the cap.
#[test]
fn shapefile_broad_draw_samples_only_above_the_view_limit() {
    use rustgis_data::loss::LossCode;
    rustgis_data::source::shp::use_temporary_index_dir();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("overview.shp");
    let mut ds = Dataset::new("overview", GeometryType::Point, vec![]);
    for i in 0..24 {
        ds.push(Some(Geometry::Point(Coord::new(i as f64 * 0.1 - 1.15, 0.0))), vec![]);
    }
    rustgis_data::io::write_path_in(&ds, &path, rustgis_data::raster::Crs::LonLat).unwrap();
    let opened = rustgis_data::source::shp::ShpSource::open_path(&path, "overview").unwrap();
    ds.fields = opened.info().fields.clone();
    let mut resident = Map::new("overview");
    resident.basemap = rustgis_map::Basemap::Blank;
    resident.add_dataset(ds);
    let mut linked = resident.clone();
    let mut source = SourceLayer::from_path(path.to_string_lossy(), None, Box::new(opened));
    source.limit = 4;
    linked.layers[0].source = Some(source);
    let mut view =
        View { width: 360.0, height: 120.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 1000.0), sky: false };
    // Validate the file's boxes before a view can use its spatial index.
    render(&mut linked, &view).unwrap();
    approximations::take();
    let sampled = render(&mut linked, &view).unwrap();
    let complete = render(&mut resident, &view).unwrap();
    assert_ne!(sampled.pixmap.data(), complete.pixmap.data());
    assert!(
        approximations::take()
            .iter()
            .any(|note| { note.loss == Some(LossCode::ApproximatedFeatureSample) && note.contains("4 of the 24 features") })
    );

    // Four points fit the viewport. Its draw margin also includes the next point on
    // either side, which must not turn an under-cap view into a sample.
    view.camera.res = 145.0;
    let zoomed = render(&mut linked, &view).unwrap();
    let complete = render(&mut resident, &view).unwrap();
    assert_eq!(zoomed.pixmap.data(), complete.pixmap.data());
    assert!(approximations::take().iter().all(|note| note.loss != Some(LossCode::ApproximatedFeatureSample)));

    view.camera.res = 25.0;
    view.camera.center = rustgis_geom::lonlat_to_merc(Coord::new(-0.05, 0.0));
    let zoomed = render(&mut linked, &view).unwrap();
    let complete = render(&mut resident, &view).unwrap();
    assert_eq!(zoomed.pixmap.data(), complete.pixmap.data());
    assert!(approximations::take().iter().all(|note| note.loss != Some(LossCode::ApproximatedFeatureSample)));
}

/// A selection leaves a crowded view sampled, as it is with nothing selected, and is drawn as a
/// pass of its own from the rows the layer holds: a selected feature the sample left out is
/// highlighted as on the layer held in memory, and nothing else changes.
#[test]
fn a_selection_keeps_the_sample_and_draws_its_own_pass() {
    use rustgis_data::loss::LossCode;
    rustgis_data::source::shp::use_temporary_index_dir();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("selected.shp");
    let mut ds = Dataset::new("selected", GeometryType::Point, vec![]);
    for i in 0..24 {
        ds.push(Some(Geometry::Point(Coord::new(i as f64 * 0.1 - 1.15, 0.0))), vec![]);
    }
    rustgis_data::io::write_path_in(&ds, &path, rustgis_data::raster::Crs::LonLat).unwrap();
    let opened = rustgis_data::source::shp::ShpSource::open_path(&path, "selected").unwrap();
    ds.fields = opened.info().fields.clone();
    let mut resident = Map::new("selected");
    resident.basemap = rustgis_map::Basemap::Blank;
    resident.add_dataset(ds);
    let mut linked = resident.clone();
    let mut source = SourceLayer::from_path(path.to_string_lossy(), None, Box::new(opened));
    source.limit = 4;
    linked.layers[0].source = Some(source);
    let view = View { width: 360.0, height: 120.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 1000.0), sky: false };
    // Validate the file's boxes before a view can use its spatial index, and let the view's read
    // land, so that no read replaces the rows held between the frames below.
    render(&mut linked, &view).unwrap();
    settle(&mut linked, &view);
    approximations::take();
    let plain = render(&mut linked, &view).unwrap();
    approximations::take();
    // The layer holds every feature, as a selection beyond the view's rows will: a point the
    // sample left out (nothing drawn where it is), and the same point held in memory.
    linked.layers[0].dataset.features = resident.layers[0].dataset.features.clone();
    let px = |c: Coord| ((180.0 + c.x * 111_319.49 / 1000.0).floor() as u32, 60);
    let background = plain.pixmap.pixel(2, 2).unwrap();
    let held = &linked.layers[0].dataset.features;
    let (row, c) = (0..held.len())
        .filter_map(|r| match held.geometry(r).as_deref() {
            Some(Geometry::Point(c)) => Some((r, *c)),
            _ => None,
        })
        .find(|(_, c)| plain.pixmap.pixel(px(*c).0, px(*c).1) == Some(background))
        .expect("a held point the sample left out");
    let same = resident.layers[0].dataset.features.rows().position(|f| f.geometry().as_deref() == Some(&Geometry::Point(c))).unwrap();
    let (x, y) = px(c);
    linked.layers[0].selection = vec![row];
    resident.layers[0].selection = vec![same];
    let selected = render(&mut linked, &view).unwrap();
    assert!(
        approximations::take()
            .iter()
            .any(|note| note.loss == Some(LossCode::ApproximatedFeatureSample) && note.contains("4 of the 24 features")),
        "a selection must leave the view sampled"
    );
    let complete = render(&mut resident, &view).unwrap();
    let at = |p: &tiny_skia::Pixmap, x: u32, y: u32| p.pixel(x, y).unwrap();
    let cyan = |p: &tiny_skia::Pixmap, x: u32, y: u32| {
        let c = at(p, x, y);
        (c.red(), c.green(), c.blue(), c.alpha()) == (SELECTION.r(), SELECTION.g(), SELECTION.b(), 255)
    };
    let near = |px: u32, py: u32| px.abs_diff(x) <= 12 && py.abs_diff(y) <= 12;
    let (mut halo, mut halo_in_memory) = (0, 0);
    for py in 0..120 {
        for px in 0..360 {
            // Only its highlight changed: the layer drew the same sample.
            if at(&selected.pixmap, px, py) != at(&plain.pixmap, px, py) {
                assert!(near(px, py), "pixel {px},{py} changed away from the selection");
            }
            if near(px, py) {
                halo += usize::from(cyan(&selected.pixmap, px, py));
                halo_in_memory += usize::from(cyan(&complete.pixmap, px, py));
            }
        }
    }
    // Highlighted as the layer held in memory highlights it.
    assert!(halo > 0, "the selected point is highlighted");
    assert_eq!(halo, halo_in_memory);
}

/// Complete Shapefile drawings must not clear the interaction window's numbering refusal.
#[test]
fn streamed_row_number_refusal_survives_whole_draw() {
    rustgis_data::source::shp::use_temporary_index_dir();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sites.shp");
    let mut ds = Dataset::new("sites", GeometryType::Point, vec![]);
    for x in [-20.0, 20.0] {
        ds.push(Some(Geometry::Point(Coord::new(x, 0.0))), vec![]);
    }
    rustgis_data::io::write_path(&ds, &path).unwrap();
    for pitch in [0.0, 0.4] {
        let source = rustgis_data::source::open_path(&path, None).unwrap();
        let mut map = Map::new("refused interaction window");
        map.basemap = rustgis_map::Basemap::Blank;
        let id = map.add_streamed("Sites", SourceLayer::from_path(path.to_string_lossy(), None, source));
        map.layer_mut(id).unwrap().definition_query = Some("@row_number = 1".into());
        let mut camera = Camera::new(rustgis_geom::lonlat_to_merc(Coord::new(20.0, 0.0)), 30.0);
        camera.pitch = pitch;
        let view = View { width: 240.0, height: 120.0, pixels_per_point: 1.0, camera, sky: false };
        settle(&mut map, &view);
        let layer = map.layer_mut(id).unwrap();
        assert_eq!(layer.dataset.features.len(), 1);
        layer.selection = vec![0];
        let error = layer.source.as_ref().unwrap().read_error().unwrap();
        assert!(error.contains("Use Load All Features"), "{error}");
        assert!(render_with_backend(&mut map, &view, true, Backend::Cpu).is_some());
        let layer = map.layer(id).unwrap();
        assert_eq!(layer.source.as_ref().unwrap().read_error(), Some(error));
        assert_eq!(layer.selection, vec![0]);
        assert_eq!(layer.query_rows(&layer.dataset).as_deref(), Some(&[false][..]));
    }
}

/// A map export must report an unnumbered window rather than write a picture missing its layer.
#[test]
fn streamed_row_number_refusal_reaches_map_export() {
    for pitch in [0.0, 35.0] {
        row_number_export_refusal(pitch, false);
    }
}

/// A complete point layer must not strip a refused window's source from the tilted snapshot.
#[test]
fn streamed_row_number_refusal_survives_tilted_snapshot() {
    row_number_export_refusal(35.0, true);
}

/// Exercises exports with one window source, or with an additional complete depth snapshot.
fn row_number_export_refusal(pitch: f64, mixed: bool) {
    let mut ds = Dataset::new("sites", GeometryType::Point, vec![]);
    for x in [-20.0, 20.0] {
        ds.push(Some(Geometry::Point(Coord::new(x, 0.0))), vec![]);
    }
    let bytes = std::sync::Arc::new(rustgis_data::source::fgb::write(&ds).unwrap());
    let source = rustgis_data::source::open_shared("sites.fgb", bytes.clone(), None).unwrap();
    let mut map = Map::new("refused window");
    map.basemap = rustgis_map::Basemap::Blank;
    let id = map.add_streamed("Sites", SourceLayer::from_bytes("sites.fgb", bytes, None, source));
    let layer = map.layer_mut(id).unwrap();
    layer.definition_query = Some("@row_number = 1".into());
    let whole = layer.load_all().unwrap();
    let second = whole.features.last().unwrap().geometry.as_ref().unwrap().extent().center();
    if mixed {
        let other = map.add_dataset(whole.clone());
        *map.layer_mut(other).unwrap() = streamed(map.layer(other).unwrap(), 1);
    }
    let view = View {
        width: 240.0,
        height: 120.0,
        pixels_per_point: 1.0,
        camera: Camera { pitch, ..Camera::new(rustgis_geom::lonlat_to_merc(second), 30.0) },
        sky: false,
    };
    let why = render_png(&mut map, &view).unwrap_err();
    assert!(why.contains("Sites") && why.contains("@row_number") && why.contains("Use Load All Features"), "{why}");
    map.layer_mut(id).unwrap().definition_query = None;
    assert!(render_png(&mut map, &view).is_ok(), "clearing the query must recover the export");
}

/// A moving view's drape whose masked layer's mask can't be read has no extruded shapes to show
/// (#3333): none rather than the rest without that layer's, so the view's own frame draws it and
/// says why.
#[test]
fn a_drapes_failed_mask_read_gives_no_shapes() {
    let c = Coord::new;
    let square =
        |x0: f64, x1: f64, y0: f64, y1: f64| Geometry::Polygon(vec![vec![vec![c(x0, y0), c(x1, y0), c(x1, y1), c(x0, y1), c(x0, y0)]]]);
    let mut base = Map::new("drape mask");
    base.basemap = rustgis_map::Basemap::Blank;
    let mut district = Dataset::new("district", GeometryType::Polygon, vec![]);
    district.push(Some(square(-1.0, 1.0, -1.0, 1.0)), vec![]);
    let mask = base.add_dataset(district);
    let mut blocks = Dataset::new("blocks", GeometryType::Polygon, vec![]);
    blocks.push(Some(square(-0.2, 0.2, -0.2, 0.2)), vec![]);
    let id = base.add_dataset(blocks);
    if let Some(l) = base.layer_mut(id) {
        l.extrusion = Some(rustgis_map::effects::Extrusion { height: 1_000.0, factor: 1.0, ..Default::default() });
        l.mask = Some("district".into());
    }
    let camera = Camera { center: c(0.0, 0.0), res: 2_000.0, bearing: 0.0, pitch: 40.0 };
    let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
    assert_eq!(extruded_shapes_on_drape(&mut base.clone(), &view, TILT_DRAPE_MARGIN, 4096).map(|s| s.len()), Some(1));
    let mut failed = base.clone();
    *failed.layer_mut(mask).unwrap() = streamed(base.layer(mask).unwrap(), 0);
    assert!(extruded_shapes_on_drape(&mut failed, &view, TILT_DRAPE_MARGIN, 4096).is_none());
}

/// A point layer read in place and drawn in symbol levels draws its levels a batch at a time:
/// said, with `approximated.levels`, once it has more than one batch; one batch says nothing.
#[test]
fn levels_drawn_a_batch_at_a_time_are_said() {
    let mut ds = Dataset::new("towns", GeometryType::Point, vec![]);
    for i in 0..6 {
        ds.push(Some(Geometry::Point(Coord::new(i as f64 * 0.001, 0.0))), vec![]);
    }
    let mut m = Map::new("test");
    m.add_dataset(ds);
    m.camera = Camera::new(Coord::new(0.0, 0.0), 30.0);
    let mark = |size: f32| rustgis_map::LineStroke {
        markers: Some(rustgis_map::LineMarkers { size, at: rustgis_map::Placements::FIRST, ..Default::default() }),
        ..Default::default()
    };
    m.layers[0].line_strokes = vec![mark(12.0), mark(4.0)];
    m.layers[0].stroke_levels = true;
    let view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: m.camera, sky: false };
    let said_of = |m: &Map, size: usize| {
        let mut actual = m.clone();
        actual.layers[0] = streamed(&m.layers[0], size);
        crate::approximations::take();
        render(&mut actual, &view).unwrap();
        crate::approximations::take()
            .iter()
            .any(|n| n.loss == Some(rustgis_data::loss::LossCode::ApproximatedLevels) && n.contains("a batch of features at a time"))
    };
    let said = |size| said_of(&m, size);
    assert!(!said(100), "one batch");
    assert!(said(2), "three batches");
    // Room for one waiting in each batch of two: one past it in each, three said together.
    let mut actual = m.clone();
    actual.layers[0] = streamed(&m.layers[0], 2);
    crate::approximations::take();
    crate::LEVEL_LIMIT.with(|c| c.set(Some(1)));
    let r = render(&mut actual, &view);
    crate::LEVEL_LIMIT.with(|c| c.set(None));
    r.unwrap();
    let notes = crate::approximations::take();
    assert!(notes.iter().any(|n| n.contains("3 of its features are drawn a feature at a time")), "{notes:?}");
    // A mixed layer's points in the batches after its polygon's draw at once, over its levels: said
    // too (#4566). In the batches before it they end up under them, as in one batch.
    let c = |x: f64, y: f64| Coord::new(x * 0.001, y * 0.001);
    let polygon = Geometry::Polygon(vec![vec![vec![c(0.0, 0.0), c(5.0, 0.0), c(5.0, 1.0), c(0.0, 1.0), c(0.0, 0.0)]]]);
    for (at, expected) in [(0, true), (5, false)] {
        let mut ds = Dataset::new("mixed", GeometryType::Point, vec![]);
        for i in 0..6 {
            ds.push(Some(if i == at { polygon.clone() } else { Geometry::Point(c(i as f64, 0.0)) }), vec![]);
        }
        let mut mixed = Map::new("test");
        mixed.add_dataset(ds);
        (mixed.layers[0].stroke_levels, mixed.layers[0].fill_outline_level) = (true, Some(2));
        assert_eq!(said_of(&mixed, 2), expected, "polygon at {at}");
    }
}

/// Points of a layer read in place, drawn apart by Displacement with symbol levels on: their
/// marks draw a point at a time, said as for a layer in memory.
#[test]
fn displaced_marks_of_a_layer_read_in_place_are_said() {
    use rustgis_map::effects::{Aggregation, Displacement};
    let mut ds = Dataset::new("towns", GeometryType::Point, vec![]);
    for _ in 0..2 {
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    }
    let mut m = Map::new("test");
    m.add_dataset(ds);
    m.camera = Camera::new(Coord::new(0.0, 0.0), 30.0);
    let mark = |size: f32| rustgis_map::LineStroke {
        markers: Some(rustgis_map::LineMarkers { size, at: rustgis_map::Placements::FIRST, ..Default::default() }),
        ..Default::default()
    };
    m.layers[0].line_strokes = vec![mark(12.0), mark(4.0)];
    m.layers[0].stroke_levels = true;
    let d = Displacement { distance: 20.0, ..Displacement::default() };
    m.layers[0].aggregation = Some(Aggregation { displacement: Some(d), ..Aggregation::bins(true, 24.0) });
    let view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: m.camera, sky: false };
    let said = |levels: bool| {
        let mut actual = m.clone();
        actual.layers[0].stroke_levels = levels;
        actual.layers[0] = streamed(&actual.layers[0], 1);
        crate::approximations::take();
        render(&mut actual, &view).unwrap();
        crate::approximations::take()
            .iter()
            .any(|n| n.loss == Some(rustgis_data::loss::LossCode::ApproximatedLevels) && n.contains("a point at a time"))
    };
    assert!(said(true), "levels on");
    assert!(!said(false), "levels off");
}

/// A source read a view at a time, with no chunks to stream: all its features each read.
struct Window {
    info: SourceInfo,
    ds: Dataset,
}

impl FeatureSource for Window {
    fn info(&self) -> &SourceInfo {
        &self.info
    }
    fn read(&self, _: &Request) -> rustgis_data::Result<Batch> {
        let n = self.ds.features.len() as u64;
        Ok(Batch { features: self.ds.features.iter().cloned().collect(), matched: n, complete: true, ..Default::default() })
    }
}

/// `layer` read from a [`Window`] source, as a GeoPackage or GeoJSON file read in place is.
fn windowed(layer: &Layer) -> Layer {
    let ds = layer.dataset.clone();
    let info = SourceInfo {
        name: ds.name.clone(),
        format: "test",
        geometry_type: ds.geometry_type,
        fields: ds.fields.clone(),
        extent: ds.extent(),
        count: Some(ds.features.len() as u64),
        crs: "EPSG:4326".into(),
        indexed: true,
        notes: Default::default(),
        zm_dropped: false,
        crs_block: None,
    };
    let mut l = layer.clone();
    l.dataset.features = ds.features.iter().take(1).cloned().collect::<Vec<_>>().into();
    l.source = Some(SourceLayer::from_path("test.gpkg", None, Box::new(Window { info, ds })));
    l
}

/// A layer read in place, set to merge its features, draws them apart and says so (#882 piece 8d):
/// streamed a chunk at a time, or read a view at a time.
#[test]
fn a_layer_read_in_place_draws_its_features_apart_saying_so() {
    for kind in ["streamed", "windowed"] {
        let mut m = super::merge_tests::parcels("a", "a", true);
        let layer = if kind == "streamed" { streamed(&m.layers[0], 1) } else { windowed(&m.layers[0]) };
        m.layers[0] = layer;
        let v = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 10.0), sky: false };
        settle(&mut m, &v);
        approximations::take();
        let r = render(&mut m, &v).unwrap();
        let edge = r.pixmap.pixels()[(100 * 200 + 100) as usize];
        assert!(edge.alpha() > 200 && edge.red() < 80, "{kind}: outlined apart: {edge:?}");
        let notes = approximations::take();
        assert!(
            notes
                .iter()
                .any(|n| n.loss == Some(rustgis_data::loss::LossCode::ApproximatedMergedFeatures) && n.text.contains("read in place")),
            "{kind}: {notes:?}"
        );
    }
}

/// A layer read in place, set to be filled outside its polygons, draws them as they are and says
/// so (#882 piece 8d): streamed a chunk at a time (each chunk drawn from a copy without its
/// source), or read a view at a time. Loaded, it says nothing.
#[test]
fn a_layer_read_in_place_draws_its_polygons_filled_saying_so() {
    for kind in ["streamed", "windowed", "loaded"] {
        let mut m = super::merge_tests::parcels("a", "a", false);
        m.layers[0].inverted = true;
        let layer = match kind {
            "streamed" => streamed(&m.layers[0], 1),
            "windowed" => windowed(&m.layers[0]),
            _ => m.layers[0].clone(),
        };
        m.layers[0] = layer;
        let v = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 10.0), sky: false };
        settle(&mut m, &v);
        approximations::take();
        render(&mut m, &v).unwrap();
        let notes = approximations::take();
        let said = notes
            .iter()
            .any(|n| n.loss == Some(rustgis_data::loss::LossCode::ApproximatedPolygonsInverted) && n.text.contains("read in place"));
        assert_eq!(said, kind != "loaded", "{kind}: {notes:?}");
    }
}

/// Shadow reach in `crates/render` uses the renderer's own visibility (`Beneath::of`), pixel pad
/// (`Pad::of`), directional margins and memory limit (`pad_fits`) (#4613).
#[test]
fn shadow_reach_matches_renderer_pad_visibility_and_memory() {
    use rustgis_map::effects::{DropShadow, OuterGlow};
    let map = Map::new("shadow reach");
    let flat = map.flat();
    let base_view =
        View { width: 800.0, height: 450.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 10.0), sky: false };
    let scale = map.ground_res_at(&base_view.camera) / rustgis_geom::PIXEL_M;
    let base_own = view_own(&map, &base_view).unwrap();

    // Transparent shadow and transparent glow (positive opacity, zero color alpha) have zero reach.
    let mut layer = Layer::new(1, Dataset::new("pts", GeometryType::Point, vec![]));
    layer.shadow = Some(DropShadow { dx: -40.0, dy: 0.0, blur: 10.0, color: Rgba::new(0, 0, 0, 0), opacity: 0.8 });
    layer.glow = Some(OuterGlow { spread: 10.0, blur: 10.0, color: Rgba::new(255, 255, 255, 0), opacity: 0.9 });
    assert!(shadow_pad_for(&layer, &base_view, scale).is_none());
    assert!(grown_for_shadow(&flat, Some(base_own), &base_view, scale, &layer, 0.0).is_none());

    // Small blur (blur=1 at ppp=1): renderer pads 5 px (blur_reach=4 + 1), glow (spread=1, blur=1) pads 7 px.
    layer.glow = None;
    layer.shadow = Some(DropShadow { dx: 0.0, dy: 0.0, blur: 1.0, color: Rgba::rgb(0, 0, 0), opacity: 0.5 });
    let blur_pad = shadow_pad_for(&layer, &base_view, scale);
    assert_eq!(blur_pad, shadow::Pad { left: 5, top: 5, right: 5, bottom: 5 });

    layer.shadow = None;
    layer.glow = Some(OuterGlow { spread: 1.0, blur: 1.0, color: Rgba::rgb(255, 255, 255), opacity: 0.9 });
    let glow_pad = shadow_pad_for(&layer, &base_view, scale);
    assert_eq!(glow_pad, shadow::Pad { left: 7, top: 7, right: 7, bottom: 7 });

    // Directional anisotropic reach on a 16:9 view: dx=-40 grows only max_x by 41 * map_per_px.
    layer.glow = None;
    layer.shadow = Some(DropShadow { dx: -40.0, dy: 0.0, blur: 0.0, color: Rgba::rgb(0, 0, 0), opacity: 0.5 });
    let (_, grown_own) = grown_for_shadow(&flat, Some(base_own), &base_view, scale, &layer, 0.0).expect("grown box");
    let grown_own = grown_own.expect("projected box");
    assert_eq!(grown_own.min_x, base_own.min_x);
    assert_eq!(grown_own.min_y, base_own.min_y);
    assert_eq!(grown_own.max_y, base_own.max_y);
    assert!((grown_own.max_x - base_own.max_x - 41.0 * 10.0).abs() < 1e-6);

    // Zero-size and non-finite views produce zero pad and no grown box.
    for bad in [
        View { width: 0.0, ..base_view },
        View { height: 0.0, ..base_view },
        View { pixels_per_point: 0.0, ..base_view },
        View { camera: Camera::new(Coord::new(0.0, 0.0), f64::NAN), ..base_view },
    ] {
        assert!(grown_for_shadow(&flat, Some(base_own), &bad, scale, &layer, 0.0).is_none());
    }

    // A pad exceeding the memory limit (such as a large reference-scale shadow) is skipped,
    // matching `draw_frame_attempt` which omits the shadow rather than reading an unbounded box.
    struct RestorePadLimit(Option<usize>);
    impl Drop for RestorePadLimit {
        fn drop(&mut self) {
            shadow::PAD_LIMIT.with(|c| c.set(self.0));
        }
    }
    let _guard = RestorePadLimit(shadow::PAD_LIMIT.with(|c| c.replace(Some(1_000))));
    assert!(shadow_pad_for(&layer, &base_view, scale).is_none());
    assert!(grown_for_shadow(&flat, Some(base_own), &base_view, scale, &layer, 0.0).is_none());
}

/// Recording windowed source in EPSG:4326 for shadow-reach sync tests (#4613).
struct RecordingWindow {
    info: SourceInfo,
    ds: Dataset,
    asked: std::sync::Arc<std::sync::Mutex<Vec<Option<Extent>>>>,
    done: std::sync::Arc<(std::sync::Mutex<usize>, std::sync::Condvar)>,
}

impl FeatureSource for RecordingWindow {
    fn info(&self) -> &SourceInfo {
        &self.info
    }
    fn read(&self, req: &Request) -> rustgis_data::Result<Batch> {
        self.asked.lock().unwrap().push(req.extent);
        let features: Vec<_> = self
            .ds
            .features
            .iter()
            .filter(|f| req.extent.is_none_or(|e| f.geometry.as_ref().is_some_and(|g| g.extent().intersects(&e))))
            .cloned()
            .collect();
        let n = features.len() as u64;
        let (lock, cv) = &*self.done;
        *lock.lock().unwrap() += 1;
        cv.notify_all();
        Ok(Batch { features, matched: n, complete: true, ..Default::default() })
    }
}

/// Builds a map with one streamed EPSG:4326 point layer backed by [`RecordingWindow`].
pub(super) fn recording_stream_map(
    points: &[(f64, f64)],
    shadow: Option<rustgis_map::effects::DropShadow>,
) -> (Map, std::sync::Arc<std::sync::Mutex<Vec<Option<Extent>>>>, std::sync::Arc<(std::sync::Mutex<usize>, std::sync::Condvar)>) {
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![]);
    for &(lon, lat) in points {
        ds.push(Some(Geometry::Point(Coord::new(lon, lat))), vec![]);
    }
    let info = SourceInfo {
        name: ds.name.clone(),
        format: "test",
        geometry_type: ds.geometry_type,
        fields: ds.fields.clone(),
        extent: Extent::new(-180.0, -85.0, 180.0, 85.0),
        count: Some(ds.features.len() as u64),
        crs: "EPSG:4326".into(),
        indexed: true,
        notes: Default::default(),
        zm_dropped: false,
        crs_block: None,
    };
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let done = std::sync::Arc::new((std::sync::Mutex::new(0usize), std::sync::Condvar::new()));
    let mut layer = Layer::new(1, Dataset::new("pts", GeometryType::Point, vec![]));
    layer.shadow = shadow;
    layer.source =
        Some(SourceLayer::from_path("pts.gpkg", None, Box::new(RecordingWindow { info, ds, asked: asked.clone(), done: done.clone() })));
    let mut map = Map::new("shadow pan");
    map.basemap = rustgis_map::Basemap::Blank;
    map.layers.push(layer);
    (map, asked, done)
}

/// On a Mercator map, expanding the view in projected coordinates before converting to
/// longitude/latitude keeps features whose upward shadows reach the view after a southward pan
/// (#4613), and `sync_view` triggers a new read only when a visible shadow reaches past the window.
#[test]
fn streamed_shadow_mercator_pan_reads_features_casting_onto_view() {
    use rustgis_geom::lonlat_to_merc;
    use rustgis_map::effects::DropShadow;
    let view_for_lats = |lat0: f64, lat1: f64| {
        let y0 = lonlat_to_merc(Coord::new(0.0, lat0)).y;
        let y1 = lonlat_to_merc(Coord::new(0.0, lat1)).y;
        let res = (y1 - y0) / 600.0;
        View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, (y0 + y1) / 2.0), res), sky: false }
    };
    let initial = view_for_lats(59.5, 74.9521387508);
    let panned = view_for_lats(50.0, 70.0);
    let visible_shadow = DropShadow { dx: 0.0, dy: -100.0, blur: 0.0, color: Rgba::rgb(0, 0, 0), opacity: 0.5 };
    let transparent_shadow = DropShadow { color: Rgba::new(0, 0, 0, 0), ..visible_shadow };

    let sync_and_wait =
        |map: &mut Map, view: &View, done: &std::sync::Arc<(std::sync::Mutex<usize>, std::sync::Condvar)>, expected_reads: usize| {
            sync_view(map, view);
            let (lock, cv) = &**done;
            let guard = lock.lock().unwrap();
            let (guard, _) = cv.wait_timeout_while(guard, std::time::Duration::from_secs(5), |n| *n < expected_reads).unwrap();
            assert!(*guard >= expected_reads, "expected at least {expected_reads} reads");
            drop(guard);
            for _ in 0..10_000 {
                if !sync_view(map, view) {
                    return;
                }
                std::thread::yield_now();
            }
            panic!("async sync_view read did not install");
        };

    // With a visible upward shadow: initial read at [59.5, 74.95], then pan to [50, 70].
    // The first window extends to ~46.16 deg (above lat 46, below naive lon/lat padding 46.63).
    // Expanding in Mercator before converting to lon/lat reaches ~45.3 deg, so sync_view must
    // read again and cover lat 46.
    let (mut map, asked, done) = recording_stream_map(&[(0.0, 46.0), (0.0, 65.0)], Some(visible_shadow));
    sync_and_wait(&mut map, &initial, &done, 1);
    assert_eq!(asked.lock().unwrap().len(), 1);
    let first_win = asked.lock().unwrap()[0].expect("first extent");
    assert!(first_win.min_y > 46.0 && first_win.min_y < 46.63, "first window bounds: {first_win:?}");
    assert_eq!(map.layers[0].dataset.features.len(), 1);

    sync_and_wait(&mut map, &panned, &done, 2);
    let second_win = asked.lock().unwrap()[1].expect("second extent");
    assert!(second_win.min_y <= 46.0, "second read must cover lat 46: {second_win:?}");
    assert_eq!(map.layers[0].dataset.features.len(), 2);

    // Without a shadow (or with a transparent shadow), a pan whose bare view fits inside the
    // cached window reuses it without issuing a second read.
    for effect in [None, Some(transparent_shadow)] {
        let (mut map, asked, done) = recording_stream_map(&[(0.0, 46.0), (0.0, 65.0)], effect);
        let wide = view_for_lats(56.0, 72.0);
        sync_and_wait(&mut map, &wide, &done, 1);
        assert_eq!(asked.lock().unwrap().len(), 1);
        assert!(!sync_view(&mut map, &panned), "unshadowed or transparent layer reuses window");
        assert_eq!(asked.lock().unwrap().len(), 1);
    }
}

/// `draw_frame_attempt` and `sync_tilted` both grow a shadowed streamed layer's read extent
/// past the bare view while leaving an unshadowed layer unchanged (#4613).
#[test]
fn streamed_shadow_reaches_render_and_sync_tilted() {
    use rustgis_map::effects::DropShadow;
    let shadow = DropShadow { dx: -80.0, dy: 0.0, blur: 0.0, color: Rgba::rgb(0, 0, 0), opacity: 0.5 };
    let flat_view =
        View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 1_000.0), sky: false };

    // render_with_backend (blocking) goes through draw_frame_attempt -> sync_view_sources.
    let (mut shadowed, asked_s, _) = recording_stream_map(&[(0.0, 0.0)], Some(shadow));
    let (mut plain, asked_p, _) = recording_stream_map(&[(0.0, 0.0)], None);
    assert!(render_with_backend(&mut shadowed, &flat_view, true, Backend::Cpu).is_some());
    assert!(render_with_backend(&mut plain, &flat_view, true, Backend::Cpu).is_some());
    let ext_s = asked_s.lock().unwrap()[0].expect("shadowed render extent");
    let ext_p = asked_p.lock().unwrap()[0].expect("plain render extent");
    assert!(ext_s.max_x > ext_p.max_x, "shadowed render must read farther east: {ext_s:?} vs {ext_p:?}");

    // sync_tilted (blocking) grows the extent for a shadowed streamed layer too.
    let tilted_view = View { camera: Camera { pitch: 40.0, ..flat_view.camera }, ..flat_view };
    let bands = tilted_view.camera.tilt_bands(tilted_view.width, tilted_view.height);
    let (mut shadowed_t, asked_st, _) = recording_stream_map(&[(0.0, 0.0)], Some(shadow));
    let (mut plain_t, asked_pt, _) = recording_stream_map(&[(0.0, 0.0)], None);
    sync_tilted(&mut shadowed_t, &tilted_view, &bands, true, &Env::default());
    sync_tilted(&mut plain_t, &tilted_view, &bands, true, &Env::default());
    let ext_st = asked_st.lock().unwrap()[0].expect("shadowed tilted extent");
    let ext_pt = asked_pt.lock().unwrap()[0].expect("plain tilted extent");
    assert!(ext_st.max_x > ext_pt.max_x, "shadowed tilted sync must read farther: {ext_st:?} vs {ext_pt:?}");
    assert_eq!(asked_st.lock().unwrap().len(), 1, "bands share one read for the same layer");
}

/// A streamed layer wholly transparent, unlabelled and unselected isn't read (a read of this one
/// fails), as a hidden one isn't; one whose file is gone fails as reading it would; shown, it is
/// read.
#[test]
fn a_streamed_layer_wholly_transparent_is_not_read() {
    struct Gone(Chunks);
    impl FeatureSource for Gone {
        fn info(&self) -> &SourceInfo {
            self.0.info()
        }
        fn read(&self, request: &Request) -> rustgis_data::Result<Batch> {
            self.0.read(request)
        }
        fn streams_chunks(&self) -> bool {
            true
        }
        fn same_as_opened(&self) -> rustgis_data::Result<bool> {
            Err(rustgis_data::DataError::Format("the file is gone".into()))
        }
    }
    let mut ds = Dataset::new("points", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    let mut map = Map::new("transparent");
    map.add_dataset(ds.clone());
    map.layers[0] = streamed(&map.layers[0], 0);
    map.layers[0].transparency = 100.0;
    let view = View { width: 320.0, height: 240.0, pixels_per_point: 1.0, camera: map.camera, sky: false };
    let tilted = View { camera: Camera { pitch: 60.0, ..map.camera }, ..view };
    // Shown, its points would stand up tilted, from a read of all its rows (`needs_tilted_snapshot`).
    let complete = std::iter::once(map.layers[0].id).collect();
    let tilted_scale = map.ground_res_at(&tilted.camera) / rustgis_geom::PIXEL_M;
    map.layers[0].transparency = 50.0;
    assert!(needs_tilted_snapshot(&map, &map.layers[0], &complete, tilted_scale));
    map.layers[0].transparency = 100.0;
    for backend in [Backend::Cpu, Backend::Gpu] {
        assert!(render_with_backend(&mut map, &view, true, backend).is_some(), "{backend:?}");
        assert!(map.layers[0].source.as_ref().unwrap().error.is_none(), "{backend:?}");
    }
    assert!(render(&mut map, &tilted).is_some(), "tilted view skips snapshot traversal");
    assert!(map.layers[0].source.as_ref().unwrap().error.is_none(), "tilted view leaves no error");
    map.layers[0].transparency = 50.0;
    assert!(render(&mut map, &view).is_none(), "shown, it is read");
    let info = map.layers[0].source.as_ref().unwrap().info().unwrap().clone();
    map.layers[0].source = Some(SourceLayer::from_path("gone.shp", None, Box::new(Gone(Chunks { info, ds, size: 1 }))));
    map.layers[0].transparency = 100.0;
    assert!(render(&mut map, &view).is_none());
    assert!(map.layers[0].source.as_ref().unwrap().error.as_ref().unwrap().contains("gone"));
    map.layers[0].source.as_mut().unwrap().error = None;
    assert!(render(&mut map, &tilted).is_none(), "tilted too");
    assert!(map.layers[0].source.as_ref().unwrap().error.as_ref().unwrap().contains("gone"), "tilted too");
}
