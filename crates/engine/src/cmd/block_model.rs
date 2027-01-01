//! A block diagram as a 3D model (#2319): `map.exportBlock` writes the ground of a map's block
//! (#1914) as the settled view lays it out (#2017, #2084), with the map drawn top down over the
//! block's box as its texture, the walls along the box's sides down to the base, the base, and the
//! view's camera and light, as binary glTF (`.glb`) or glTF with its buffer embedded (`.gltf`), for
//! Blender, a web viewer or a slicer.

use base64::Engine as _;
use rustgis_geom::Coord;
use rustgis_render::terrain::{self, Ground};
use serde_json::{Value, json};

use super::{f, ps};
use crate::Session;
use crate::notice_text::NoticeText;

/// The texture's pixels on the block's longer side when none is given, and the range allowed.
const TEXTURE: f64 = 4096.0;
const TEXTURE_RANGE: (f64, f64) = (256.0, rustgis_render::MAX_SIDE as f64);

/// How long elevation tiles are waited for before the model is written with what has come.
const TILE_WAIT: web_time::Duration = web_time::Duration::from_secs(60);

/// A mesh of the model: positions, normals, texture coordinates (the ground's), triangles.
#[derive(Default)]
struct Mesh {
    pos: Vec<[f32; 3]>,
    normal: Vec<[f32; 3]>,
    uv: Vec<[f32; 2]>,
    tris: Vec<u32>,
}

impl Mesh {
    /// The triangle `a`, `b`, `c` (indices of positions already pushed), wound to face along `n`.
    fn tri_facing(&mut self, [a, b, c]: [u32; 3], n: [f32; 3]) {
        let p = |i: u32| self.pos[i as usize];
        let (pa, pb, pc) = (p(a), p(b), p(c));
        let (u, v) = (sub(pb, pa), sub(pc, pa));
        let cross = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        let facing = cross[0] * n[0] + cross[1] * n[1] + cross[2] * n[2] >= 0.0;
        self.tris.extend(if facing { [a, b, c] } else { [a, c, b] });
    }

    /// A quad of four new positions, all with normal `n`, wound to face along it, with texture
    /// coordinates `uv` when it has some.
    fn quad(&mut self, corners: [[f32; 3]; 4], n: [f32; 3], uv: Option<[[f32; 2]; 4]>) {
        let i = self.pos.len() as u32;
        self.pos.extend(corners);
        self.normal.extend([n; 4]);
        self.uv.extend(uv.into_iter().flatten());
        self.tri_facing([i, i + 1, i + 2], n);
        self.tri_facing([i, i + 2, i + 3], n);
    }

    /// `others` added to this mesh, their triangles re-indexed.
    fn join(mut self, others: impl IntoIterator<Item = Mesh>) -> Mesh {
        for m in others {
            let at = self.pos.len() as u32;
            self.pos.extend(m.pos);
            self.normal.extend(m.normal);
            self.uv.extend(m.uv);
            self.tris.extend(m.tris.iter().map(|t| t + at));
        }
        self
    }
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// The layers and tile layers `"layers"` names, which the ground's texture draws in place of the
/// visible ones.
struct Listed {
    layers: Vec<u32>,
    /// Places among the map's tile layers.
    tiles: Vec<usize>,
    /// Names that are no layer's now: a script may yet add it before its export.
    missing: Vec<String>,
}

impl Listed {
    /// The layers `p` lists, `None` when it lists none (the visible ones are drawn). A name is a
    /// layer's (or its id), else a tile layer's.
    fn of(map: &rustgis_map::Map, p: &Value) -> Result<Option<Listed>, String> {
        let Some(list) = p.get("layers").filter(|v| !v.is_null()) else { return Ok(None) };
        let bad = "layers is a list of layer names or ids, or of tile layers' names";
        let list = list.as_array().ok_or(bad)?;
        if list.len() > super::layer::MAX_LAYER_LIST {
            return Err(format!("at most {} layers at a time", super::layer::MAX_LAYER_LIST));
        }
        let mut listed = Listed { layers: Vec::new(), tiles: Vec::new(), missing: Vec::new() };
        for v in list {
            match super::given_layer(map, &json!({"layer": v}), "layer").ok_or(bad)? {
                Ok(l) => listed.layers.push(l.id),
                Err(e) => {
                    let name = v.as_str().ok_or(e)?;
                    match map.tiles.iter().position(|t| t.name.eq_ignore_ascii_case(name)) {
                        Some(tile) => listed.tiles.push(tile),
                        None => listed.missing.push(name.to_string()),
                    }
                }
            }
        }
        Ok(Some(listed))
    }

    /// Shows these layers of `map`, hidden or not and whatever their groups, and no others.
    fn show(&self, map: &mut rustgis_map::Map) {
        let groups: std::collections::HashSet<u32> = self.layers.iter().flat_map(|l| map.groups_of(*l)).map(|g| g.id).collect();
        for l in &mut map.layers {
            l.visible = self.layers.contains(&l.id);
        }
        for g in map.groups.iter_mut().filter(|g| groups.contains(&g.id)) {
            g.visible = true;
        }
        for (i, t) in map.tiles.iter_mut().enumerate() {
            t.visible = self.tiles.contains(&i);
        }
    }

    /// The names of these layers that `map`, showing them, didn't draw in a view of `camera` just
    /// rendered: wholly transparent, outside their scale or zoom range, with a source that can't be
    /// read and nothing of it held, or a tile layer off its date or whose archive can't be read.
    /// Tiles that couldn't be read are the render's to say.
    fn undrawn(&self, map: &rustgis_map::Map, camera: &rustgis_map::Camera) -> Vec<String> {
        use rustgis_render::rustgis_tiles::template::{style_zoom, zoom_for};
        let scale = map.ground_res_at(camera) / rustgis_geom::PIXEL_M;
        // As the tile layers choose their zoom: from their coarsest on, the layer's own or its
        // source's as the render read it (a style's layers each have theirs, not judged here).
        let too_far = |t: &rustgis_map::TileLayer| {
            let range = if super::tiles::takes_zoom_range(t) {
                Some((t.min_zoom, t.max_zoom, (t.kind != rustgis_map::TileKind::Vector).then_some(t.tile_size)))
            } else {
                rustgis_render::tile_source_range(t)
            };
            range.is_some_and(|(min, max, size)| {
                let z = size.map_or(style_zoom(camera.res).floor() as u8, |size| zoom_for(camera.res, size, max));
                z < min || style_zoom(camera.res) + 0.5 < f32::from(min)
            })
        };
        let left_out = |t: &rustgis_map::TileLayer| !t.draws() || t.opacity <= 0.0 || too_far(t);
        // A wholly transparent layer still draws its labels and its selection.
        let unseen = |l: &rustgis_map::Layer| map.layer_opacity(l) <= 0.0 && !l.labels.enabled && l.selection.is_empty();
        // A failed read leaves the rows read before it, which are drawn.
        let unread = |l: &rustgis_map::Layer| {
            crate::attention::has_source_error(l)
                && l.dataset.features.is_empty()
                && l.source.as_ref().is_none_or(|s| s.chunk_source().is_none())
        };
        let layers = map
            .layers
            .iter()
            .filter(|l| self.layers.contains(&l.id) && (!map.draws_at(l, scale) || unseen(l) || unread(l)))
            .map(|l| l.name.clone());
        let tiles = map.tiles.iter().enumerate().filter(|(i, t)| self.tiles.contains(i) && left_out(t));
        layers.chain(tiles.map(|(_, t)| t.name.clone())).collect()
    }
}

/// What `map.exportBlock` reads: the map as its texture draws it, so a hidden tile layer that
/// `"layers"` shows counts among the sources.
pub(crate) fn inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let Some(listed) = Listed::of(input.map(), p)? else { return Ok(super::tiles::render_inputs(input.map())) };
    let mut map = input.map().clone();
    listed.show(&mut map);
    let mut inputs = super::tiles::render_inputs(&map);
    inputs.future_layers = listed.missing;
    Ok(inputs)
}

/// The view's camera and light as the model holds them, and the document's `extras`.
struct Scene {
    camera: Value,
    /// The nodes placing the camera and the light.
    nodes: [Value; 2],
    extras: Value,
}

/// The azimuth and altitude (degrees) of the light of `map`'s view over the ground at `at`: the sun
/// at the view's time when it has one, else the terrain's ([`terrain::relief_sun`]); and whether
/// the view's sun is below the horizon, where it lights nothing, so the terrain's stands in for it.
fn light(map: &rustgis_map::Map, camera: &rustgis_map::Camera, at: Coord) -> ((f64, f64), bool) {
    let sun = map.view.effects.sun_time.map(|t| rustgis_render::post::sun_position(rustgis_geom::merc_to_lonlat(at), t));
    match sun {
        Some(sun) if sun.1 > 0.0 => (sun, false),
        _ => (terrain::relief_sun(map, camera), sun.is_some()),
    }
}

/// `map.exportBlock`'s reading of the session (the path, the texture's size, a copy of the map
/// with its block), and the work that writes the model: on a thread of its own from the app, with
/// progress and Cancel, since it waits for elevation
/// tiles and draws a texture of up to 8192 pixels a side.
pub(crate) fn export_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    // Refused where files are downloaded: the web app doesn't wait for elevation tiles ([`read_ground`]).
    if s.downloads_files() {
        return Err("the web app can't export a block; open the project in the desktop app and export it there".into());
    }
    let path = ps(p, "path").ok_or("path is required (a .glb, or a .gltf with everything embedded)")?.to_string();
    let lower = path.to_ascii_lowercase();
    let glb = lower.ends_with(".glb");
    if !glb && !lower.ends_with(".gltf") {
        return Err("path must end in .glb (binary glTF) or .gltf".into());
    }
    let texture = match p.get("texture") {
        None | Some(Value::Null) => TEXTURE,
        Some(_) => f(p, "texture")
            .filter(|t| (TEXTURE_RANGE.0..=TEXTURE_RANGE.1).contains(t))
            .ok_or(format!("texture is pixels on the block's longer side, {} to {}", TEXTURE_RANGE.0, TEXTURE_RANGE.1))?,
    };
    let (mut map, view_size) = (s.map().detached(), s.view_size);
    let listed = Listed::of(&map, p)?;
    if let Some(name) = listed.as_ref().and_then(|l| l.missing.first()) {
        return Err(rustgis_data::error::ErrorCode::LayerNotFound.message(format!("no layer named '{name}'")));
    }
    let Some(t) = map.view.terrain.as_ref() else {
        return Err("the map has no terrain: set one with map.terrain, with a \"block\"".into());
    };
    let Some(b) = t.block.as_ref() else {
        return Err("the map's terrain has no block diagram: set one with map.terrain's \"block\"".into());
    };
    let round = !b.shape.is_box();
    let (cut, kind) = if matches!(b.shape, rustgis_map::view::BlockShape::Polygon { .. }) {
        ("cut to polygons", "blocks cut to polygons")
    } else {
        ("round", "round blocks")
    };
    // What the heights are stretched by, which the model's `extras` say.
    let exaggeration = rustgis_map::view::drawn_exaggeration(t.exaggeration);
    Ok(Box::new(move || {
        let mut notes = Vec::new();
        let mut draw_notes = Vec::new();
        // What is said once the file is written, each with its loss code, as text a translated
        // interface can show in its language.
        let mut said: Vec<(Option<rustgis_data::loss::LossCode>, NoticeText)> = Vec::new();
        let written = (|| {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            if round {
                as_box(&mut map)?;
            }
            let (ground, block, model) = read_ground(&map, texture)?;
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let terrain::Block { x0, y0, x1, y1, .. } = block;
            // The map drawn top down over the box without the terrain (its light, water glint and
            // walls are the 3D viewer's to draw) nor the effects that belong to a view (weather,
            // the sun's light, camera effects): its layers and labels, no scale bar or credits.
            let (bw, bh) = (x1 - x0, y1 - y0);
            let res = bw.max(bh) / texture.round();
            let (tw, th) = ((bw / res).round().max(1.0), (bh / res).round().max(1.0));
            let k = ground.per_unit(Coord::new((x0 + x1) / 2.0, (y0 + y1) / 2.0));
            // The walls a polygon layer colours (#1914), each side a picture of its classes and
            // patterns at the ground texture's pixel size; plain walls keep their colour.
            let mut flat = rustgis_render::flat_walls(&map, &ground, &block, res, k, model.tops);
            let Model { ground: ground_mesh, walls, base, grid: (nx, ny), missing, pending, .. } = model;
            let no_limit = rustgis_data::capped::Limit::none();
            // The pictures are let go once encoded, before the ground's texture is drawn.
            let (walls, sides) = match flat.pictures.take() {
                Some(pictures) => {
                    let pngs = pictures.iter().map(|p| rustgis_render::png::within(p, &no_limit)).collect::<Result<Vec<_>, _>>()?;
                    (walls.into(), pngs)
                }
                None => {
                    let [first, rest @ ..] = walls;
                    let mut plain = first.join(rest);
                    plain.uv.clear();
                    (vec![plain], Vec::new())
                }
            };
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            // The view's camera and light, read before the map is changed for the texture. The camera
            // turns about the view's centre at height 0, as the view's own does, so the model is
            // framed as the map is. As drawn: a camera set from outside a command may not be clamped.
            let centre = Coord::new((x0 + x1) / 2.0, (y0 + y1) / 2.0);
            let mut eye = map.camera;
            eye.clamp();
            let aim = [(eye.center.x - x0) * k, 0.0, -(eye.center.y - y0) * k];
            let (camera, eye_node) = super::sharing::viewpoint(&eye, view_size, eye.res * k, aim);
            let ((azimuth, altitude), night) = light(&map, &eye, centre);
            let light_node = json!({
                "name": "Sun",
                "rotation": super::sharing::looking((azimuth + 180.0).to_radians(), (90.0 - altitude).to_radians()),
                "extensions": {"KHR_lights_punctual": {"light": 0}},
            });
            map.view.terrain = None;
            let fx = &mut map.view.effects;
            (fx.weather, fx.sun_time, fx.vignette, fx.tilt_shift, fx.grain) = (rustgis_map::view::Weather::None, None, false, false, false);
            let above = rustgis_map::Camera::new(centre, res);
            if let Some(listed) = &listed {
                listed.show(&mut map);
            }
            let view = rustgis_render::View { width: tw, height: th, pixels_per_point: 1.0, camera: above, sky: false };
            let placed = rustgis_render::render_placed(&mut map, &view)?;
            if let Some(listed) = &listed {
                let undrawn = listed.undrawn(&map, &above);
                if !undrawn.is_empty() {
                    said.push((
                        Some(rustgis_data::loss::LossCode::DroppedLayer),
                        NoticeText::format(
                            "{path}: {count} of the layers listed aren't in the texture (wholly transparent, outside their scale or zoom range at its size, off their date, or their data can't be read): {layers}",
                            [
                                ("path", path.clone().into()),
                                ("count", undrawn.len().to_string().into()),
                                ("layers", crate::names_said(&undrawn).into()),
                            ],
                        ),
                    ));
                }
            }
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let png = rustgis_render::png::within(&placed.pixmap, &no_limit)?;
            let sw = rustgis_geom::merc_to_lonlat(Coord::new(x0, y0));
            let extras = json!({
                "origin": [sw.x, sw.y],
                "units": "metres east (x), up (y) and south (z) of the block's south-west corner (longitude, latitude); heights above sea level, exaggerated",
                "exaggeration": exaggeration,
                "metresPerMercatorUnit": k,
                "credits": placed.credits,
            });
            let scene = Scene { camera, nodes: [eye_node, light_node], extras };
            let bytes = gltf([&ground_mesh, &base], &walls, &png, &sides, block.walls, glb, scene)?;
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            rustgis_data::io::write_atomic(std::path::Path::new(&path), &bytes).map_err(|e| super::exports::io_error(&e, &path))?;
            let warn = rustgis_data::diagnostics::Severity::Warning;
            for (part, gaps) in [("the texture", placed.gaps), ("the walls' texture", flat.gaps)] {
                let target = format!("{path}: {part}");
                for note in gaps.into_iter().map(|note| note.prefixed(&target)) {
                    if note.loss.is_some() {
                        draw_notes.push(note);
                    } else {
                        notes.push((warn, note.text));
                    }
                }
            }
            if flat.squeeze < 1.0 {
                notes.push((
                    warn,
                    format!(
                        "{path}: the walls are too tall for their textures at this size, so their pictures are squeezed to as little as {:.0}% of their height and their patterns look flatter than on the map: give a smaller texture",
                        flat.squeeze * 100.0
                    ),
                ));
            }
            if flat.water > 0 {
                notes.push((
                    warn,
                    format!("{path}: {} stretch(es) of the walls run through water, whose section the map draws on them but the model leaves out", flat.water),
                ));
            }
            if missing > 0 {
                notes.push((
                    warn,
                    format!("{path}: {} point(s) of the ground have no height and stand at 0, as the map draws them", missing),
                ));
            }
            if pending {
                notes.push((warn, format!("{path}: elevation tiles were still on their way, so part of the ground is coarser or at 0: export again once the map has drawn them")));
            }
            if night {
                said.push((
                    None,
                    NoticeText::format(
                        "{path}: the sun is below the horizon at the view's time, so the model has the terrain's light instead (azimuth {azimuth}°, altitude {altitude}°)",
                        [
                            ("path", path.clone().into()),
                            ("azimuth", format!("{azimuth:.0}").into()),
                            ("altitude", format!("{altitude:.0}").into()),
                        ],
                    ),
                ));
            }
            if round {
                notes.push((
                    warn,
                    format!("{path}: the block is {cut} on the map but the box round it in the model, based below all its ground: {kind} aren't in the model yet"),
                ));
            }
            said.push((
                None,
                NoticeText::format(
                    "{path}: the ground with the map as its texture, the walls and the base, with the view's camera and light; its sky, fog and shadows are left to the 3D viewer",
                    [("path", path.clone().into())],
                ),
            ));
            let triangles: usize = [&ground_mesh, &base].into_iter().chain(&walls).map(|m| m.tris.len() / 3).sum();
            Ok(json!({"path": path, "bytes": bytes.len(), "texture": [tw as u32, th as u32], "grid": [nx, ny], "triangles": triangles}))
        })();
        if written.is_err() {
            notes.clear();
            said.clear();
        }
        let mut wrote = super::exports::drawn_with_notes(std::slice::from_ref(&map), notes, draw_notes, written, path)?;
        wrote.refused_notes.extend(said.iter().map(|(loss, text)| rustgis_data::loss::Note {
            loss: *loss,
            text: text.english(),
            tally: None,
        }));
        let exported = wrote.then.take();
        wrote.then = Some(Box::new(move |s: &mut Session, answer: &mut Value| {
            let mark = s.notice_mark();
            for (loss, text) in said {
                match loss {
                    Some(code) => s.notify_loss(code, text),
                    None => s.notify_text(text, false),
                }
            }
            s.retain_written_notices(mark);
            exported.map_or(Ok(()), |exported| exported(s, answer))
        }));
        Ok(wrote)
    }))
}

/// The model's meshes (ground, each side's walls, base), each side's highest ground (metres,
/// exaggerated), the ground's grid, and what it is short of.
struct Model {
    ground: Mesh,
    walls: [Mesh; 4],
    base: Mesh,
    tops: [f64; 4],
    grid: (usize, usize),
    missing: usize,
    pending: bool,
}

/// Turns `map`'s round block (or one cut to polygons) into the box round its circle (or them), as
/// the model has it (neither is in it yet): its base then goes below the lowest ground of all of
/// that box, which the model's walls go down from, not of the circle's only.
fn as_box(map: &mut rustgis_map::Map) -> Result<(), String> {
    let ground = Ground::of(map, &map.camera)
        .ok_or("the block can't be read: the map's terrain needs a Web Mercator map and its DEM layer loaded")?;
    let b = ground.block(map).ok_or("the block's box can't be read (over elevation tiles it needs an extent)")?;
    if let Some(block) = map.view.terrain.as_mut().and_then(|t| t.block.as_mut()) {
        block.shape = rustgis_map::view::BlockShape::Box;
        block.extent = Some([b.x0, b.y0, b.x1, b.y1]);
    }
    Ok(())
}

/// The map's ground and block, and the model built from them, elevation tiles waited for (as an
/// export waits for its tiles) until none is on its way, or for [`TILE_WAIT`].
fn read_ground(map: &rustgis_map::Map, texture: f64) -> Result<(Ground, terrain::Block, Model), String> {
    let start = web_time::Instant::now();
    loop {
        let drawn_at = rustgis_render::rustgis_tiles::cache::generation();
        let ground = Ground::of(map, &map.camera)
            .ok_or("the block can't be read: the map's terrain needs a Web Mercator map and its DEM layer loaded")?;
        let block = ground.block(map).ok_or("the block's box can't be read (over elevation tiles it needs an extent)")?;
        let model = build(&ground, &block, texture);
        let left = TILE_WAIT.saturating_sub(start.elapsed());
        let cancelled = || rustgis_data::progress::check().is_err();
        if !ground.pending() || left.is_zero() || cfg!(target_arch = "wasm32") {
            let pending = ground.pending();
            return Ok((ground, block, Model { pending, ..model }));
        }
        // Built again only once a tile has come: news of none (the wait ran out) waits on.
        while rustgis_render::rustgis_tiles::cache::generation() == drawn_at && !TILE_WAIT.saturating_sub(start.elapsed()).is_zero() {
            let left = TILE_WAIT.saturating_sub(start.elapsed());
            rustgis_render::rustgis_tiles::cache::wait_for_news_unless(drawn_at, left.min(web_time::Duration::from_secs(30)), cancelled);
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
        }
    }
}

/// The ground over the block's box on the settled view's grid (#2017, #2084), metres east, up
/// and south of the box's south-west corner (scaled as at its centre), texture coordinates from
/// its north-west corner, its cells as a picture `texture` pixels on the longer side lays them
/// out; the walls along its four sides from the ground's edge down to the base, a mesh a side
/// with texture coordinates on its picture (`rustgis_render::flat_walls`); the base.
fn build(ground: &Ground, b: &terrain::Block, texture: f64) -> Model {
    let (bw, bh) = (b.x1 - b.x0, b.y1 - b.y0);
    let k = ground.per_unit(Coord::new((b.x0 + b.x1) / 2.0, (b.y0 + b.y1) / 2.0));
    let long = texture.round();
    let short = |a: f64, b: f64| (long * a / b).round().max(1.0) as u32;
    let picture = if bw >= bh { (long as u32, short(bh, bw)) } else { (short(bw, bh), long as u32) };
    let corners = [Coord::new(b.x0, b.y1), Coord::new(b.x1, b.y1), Coord::new(b.x0, b.y0), Coord::new(b.x1, b.y0)];
    let cells = ground.cells_along(&corners);
    let (nx, ny) = terrain::settled_grid(picture, (cells.map(|c| c.0), cells.map(|c| c.1)));
    let (cols, rows) = (nx + 1, ny + 1);
    let mut g = Mesh::default();
    let mut missing = 0;
    for j in 0..rows {
        for i in 0..cols {
            let (u, v) = (i as f64 / nx as f64, j as f64 / ny as f64);
            let m = Coord::new(b.x0 + bw * u, b.y1 - bh * v);
            let h = ground.height(m).unwrap_or_else(|| {
                missing += 1;
                0.0
            });
            g.pos.push([((m.x - b.x0) * k) as f32, h as f32, (-(m.y - b.y0) * k) as f32]);
            g.uv.push([u as f32, v as f32]);
        }
    }
    let at = |i: usize, j: usize| g.pos[j * cols + i];
    for j in 0..rows {
        for i in 0..cols {
            // Central differences (one-sided at the edges): along x and along z (south).
            let tx = sub(at((i + 1).min(nx), j), at(i.saturating_sub(1), j));
            let tz = sub(at(i, (j + 1).min(ny)), at(i, j.saturating_sub(1)));
            let n = [tz[1] * tx[2] - tz[2] * tx[1], tz[2] * tx[0] - tz[0] * tx[2], tz[0] * tx[1] - tz[1] * tx[0]];
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            g.normal.push(if len > 0.0 && len.is_finite() { n.map(|c| c / len) } else { [0.0, 1.0, 0.0] });
        }
    }
    for j in 0..ny {
        for i in 0..nx {
            let a = (j * cols + i) as u32;
            let (bb, c) = (a + 1, a + cols as u32);
            g.tris.extend([a, c, bb, bb, c, c + 1]);
        }
    }
    // The walls: each side's ground edge down to the base, in `terrain::Block::side`'s order
    // (south, east, north, west), each from its first end to its last as seen from outside, as
    // `rustgis_render::flat_walls` draws its picture: u along it, v from its highest ground (0)
    // down to the base (1).
    let base = b.base as f32;
    let sides: [(Vec<usize>, [f32; 3]); 4] = [
        ((0..cols).map(|i| ny * cols + i).collect(), [0.0, 0.0, 1.0]),
        ((0..rows).rev().map(|j| j * cols + nx).collect(), [1.0, 0.0, 0.0]),
        ((0..cols).rev().collect(), [0.0, 0.0, -1.0]),
        ((0..rows).map(|j| j * cols).collect(), [-1.0, 0.0, 0.0]),
    ];
    let mut tops = [f64::from(base); 4];
    let walls = std::array::from_fn(|s| {
        let (edge, n) = &sides[s];
        let top = edge.iter().map(|&i| g.pos[i][1]).fold(base, f32::max);
        tops[s] = f64::from(top);
        let v = |y: f32| if top > base { (top - y) / (top - base) } else { 0.0 };
        let last = (edge.len() - 1).max(1) as f32;
        let mut w = Mesh::default();
        for (i, pair) in edge.windows(2).enumerate() {
            let (t0, t1) = (g.pos[pair[0]], g.pos[pair[1]]);
            let (u0, u1) = (i as f32 / last, (i + 1) as f32 / last);
            let uv = [[u0, v(t0[1])], [u1, v(t1[1])], [u1, 1.0], [u0, 1.0]];
            w.quad([t0, t1, [t1[0], base, t1[2]], [t0[0], base, t0[2]]], *n, Some(uv));
        }
        w
    });
    let (wx, wz) = ((bw * k) as f32, (-bh * k) as f32);
    let mut floor = Mesh::default();
    floor.quad([[0.0, base, 0.0], [wx, base, 0.0], [wx, base, wz], [0.0, base, wz]], [0.0, -1.0, 0.0], None);
    Model { ground: g, walls, base: floor, tops, grid: (nx, ny), missing, pending: false }
}

/// A material's unlit-looking PBR settings (no metal, fully rough) with `look`'s colour or texture.
fn pbr(mut look: Value) -> Value {
    look["metallicFactor"] = json!(0.0);
    look["roughnessFactor"] = json!(1.0);
    look
}

/// An sRGB channel (0–255) as the linear value glTF's colour factors take.
fn linear(c: u8) -> f64 {
    let c = f64::from(c) / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// The side names of [`build`]'s walls, in their order, for their materials.
const SIDES: [&str; 4] = ["South", "East", "North", "West"];

/// The model's glTF 2.0: meshes Ground (`ground`, textured with `png`), Walls and Base (`base`, in
/// the walls' `colour`), one node each; binary glTF when `glb`, otherwise the JSON with its buffer
/// as a data URI. The walls are one primitive in `colour`, or, with a picture of each of the
/// `walls` in `sides` (PNG), a primitive a side textured with it. The `scene`'s camera and light
/// (`KHR_lights_punctual`) have a node each after the meshes'; the light's brightness is left out,
/// so each program takes its own default (Blender and web viewers read the unit differently).
fn gltf(
    [ground, base]: [&Mesh; 2],
    walls: &[Mesh],
    png: &[u8],
    sides: &[Vec<u8>],
    colour: rustgis_map::Rgba,
    glb: bool,
    scene: Scene,
) -> Result<Vec<u8>, String> {
    let mut buf: Vec<u8> = Vec::new();
    let (mut views, mut accessors) = (Vec::<Value>::new(), Vec::<Value>::new());
    let mut view = |buf: &mut Vec<u8>, bytes: &[u8], target: Option<u32>| {
        while !buf.len().is_multiple_of(4) {
            buf.push(0);
        }
        let mut v = json!({"buffer": 0, "byteOffset": buf.len(), "byteLength": bytes.len()});
        if let Some(t) = target {
            v["target"] = json!(t);
        }
        buf.extend_from_slice(bytes);
        views.push(v);
        views.len() - 1
    };
    let floats = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    // A mesh as a primitive in `material`.
    let mut primitive = |buf: &mut Vec<u8>, m: &Mesh, material: usize| {
        let flat: Vec<f32> = m.pos.iter().flatten().copied().collect();
        let (mut mn, mut mx) = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in &m.pos {
            for c in 0..3 {
                (mn[c], mx[c]) = (mn[c].min(p[c]), mx[c].max(p[c]));
            }
        }
        let pv = view(buf, &floats(&flat), Some(34962));
        accessors.push(json!({"bufferView": pv, "componentType": 5126, "count": m.pos.len(), "type": "VEC3", "min": mn, "max": mx}));
        let mut attributes = json!({"POSITION": accessors.len() - 1});
        let normals: Vec<f32> = m.normal.iter().flatten().copied().collect();
        let nv = view(buf, &floats(&normals), Some(34962));
        accessors.push(json!({"bufferView": nv, "componentType": 5126, "count": m.normal.len(), "type": "VEC3"}));
        attributes["NORMAL"] = json!(accessors.len() - 1);
        if !m.uv.is_empty() {
            let uv: Vec<f32> = m.uv.iter().flatten().copied().collect();
            let uvv = view(buf, &floats(&uv), Some(34962));
            accessors.push(json!({"bufferView": uvv, "componentType": 5126, "count": m.uv.len(), "type": "VEC2"}));
            attributes["TEXCOORD_0"] = json!(accessors.len() - 1);
        }
        let idx: Vec<u8> = m.tris.iter().flat_map(|x| x.to_le_bytes()).collect();
        let iv = view(buf, &idx, Some(34963));
        accessors.push(json!({"bufferView": iv, "componentType": 5125, "count": m.tris.len(), "type": "SCALAR"}));
        json!({"attributes": attributes, "indices": accessors.len() - 1, "material": material, "mode": 4})
    };
    // Materials 0 the map, 1 the walls' colour, 2 on each side's picture (textures 1 on).
    let textured = sides.len() == walls.len();
    let ground_prim = primitive(&mut buf, ground, 0);
    let wall_prims: Vec<Value> = walls.iter().enumerate().map(|(i, m)| primitive(&mut buf, m, if textured { 2 + i } else { 1 })).collect();
    let out = [
        json!({"name": "Ground", "primitives": [ground_prim]}),
        json!({"name": "Walls", "primitives": wall_prims}),
        json!({"name": "Base", "primitives": [primitive(&mut buf, base, 1)]}),
    ];
    let images: Vec<Value> = std::iter::once(png)
        .chain(sides.iter().map(Vec::as_slice))
        .map(|p| json!({"bufferView": view(&mut buf, p, None), "mimeType": "image/png"}))
        .collect();
    let factor = [linear(colour.r()), linear(colour.g()), linear(colour.b()), 1.0];
    let mut materials = vec![
        json!({"name": "Map", "pbrMetallicRoughness": pbr(json!({"baseColorTexture": {"index": 0}}))}),
        json!({"name": "Walls", "pbrMetallicRoughness": pbr(json!({"baseColorFactor": factor}))}),
    ];
    if textured {
        for (i, side) in SIDES.iter().enumerate().take(sides.len()) {
            materials
                .push(json!({"name": format!("Walls {side}"), "pbrMetallicRoughness": pbr(json!({"baseColorTexture": {"index": 1 + i}}))}));
        }
    }
    let textures: Vec<Value> = (0..images.len()).map(|i| json!({"sampler": 0, "source": i})).collect();
    let mut buffer = json!({"byteLength": buf.len()});
    if !glb {
        buffer["uri"] = json!(format!("data:application/octet-stream;base64,{}", base64::engine::general_purpose::STANDARD.encode(&buf)));
    }
    let Scene { camera, nodes: [eye, sun], extras } = scene;
    let doc = json!({
        "asset": {"version": "2.0", "generator": "RustGIS map.exportBlock"},
        "extensionsUsed": ["KHR_lights_punctual"],
        "extensions": {"KHR_lights_punctual": {"lights": [{"name": "Sun", "type": "directional"}]}},
        "scene": 0,
        "scenes": [{"name": "Block", "nodes": [0, 1, 2, 3, 4]}],
        "nodes": [{"name": "Ground", "mesh": 0}, {"name": "Walls", "mesh": 1}, {"name": "Base", "mesh": 2}, eye, sun],
        "cameras": [camera],
        "meshes": out,
        "materials": materials,
        "textures": textures,
        "samplers": [{"magFilter": 9729, "minFilter": 9729, "wrapS": 33071, "wrapT": 33071}],
        "images": images,
        "accessors": accessors,
        "bufferViews": views,
        "buffers": [buffer],
        "extras": extras,
    });
    let mut text = serde_json::to_vec(&doc).map_err(|e| e.to_string())?;
    if !glb {
        return Ok(text);
    }
    // Binary glTF: a 12-byte header, the JSON chunk padded with spaces, the binary chunk with zeros.
    while !text.len().is_multiple_of(4) {
        text.push(b' ');
    }
    while !buf.len().is_multiple_of(4) {
        buf.push(0);
    }
    let total = 12 + 8 + text.len() + 8 + buf.len();
    let total = u32::try_from(total).map_err(|_| "the model would pass glTF's 4 GB: give a smaller texture".to_string())?;
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&text);
    out.extend_from_slice(&(buf.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&buf);
    Ok(out)
}
