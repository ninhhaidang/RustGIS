//! A layer wholly transparent, by its own transparency or a group's, costs next to nothing to
//! draw: its pixels, fills and strokes aren't drawn, while its labels and its selection's
//! highlight still are.

use super::*;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
use rustgis_data::{Dataset, Field, FieldType, Value};

/// A raster "dem" of a hill under a square "square" labelled "Square" (labels off), and a view of
/// both.
fn hill_and_square() -> (Map, View, u32, u32) {
    let mut m = Map::new("Map");
    m.basemap = rustgis_map::Basemap::Blank;
    m.graticule = false;
    let n = 32usize;
    let heights: Vec<f32> = (0..n * n).map(|i| ((i % n) + (i / n)) as f32).collect();
    let gt = GeoTransform { origin_x: -1.0, origin_y: 1.0, pixel_width: 2.0 / n as f64, pixel_height: -2.0 / n as f64 };
    let dem = Raster::new("dem", n as u32, n as u32, vec![heights], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let raster = m.add_raster("dem", rustgis_map::RasterLayer::from_path(dem, "dem.tif"));
    let mut d = Dataset::new("square", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    let ring = vec![Coord::new(-0.5, -0.5), Coord::new(0.5, -0.5), Coord::new(0.5, 0.5), Coord::new(-0.5, 0.5), Coord::new(-0.5, -0.5)];
    d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Text("Square".into())]);
    let square = m.add_dataset(d);
    if let Some(l) = m.layer_mut(square) {
        l.labels.default.field = "name".into();
        l.labels.enabled = false;
    }
    let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 1200.0, bearing: 0.0, pitch: 0.0 };
    (m, View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false }, raster, square)
}

/// Makes layer `id` `transparency` percent see-through, by its own transparency or, `grouped`, a
/// group's of its own.
fn see_through(m: &mut Map, id: u32, transparency: f32, grouped: bool) {
    m.groups.clear();
    if grouped {
        let mut g = rustgis_map::LayerGroup::new("g");
        g.children = vec![id];
        g.transparency = transparency;
        m.groups.push(g);
    }
    if let Some(l) = m.layer_mut(id) {
        l.transparency = if grouped { 0.0 } else { transparency };
    }
}

/// The layers whose own drawing ran in `f`, and what `f` gave.
fn drawing<T>(f: impl FnOnce() -> T) -> (T, Vec<String>) {
    OWN_DRAWING.with_borrow_mut(Vec::clear);
    let out = f();
    (out, OWN_DRAWING.take())
}

/// The map's frame drawn from nothing, not from frames kept (`frame_cache`, whose own tests hold
/// a kept frame to one drawn from nothing).
fn pixels(m: &mut Map, v: &View) -> Vec<u8> {
    frame_cache::release();
    render(m, v).unwrap().pixmap.data().to_vec()
}

fn exported(m: &mut Map, v: &View) -> Vec<u8> {
    render_complete(m, v).unwrap().pixmap.data().to_vec()
}

#[test]
fn a_layer_wholly_transparent_draws_as_a_hidden_one_without_drawing() {
    for target in ["dem", "square"] {
        for grouped in [false, true] {
            let (mut m, view, raster, square) = hill_and_square();
            let id = if target == "dem" { raster } else { square };
            let case = format!("{target}, grouped {grouped}");
            m.layer_mut(id).unwrap().visible = false;
            let (hidden, hidden_export) = (pixels(&mut m, &view), exported(&mut m, &view));
            m.layer_mut(id).unwrap().visible = true;
            see_through(&mut m, id, 100.0, grouped);
            let (frame, drew) = drawing(|| pixels(&mut m, &view));
            assert!(frame == hidden, "{case}: the map shows what it does with the layer hidden");
            assert!(!drew.iter().any(|d| d == target), "{case}: not drawn on the map, {drew:?}");
            let (export, drew) = drawing(|| exported(&mut m, &view));
            assert!(export == hidden_export, "{case}: the export too");
            assert!(!drew.iter().any(|d| d == target), "{case}: not drawn for the export, {drew:?}");
            let (_, drew) = drawing(|| render_backend(&mut m, &view, Backend::Gpu));
            assert!(!drew.iter().any(|d| d == target), "{case}: nor in a GPU scene, {drew:?}");
            // Any opacity above none is drawn, the least too.
            for transparency in [50.0, 99.99] {
                see_through(&mut m, id, transparency, grouped);
                let (frame, drew) = drawing(|| pixels(&mut m, &view));
                assert!(drew.iter().any(|d| d == target), "{case} at {transparency}%: drawn, {drew:?}");
                if transparency == 50.0 {
                    assert!(frame != hidden, "{case} at 50%: shown");
                }
                let (_, drew) = drawing(|| render_backend(&mut m, &view, Backend::Gpu));
                assert!(drew.iter().any(|d| d == target), "{case} at {transparency}%: drawn in a GPU scene, {drew:?}");
            }
        }
    }
}

/// Its labels and its selection's highlight take no transparency: they show as before, the layer's
/// fill and outline still not drawn.
#[test]
fn a_layer_wholly_transparent_keeps_its_labels_and_highlight() {
    let (mut m, view, _, square) = hill_and_square();
    if let Some(l) = m.layer_mut(square) {
        l.labels.enabled = true;
        l.labels.obstacle_weight = 0;
    }
    let texts = |r: &Rendered| r.labels.iter().map(|l| (l.text.clone(), l.x.to_bits(), l.y.to_bits())).collect::<Vec<_>>();
    see_through(&mut m, square, 50.0, false);
    let half = texts(&render(&mut m, &view).unwrap());
    assert!(half.iter().any(|(t, ..)| t == "Square"), "{half:?}");
    for grouped in [false, true] {
        see_through(&mut m, square, 100.0, grouped);
        let (r, drew) = drawing(|| render(&mut m, &view).unwrap());
        assert_eq!(texts(&r), half, "grouped {grouped}: its label where it was");
        assert!(!drew.iter().any(|d| d == "square"), "grouped {grouped}: {drew:?}");
        let (r, _) = drawing(|| render_complete(&mut m, &view).unwrap());
        assert_eq!(texts(&r), half, "grouped {grouped}: and in an export");
    }
    // Selected, its highlight shows. (Its features are drawn then, unseen, for what the highlight
    // says of a selected line's marks.)
    if let Some(l) = m.layer_mut(square) {
        l.labels.enabled = false;
    }
    let unselected = pixels(&mut m, &view);
    m.layer_mut(square).unwrap().selection = vec![0];
    assert!(pixels(&mut m, &view) != unselected, "the highlight shows");
}

/// A Shaded Relief layer wholly transparent starts no light work, on the map or for an export,
/// nor is it waited for; shown again, it is.
#[test]
fn a_relief_wholly_transparent_starts_no_cast_shadows() {
    let (mut m, view, raster, _) = hill_and_square();
    m.layer_mut(raster).unwrap().raster.as_mut().unwrap().style.renderer = rustgis_map::RasterRenderer::ShadedRelief {
        band: 0,
        ramp: None,
        azimuth: 200.0,
        altitude: 5.0,
        z_factor: 1.0,
        shadow: 1.0,
        sky: 0.5,
        texture: 0.5,
        fill: 0.0,
        rock: None,
        ambient: None,
        balanced: false,
        shadow_softness: None,
        aerial: 0.0,
        terrain_type: 0.0,
        flats: None,
        generalize: 0.0,
        sun_color: None,
        shadow_color: None,
        adapt: 0.0,
        z_adjust: None,
        tones: None,
        rock_hachures: None,
        stops: None,
    };
    let jobs = |m: &Map| m.layer(raster).and_then(|l| l.raster.as_ref()).map_or(0, rustgis_map::raster::RasterLayer::cast_shadow_jobs);
    for grouped in [false, true] {
        see_through(&mut m, raster, 100.0, grouped);
        render(&mut m, &view).unwrap();
        render_complete(&mut m, &view).unwrap();
        assert_eq!(jobs(&m), 0, "grouped {grouped}: no light work was started");
    }
    see_through(&mut m, raster, 50.0, true);
    render_complete(&mut m, &view).unwrap();
    assert!(jobs(&m) > 0, "shown, its light is worked out");
}

/// A raster read in place from the web, wholly transparent, asks for none of its file, on the map
/// or for an export; shown, it does.
#[test]
fn a_web_raster_wholly_transparent_is_not_fetched() {
    use rustgis_tiles::cache;
    let address = "https://tiles.test/e6/transparent-raster.tif";
    let fetch = crate::tiles::tests::hold_fetch(&format!("{address}{}0-65535", cache::RANGE));
    let mut overview = Raster::new(
        "web",
        4,
        4,
        vec![(0..16).map(|v| v as f32).collect()],
        GeoTransform { origin_x: -180.0, origin_y: 80.0, pixel_width: 90.0, pixel_height: -40.0 },
        Crs::LonLat,
        None,
        ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    overview.overview = Some((4096, 4096));
    let mut m = Map::new("Map");
    m.basemap = rustgis_map::Basemap::Blank;
    let id = m.add_raster("web", rustgis_map::RasterLayer::in_place(overview, address));
    let view =
        View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 100_000.0), sky: false };
    for grouped in [false, true] {
        see_through(&mut m, id, 100.0, grouped);
        render(&mut m, &view).unwrap();
        render_complete(&mut m, &view).unwrap();
        assert!(fetch.try_recv().is_err(), "grouped {grouped}: nothing asked for");
    }
    see_through(&mut m, id, 50.0, false);
    render(&mut m, &view).unwrap();
    // test-wait: the shown raster's header is asked for off the frame.
    let done = fetch.recv_timeout(std::time::Duration::from_secs(5)).expect("shown, its header is asked for");
    done(Err("test fetch released".into()));
}

/// A transparent, unselected labelled layer with merged or inverted polygons emits no
/// approximation notices for the skipped drawing, while a visible one does.
#[test]
fn a_transparent_labelled_layer_emits_no_merge_or_invert_notices() {
    let (mut m, view, _, square) = hill_and_square();
    m.projection = rustgis_map::Projection::Globe;
    if let Some(l) = m.layer_mut(square) {
        l.labels.enabled = true;
        l.merged = true;
        l.inverted = true;
    }
    see_through(&mut m, square, 100.0, false);
    approximations::take();
    render(&mut m, &view).unwrap();
    let silent = approximations::take();
    assert!(silent.is_empty(), "transparent labelled layer should emit no merge/invert notices: {silent:?}");

    see_through(&mut m, square, 50.0, false);
    approximations::take();
    render(&mut m, &view).unwrap();
    let shown = approximations::take();
    assert!(!shown.is_empty(), "visible layer emits merge/invert notices on the globe");
}

/// A wholly transparent Shaded Relief in a tilted, glinting view draws the same frame as a hidden
/// one, without lending its sun direction to the water glint.
#[test]
fn a_transparent_relief_in_a_glinting_view_matches_hidden() {
    let (mut m, _, raster, square) = hill_and_square();
    m.layer_mut(raster).unwrap().raster.as_mut().unwrap().style.renderer = rustgis_map::RasterRenderer::ShadedRelief {
        band: 0,
        ramp: None,
        azimuth: 0.0,
        altitude: 25.0,
        z_factor: 1.0,
        shadow: 0.0,
        sky: 0.0,
        texture: 0.0,
        fill: 0.0,
        rock: None,
        ambient: None,
        balanced: false,
        shadow_softness: None,
        aerial: 0.0,
        terrain_type: 0.0,
        flats: None,
        generalize: 0.0,
        sun_color: None,
        shadow_color: None,
        adapt: 0.0,
        z_adjust: None,
        tones: None,
        rock_hachures: None,
        stops: None,
    };
    m.view.terrain = Some(rustgis_map::view::Terrain {
        source: rustgis_map::view::TerrainSource::Layer("dem".into()),
        exaggeration: 1.0,
        water: Some(rustgis_map::view::TerrainWater { layer: "square".into(), level: None, glint: 1.0, shore: 0.0 }),
        block: None,
    });
    let view = View {
        width: 200.0,
        height: 200.0,
        pixels_per_point: 1.0,
        camera: Camera { center: lonlat_to_merc(Coord::new(0.0, -0.2)), res: 1200.0, bearing: 0.0, pitch: 65.0 },
        sky: false,
    };
    m.layer_mut(square).unwrap().visible = true;
    m.layer_mut(raster).unwrap().visible = false;
    let hidden = exported(&mut m, &view);
    m.layer_mut(raster).unwrap().visible = true;
    assert!(exported(&mut m, &view) != hidden, "visible relief changes the glinting view");
    for grouped in [false, true] {
        see_through(&mut m, raster, 100.0, grouped);
        assert!(exported(&mut m, &view) == hidden, "grouped {grouped}: transparent relief matches hidden in glinting view");
    }
}

/// What a GPU scene of `m` in `v` draws, command by command, and its labels; `None` when the view
/// goes to the CPU.
fn gpu_scene_of(m: &mut Map, v: &View) -> Option<(Vec<Vec<u8>>, Vec<PlacedLabel>)> {
    use gpu_scene::DrawCmd;
    frame_cache::release();
    let Some(RenderOutput::Gpu(scene)) = render_backend(m, v, Backend::Gpu) else { return None };
    let cmds = scene
        .cmds
        .iter()
        .map(|c| match c {
            DrawCmd::Image { pixmap, opacity } => [pixmap.data(), &opacity.to_bits().to_le_bytes()].concat(),
            DrawCmd::Mesh { vertices, indices, .. } => {
                [bytemuck::cast_slice::<_, u8>(vertices.as_slice()), bytemuck::cast_slice(indices.as_slice())].concat()
            }
            DrawCmd::Points { instances, .. } => bytemuck::cast_slice::<_, u8>(instances.as_slice()).to_vec(),
            DrawCmd::Extrusion { vertices, indices, .. } => {
                [bytemuck::cast_slice::<_, u8>(vertices.as_slice()), bytemuck::cast_slice(indices.as_slice())].concat()
            }
            _ => b"tiles".to_vec(),
        })
        .collect();
    Some((cmds, scene.labels))
}

/// A turned or tilted view with a layer wholly transparent, by its own transparency or a group's,
/// stays on the GPU as with the layer hidden, and draws the same scene; labelled, its labels are
/// drawn as when it is shown. Partly transparent, it still goes to the CPU.
#[test]
fn a_layer_wholly_transparent_keeps_a_turned_view_on_the_gpu() {
    let tilted = |v: View| View { camera: Camera { pitch: 60.0, ..v.camera }, ..v };
    let turned = |v: View| View { camera: Camera { bearing: 30.0, ..v.camera }, ..v };
    for target in ["dem", "square"] {
        for grouped in [false, true] {
            for (how, turn) in [("tilted", tilted as fn(View) -> View), ("turned", turned)] {
                let (mut m, view, raster, square) = hill_and_square();
                let view = turn(view);
                let case = format!("{target}, grouped {grouped}, {how}");
                // The raster stays on the CPU when shown: hidden under the square's own case.
                let id = if target == "dem" {
                    raster
                } else {
                    m.layer_mut(raster).unwrap().visible = false;
                    square
                };
                m.layer_mut(id).unwrap().visible = false;
                let hidden = gpu_scene_of(&mut m, &view).unwrap_or_else(|| panic!("{case}: hidden, on the GPU"));
                m.layer_mut(id).unwrap().visible = true;
                see_through(&mut m, id, 100.0, grouped);
                assert!(gpu_may_turn(&m, &view), "{case}");
                let transparent = gpu_scene_of(&mut m, &view).unwrap_or_else(|| panic!("{case}: on the GPU"));
                assert!(transparent == hidden, "{case}: the scene drawn with it hidden");
                see_through(&mut m, id, 50.0, grouped);
                assert!(!gpu_may_turn(&m, &view), "{case}: partly transparent, on the CPU");
            }
        }
    }
    // Labelled, it is drawn on the GPU for its labels, which stand where they do shown.
    for (how, turn) in [("tilted", tilted as fn(View) -> View), ("turned", turned)] {
        let (mut m, view, raster, square) = hill_and_square();
        let view = turn(view);
        m.layer_mut(raster).unwrap().visible = false;
        if let Some(l) = m.layer_mut(square) {
            l.labels.enabled = true;
            l.labels.obstacle_weight = 0;
            l.visible = false;
        }
        let (hidden, _) = gpu_scene_of(&mut m, &view).unwrap_or_else(|| panic!("{how}: hidden"));
        m.layer_mut(square).unwrap().visible = true;
        let (_, shown) = gpu_scene_of(&mut m, &view).unwrap_or_else(|| panic!("{how}: shown"));
        assert!(shown.iter().any(|l| l.text == "Square"), "{how}: {shown:?}");
        for grouped in [false, true] {
            see_through(&mut m, square, 100.0, grouped);
            let (cmds, labels) = gpu_scene_of(&mut m, &view).unwrap_or_else(|| panic!("{how}, grouped {grouped}: on the GPU"));
            assert!(cmds == hidden, "{how}, grouped {grouped}: nothing of its own drawn");
            assert_eq!(labels, shown, "{how}, grouped {grouped}: its labels as shown");
        }
        // Selected, its highlight is drawn: on the CPU, as before.
        m.layer_mut(square).unwrap().selection = vec![0];
        assert!(!gpu_may_turn(&m, &view), "{how}: selected");
    }
}
