//! The plan for publishing a map to GeoLens: the datasets its feature and raster layers become and
//! the map entry of the publish manifest (version 2) that shows them, top first, with their visibility,
//! opacity, styles, labels and pop-ups, the map's view, basemap and bookmarks, and a loss item for
//! each part that doesn't carry over. It reads the map and touches nothing else: the export, the
//! uploads and the requests are the publish run's.

use std::collections::BTreeMap;

use rustgis_map::{Drawn, Layer, Map, PopupMode};
use serde_json::{Value, json};

use super::desktop::on_one_line;
use super::style::{self, Loss, LossKind, Losses};

/// Longest map layer name and map name the manifest takes.
const MAX_NAME: usize = 255;
/// How a longer name is said to be cut.
const CUT_NAME: &str = "cut to 255 characters, the most GeoLens takes on a map";
/// Longest dataset title.
const MAX_TITLE: usize = 500;
/// Most layers one map takes.
pub(super) const MAX_MAP_LAYERS: usize = 200;
/// Most bookmarks one map takes.
const MAX_BOOKMARKS: usize = 100;
/// Longest bookmark name.
const MAX_BOOKMARK_NAME: usize = 120;
/// The view a bookmark's extent is taken from, in logical pixels.
const BOOKMARK_VIEW: (f64, f64) = (1280.0, 800.0);
/// The most GeoLens tilts a map, in degrees; it answers a steeper view with a warning.
const MAX_PITCH: f64 = 60.0;
/// The zooms GeoLens's map goes to. A closer view would stop the publish with a warning, and a wider
/// one opens at the widest.
const VIEW_ZOOMS: std::ops::RangeInclusive<f64> = 1.0..=22.0;

/// What a layer's map layer shows.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Shows {
    /// A dataset this publish uploads and sends with this key.
    Upload(String),
    /// A dataset already on the server, by its id: the layer was read from it.
    Dataset(String),
    /// Nothing: the layer was read from the server, but its dataset's id isn't known.
    Unknown,
    /// Nothing: the layer has no features with a shape to publish.
    Empty,
    /// Nothing: the layer is hidden on the map, and nobody asked to publish it. Nothing sent names it.
    Hidden,
}

/// A dataset the publish uploads: a feature or raster layer of the map.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Upload {
    pub key: String,
    pub title: String,
    /// A raster, sent as a cloud-optimised GeoTIFF.
    pub raster: bool,
    /// `attributes` of its dataset entry: the field aliases, as titles.
    pub attributes: Vec<Value>,
}

/// What publishing a map sends.
#[derive(Clone, Debug)]
pub(super) struct MapPlan {
    /// The manifest's map entry.
    pub entry: Value,
    pub uploads: Vec<Upload>,
    /// The ids of the layers the map shows, top first.
    pub shown: Vec<u32>,
    pub loss: Vec<Loss>,
}

fn clip(text: &str, max: usize, fallback: &str) -> String {
    let t: String = text.trim().chars().take(max).collect();
    if t.is_empty() { fallback.to_string() } else { t }
}

/// Whether [`clip`] cuts `text` to `max` characters.
fn is_cut(text: &str, max: usize) -> bool {
    text.trim().chars().count() > max
}

/// `text` as one line: GeoLens writes each loss item as a line of the map's notes and refuses the
/// whole manifest for an item with a control character or a line or paragraph separator in it,
/// which a layer name or a class value can hold.
fn one_line(text: &str) -> String {
    text.chars().map(on_one_line).collect()
}

/// A loss item of the map itself, at `path`.
fn map_loss(path: &str, kind: LossKind, detail: String) -> Loss {
    Loss { layer: String::new(), path: path.into(), kind, detail, dataset_key: None }
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn micro(v: f64) -> f64 {
    (v * 1e6).round() / 1e6
}

/// The camera as the manifest's `view`: the map's centre in longitude and latitude (whatever its
/// projection), the Web Mercator zoom that draws the same ground per pixel there, and which way it
/// faces and tilts, in MapLibre's degrees as RustGIS has them. A zoom past those GeoLens's map goes
/// to is the nearest of them, and comes with what to say of it.
fn view_of(m: &Map) -> Option<(Value, Option<&'static str>)> {
    let c = m.center_lonlat();
    let ground = m.ground_res();
    let world = 2.0 * crate::render::rustgis_tiles::template::HALF_WORLD;
    let zoom = (world * c.y.to_radians().cos().abs().max(0.01) / (512.0 * ground)).log2();
    if !(c.x.is_finite() && c.y.is_finite() && zoom.is_finite()) {
        return None;
    }
    let drawn = (zoom * 100.0).round() / 100.0;
    let zoom = drawn.clamp(*VIEW_ZOOMS.start(), *VIEW_ZOOMS.end());
    // MapLibre keeps the poles at a window's edges, so a tall one can't keep a centre far from the
    // equator at zoom 1.
    let past = match drawn {
        z if z > zoom => Some("a view closer than zoom 22 (GeoLens opens it at 22)"),
        z if z < zoom => Some("a view wider than zoom 1 (GeoLens opens it at 1, nearer the equator in a tall window)"),
        _ => None,
    };
    let (bearing, pitch) = facing(&m.camera);
    let center = [micro(c.x.clamp(-180.0, 180.0)), micro(c.y.clamp(-90.0, 90.0))];
    Some((json!({"center": center, "zoom": zoom, "bearing": style::num(bearing), "pitch": style::num(pitch)}), past))
}

/// The bearing and pitch published for a camera, the pitch within what GeoLens tilts to.
fn facing(c: &rustgis_map::Camera) -> (f64, f64) {
    use rustgis_map::camera::{normalize_bearing, normalize_pitch};
    (micro(normalize_bearing(c.bearing)), micro(normalize_pitch(c.pitch).min(MAX_PITCH)))
}

/// The ground a bookmark's extent covers. GeoLens turns the extent to the bookmark's bearing and
/// zooms out until all of it shows, so a turned view's is shrunk by as much, and its tilt is left
/// out: going to the bookmark then draws it at the scale it has here.
fn bookmark_extent(c: &rustgis_map::Camera) -> rustgis_geom::Extent {
    let (w, h) = BOOKMARK_VIEW;
    let (sin, cos) = facing(c).0.to_radians().sin_cos();
    let (sin, cos) = (sin.abs(), cos.abs());
    let fit = (w / (w * cos + h * sin)).min(h / (w * sin + h * cos));
    rustgis_map::Camera::new(c.center, c.res * fit).extent(w, h)
}

/// The map's bookmarks as extents in longitude and latitude, each what a 1280 × 800 view of its
/// camera shows, with the way it faces and tilts. One whose corners have no longitude and latitude
/// is left out. Each comes with whether its name is cut and whether its extent reached past
/// longitude ±180° or latitude ±90° (or wrapped across 180°) and was clamped.
fn bookmarks_of(m: &Map) -> Vec<(Value, bool, bool)> {
    m.bookmarks
        .iter()
        .filter_map(|b| {
            let e = bookmark_extent(&b.camera);
            let corners = [(e.min_x, e.min_y), (e.max_x, e.max_y), (e.min_x, e.max_y), (e.max_x, e.min_y)];
            let ll: Vec<_> = corners.iter().filter_map(|&(x, y)| m.to_lonlat(rustgis_geom::Coord::new(x, y))).collect();
            if ll.len() < 4 || ll.iter().any(|c| !(c.x.is_finite() && c.y.is_finite())) {
                return None;
            }
            let fold = |f: fn(f64, f64) -> f64, pick: fn(&rustgis_geom::Coord) -> f64, start: f64| ll.iter().map(pick).fold(start, f);
            let (raw_w, raw_s) = (fold(f64::min, |c| c.x, f64::MAX), fold(f64::min, |c| c.y, f64::MAX));
            let (raw_east, raw_n) = (fold(f64::max, |c| c.x, f64::MIN), fold(f64::max, |c| c.y, f64::MIN));
            let (w, s) = (raw_w.clamp(-180.0, 180.0), raw_s.clamp(-90.0, 90.0));
            let (east, n) = (raw_east.clamp(-180.0, 180.0), raw_n.clamp(-90.0, 90.0));
            let wrapped = m
                .to_lonlat(b.camera.center)
                .is_some_and(|c| c.x.is_finite() && (c.x < raw_w || c.x > raw_east || ll.iter().any(|p| (p.x - c.x).abs() > 180.0)));
            let clamped = raw_w < -180.0 || raw_east > 180.0 || raw_s < -90.0 || raw_n > 90.0 || wrapped;
            let (bearing, pitch) = facing(&b.camera);
            (w < east && s < n).then(|| {
                let mut mark =
                    json!({"name": clip(&b.name, MAX_BOOKMARK_NAME, "Bookmark"), "extent": [micro(w), micro(s), micro(east), micro(n)]});
                for (what, degrees) in [("bearing", bearing), ("pitch", pitch)] {
                    if degrees != 0.0 {
                        mark[what] = style::num(degrees);
                    }
                }
                (mark, is_cut(&b.name, MAX_BOOKMARK_NAME), clamped)
            })
        })
        .collect()
}

/// The basemap id among the server's (`(id, name)`) that a web tile layer is, by its id or name.
fn basemap_for<'a>(basemaps: &'a [(String, String)], t: &rustgis_map::tiles::TileLayer) -> Option<&'a str> {
    let same = |a: &str, b: &str| !a.trim().is_empty() && a.trim().eq_ignore_ascii_case(b.trim());
    basemaps
        .iter()
        .find(|(id, name)| same(&t.id, id) || same(&t.id, name) || same(&t.name, id) || same(&t.name, name))
        .map(|b| b.0.as_str())
}

/// Where an address is, for a report that leaves the machine: its host, never its path or query,
/// which can hold a key.
fn host_of(url: &str) -> String {
    crate::render::rustgis_tiles::logins::origin(url).unwrap_or_else(|| "an address not shown".to_string())
}

/// The plan for publishing map `m` as the map `map_key`: `shows` says what each feature layer's
/// map layer shows, and `basemaps` are the server's, as `(id, name)`.
pub(super) fn plan(m: &Map, map_key: &str, shows: &dyn Fn(&Layer) -> Shows, basemaps: &[(String, String)]) -> Result<MapPlan, String> {
    let mut loss: Vec<Loss> = Vec::new();
    let mut layers: Vec<Value> = Vec::new();
    let mut uploads: Vec<Upload> = Vec::new();
    let mut shown: Vec<u32> = Vec::new();
    let popups = |l: &Layer| match m.popup_mode {
        PopupMode::None => false,
        PopupMode::Selectable => l.selectable,
        _ => true,
    };
    let order = m.draw_order();
    // The bottom web basemap that is one the server offers becomes the map's.
    let basemap = order
        .iter()
        .rev()
        .filter_map(|d| if let Drawn::Tile(i) = d { m.tiles.get(*i).map(|t| (*i, t)) } else { None })
        .find(|(_, t)| t.visible && !t.overlay)
        .and_then(|(i, t)| basemap_for(basemaps, t).map(|id| (i, id.to_string())));
    for d in &order {
        match *d {
            Drawn::Tile(i) => {
                // One switched off isn't named: the losses go to the map's notes.
                let Some(t) = m.tiles.get(i).filter(|t| t.visible) else { continue };
                if basemap.as_ref().is_some_and(|(b, _)| *b == i) {
                    continue;
                }
                let mut l = Losses { layer: &t.name, items: &mut loss };
                l.add("", LossKind::ExternalLayer, format!("{} from {} aren't hosted by GeoLens", t.kind.label(), host_of(&t.url)));
            }
            Drawn::Layer(i) => {
                let Some(l) = m.layers.get(i) else { continue };
                if let Some(entry) = layer_entry(m, l, shows(l), popups(l), &mut uploads, &mut loss)? {
                    layers.push(entry);
                    shown.push(l.id);
                }
            }
        }
    }
    let (view, past) = view_of(m).unzip();
    let steep = std::iter::once(&m.camera).chain(m.bookmarks.iter().map(|b| &b.camera)).any(|c| c.pitch > MAX_PITCH);
    let settings: Vec<&str> = [
        (m.projection != rustgis_map::Projection::WebMercator, "its projection (GeoLens draws Web Mercator)"),
        (m.swipe.is_some(), "the swipe comparison"),
        (m.time.is_some(), "the time slider"),
        (!m.animation.is_empty(), "the animation"),
        (!m.themes.is_empty(), "map themes"),
        (m.view.terrain.is_some(), "3D terrain"),
        (m.label_display.paused, "labels switched off for the whole map (GeoLens draws them)"),
        (
            m.popup_mode == PopupMode::SelectedInContents,
            "pop-ups of only the layer selected in the Layers pane (GeoLens shows every layer's)",
        ),
        (steep, "a view or bookmark tilted past 60 degrees (GeoLens tilts to 60)"),
    ]
    .into_iter()
    .filter_map(|(on, what)| on.then_some(what))
    .chain(past.flatten())
    .collect();
    if !settings.is_empty() {
        loss.push(map_loss("settings", LossKind::SymbolStyle, format!("the map's own settings aren't published: {}", settings.join(", "))));
    }
    if basemap.is_none() {
        let what = if m.tiles.iter().any(|t| t.visible && !t.overlay) {
            "its web basemap isn't one the server offers".to_string()
        } else {
            format!("its {} basemap is RustGIS's own", m.basemap.label())
        };
        loss.push(map_loss("basemap", LossKind::Basemap, format!("{what}: shown on the server's default basemap")));
    }
    let mut entry =
        json!({"key": map_key, "name": clip(&m.name, MAX_NAME, "RustGIS map"), "styling": "replace_if_unedited", "layers": layers});
    if let Some(v) = view {
        entry["view"] = v;
    }
    if let Some((_, id)) = basemap {
        entry["basemap_style"] = json!(id);
    }
    let mut marks = bookmarks_of(m);
    let unplaced = m.bookmarks.len() - marks.len();
    let past = marks.len().saturating_sub(MAX_BOOKMARKS);
    marks.truncate(MAX_BOOKMARKS);
    for (left, kind, why) in [
        (unplaced, LossKind::SymbolStyle, "what they show has no extent in longitude and latitude".to_string()),
        (past, LossKind::OverLimit, format!("GeoLens takes {MAX_BOOKMARKS} for a map")),
    ] {
        if left > 0 {
            loss.push(map_loss("bookmarks", kind, format!("{left} bookmark(s) aren't published: {why}")));
        }
    }
    let cut = marks.iter().filter(|(_, cut, _)| *cut).count();
    if cut > 0 {
        let what = format!("the names of {cut} bookmark(s) are cut to {MAX_BOOKMARK_NAME} characters, the most GeoLens takes");
        loss.push(map_loss("bookmarks", LossKind::OverLimit, what));
    }
    let clamped = marks.iter().filter(|(_, _, clamped)| *clamped).count();
    if clamped > 0 {
        let what =
            format!("the extent of {clamped} bookmark(s) reaches past longitude ±180° or latitude ±90°, so GeoLens opens a clamped extent");
        loss.push(map_loss("bookmarks", LossKind::SymbolStyle, what));
    }
    if is_cut(&m.name, MAX_NAME) {
        loss.push(map_loss("name", LossKind::OverLimit, format!("its name is {CUT_NAME}")));
    }
    if !marks.is_empty() {
        entry["bookmarks"] = marks.into_iter().map(|(mark, _, _)| mark).collect();
    }
    if !loss.is_empty() {
        let mut summary: BTreeMap<&str, u64> = BTreeMap::new();
        for l in &loss {
            *summary.entry(l.kind.name()).or_default() += 1;
        }
        let items: Vec<Value> =
            loss.iter().map(|l| json!({"path": one_line(&l.path), "kind": l.kind.name(), "detail": one_line(&l.detail)})).collect();
        entry["loss_report"] = json!({"items": items, "summary": summary});
    }
    Ok(MapPlan { entry, uploads, shown, loss })
}

/// The key of layer `id`'s map layer: `layer-<id>`, with the suffix its dataset key has when
/// another layer had that id before it, so that GeoLens takes it for a new layer rather than
/// moving the earlier one to its dataset.
pub(super) fn layer_key(id: u32, shows: &Shows) -> String {
    let suffix = match shows {
        Shows::Upload(k) => {
            k.rsplit_once(&format!("-l{id}-")).map(|(_, s)| s).filter(|s| s.len() == 8 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        }
        _ => None,
    };
    match suffix {
        Some(s) => format!("layer-{id}-{s}"),
        None => format!("layer-{id}"),
    }
}

/// A feature layer's map layer, recording its upload; none for a layer left out, with its loss.
fn layer_entry(
    m: &Map,
    l: &Layer,
    shows: Shows,
    popups: bool,
    uploads: &mut Vec<Upload>,
    loss: &mut Vec<Loss>,
) -> Result<Option<Value>, String> {
    if shows == Shows::Hidden {
        return Ok(None);
    }
    let mut losses = Losses { layer: &l.name, items: loss };
    if l.graphics {
        losses.add("", LossKind::UnsupportedLayer, "a graphics layer: GeoLens maps show datasets");
        return Ok(None);
    }
    let raster = l.is_raster();
    if raster && l.raster.as_ref().is_none_or(|r| r.data.is_none()) {
        losses.add("", LossKind::LocalRaster, "its raster's data couldn't be read, so it isn't published");
        return Ok(None);
    }
    if !raster && l.geometry_type() == rustgis_data::GeometryType::None {
        losses.add("", LossKind::UnsupportedLayer, "a table without geometry has nothing to draw on the map");
        return Ok(None);
    }
    let key = layer_key(l.id, &shows);
    let dataset = match shows {
        Shows::Upload(k) => {
            let (attributes, left) = super::desktop::titles(&l.dataset.fields);
            for left in left {
                losses.add_for("fields", LossKind::OverLimit, left, Some(k.clone()));
            }
            if is_cut(&l.name, MAX_TITLE) {
                let what = format!("its dataset title is cut to {MAX_TITLE} characters, the most GeoLens takes");
                losses.add_for("title", LossKind::OverLimit, what, Some(k.clone()));
            }
            uploads.push(Upload { key: k.clone(), title: clip(&l.name, MAX_TITLE, "Layer"), raster, attributes });
            json!({"dataset_key": k})
        }
        Shows::Dataset(id) => {
            losses.add(
                "",
                LossKind::ServerDataset,
                "read from this GeoLens server: the map shows its dataset as it is there, without edits made here",
            );
            if l.definition_query.as_deref().is_some_and(|q| !q.trim().is_empty()) {
                losses.add(
                    "filter",
                    LossKind::SymbolStyle,
                    "its definition query isn't applied: the map shows every feature of the server's dataset",
                );
            }
            json!({"dataset_id": id})
        }
        Shows::Hidden => return Ok(None),
        Shows::Unknown => {
            losses.add(
                "",
                LossKind::UnsupportedLayer,
                "read from this GeoLens server, but which dataset it shows isn't known, so it is left out",
            );
            return Ok(None);
        }
        Shows::Empty => {
            losses.add("", LossKind::NoFeatures, "no features with a shape to publish");
            return Ok(None);
        }
    };
    let mut st = if raster { style::raster(l, &mut losses) } else { style::vector(l, &l.dataset, &mut losses)? };
    // A layer's groups apply on top of it: their visibility, opacity and scale limits.
    let groups = m.groups_of(l.id);
    let visible = l.visible && groups.iter().all(|g| g.visible);
    // A damaged project's transparency that isn't a number draws the layer opaque.
    let see_through = |t: f32| if t.is_finite() { f64::from(t.clamp(0.0, 100.0)) / 100.0 } else { 0.0 };
    let mut opacity = 1.0 - see_through(l.transparency);
    for g in &groups {
        opacity *= 1.0 - see_through(g.transparency);
        let (lo, hi) = style::zoom_limits(g.min_scale, g.max_scale, "zoom", &mut losses);
        st.min_zoom = match (st.min_zoom, lo) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        st.max_zoom = match (st.max_zoom, hi) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
    style::shows_at_no_zoom(st.min_zoom, st.max_zoom, ("zoom", LossKind::ScaleRangeClamped), "it shows", &mut losses);
    if is_cut(&l.name, MAX_NAME) {
        losses.add("name", LossKind::OverLimit, format!("its name is {CUT_NAME}"));
    }
    if let Some(top) = groups.last() {
        if is_cut(&top.name, MAX_NAME) {
            losses.add("group", LossKind::OverLimit, format!("its group's name is {CUT_NAME}"));
        }
        if groups.len() > 1 {
            losses.add(
                "",
                LossKind::NestedGroup,
                format!("in {} groups one inside another: shown in the top one, {}", groups.len(), top.name),
            );
        }
        let config = st.style_config.get_or_insert_with(|| json!({}));
        if let Some(c) = config.as_object_mut() {
            let builder = c.entry("builder").or_insert_with(|| json!({}));
            builder["folder_group_id"] = json!(format!("group-{}", top.id));
            builder["folder_group_name"] = json!(clip(&top.name, MAX_NAME, "Group"));
        }
    }
    let mut entry = json!({
        "key": key,
        "display_name": clip(&l.name, MAX_NAME, "Layer"),
        "visible": visible,
        "opacity": round3(opacity),
        "min_zoom": st.min_zoom.map(style::num),
        "max_zoom": st.max_zoom.map(style::num),
        "style_config": st.style_config,
        "paint": st.paint,
        "layout": {},
        "filter": null,
        "label_config": st.label_config,
        "popup_config": {"enabled": popups && !raster, "expression": null, "visible_fields": null},
    });
    if let (Some(e), Some(d)) = (entry.as_object_mut(), dataset.as_object()) {
        e.extend(d.clone());
    }
    Ok(Some(entry))
}

/// The Analyze messages of a map publish GeoLens's clients share (`{code, severity, layer?,
/// message}`; an error stops the publish): one per loss item, by its kind, and those of the
/// publish as a whole. `layouts` are the project's, which aren't published; `takes_tif` is whether
/// the server takes a raster's GeoTIFF; `republish` is whether the map was published before, when
/// a raster's dataset is already there and the server won't take new data for it from a publish
/// key.
pub(super) fn analyze_messages(plan: &MapPlan, layouts: usize, takes_tif: bool, republish: bool) -> Vec<Value> {
    let row = |code: &str, severity: &str, layer: &str, message: String| {
        let mut v = json!({"code": code, "severity": severity, "message": message});
        if !layer.is_empty() {
            v["layer"] = json!(layer);
        }
        v
    };
    let mut rows: Vec<Value> = plan
        .loss
        .iter()
        .map(|l| {
            let (code, severity) = match l.kind {
                LossKind::UnsupportedLayer | LossKind::ExternalLayer | LossKind::LocalRaster => ("A030", "warning"),
                LossKind::NoFeatures => ("A031", "warning"),
                LossKind::ServerDataset => ("A034", "info"),
                LossKind::SymbolStyle
                | LossKind::OverLimit
                | LossKind::RuleStyle
                | LossKind::LabelStyle
                | LossKind::RasterStyle
                | LossKind::ScaleRangeClamped
                | LossKind::NestedGroup
                | LossKind::Basemap => ("A060", "warning"),
            };
            row(code, severity, &l.layer, format!("{} ({})", l.detail, l.kind.name()))
        })
        .collect();
    let shown = plan.entry["layers"].as_array().map_or(0, Vec::len);
    if shown == 0 {
        rows.push(row("A036", "error", "", "nothing to publish: every layer is left out or empty".into()));
    } else if shown > MAX_MAP_LAYERS {
        rows.push(row("A013", "error", "", format!("{shown} layers to show, more than the {MAX_MAP_LAYERS} a GeoLens map takes")));
    }
    for u in plan.uploads.iter().filter(|u| u.raster) {
        if !takes_tif {
            rows.push(row("A011", "error", &u.title, "the server takes no GeoTIFF uploads, which a raster is sent as".into()));
        } else if republish {
            rows.push(row(
                "A054",
                "warning",
                &u.title,
                "a raster's data can't be replaced by a publish: if it changed since the last publish, the server refuses it; publish the map as new to send it".into(),
            ));
        }
    }
    if layouts > 0 {
        rows.push(row("A035", "info", "", format!("{layouts} layouts aren't published: GeoLens has nothing to hold them")));
    }
    rows
}
