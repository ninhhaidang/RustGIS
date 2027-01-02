//! The Labeling tab (#897): Map Labeling (lock, pause, unplaced labels, convert to annotation), a
//! layer's label visibility range and placement, and its label classes (#618).

use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};
use rustgis_geom::Coord;
use rustgis_map::line_place::{LinePlace, LineSide, nearest_on_line, share_on_line};
use rustgis_map::symbology::{CalloutStyle, LabelFit, MAX_LABEL_CLASS_NAME, MAX_LABEL_CLASSES, MovedLabel, label_class_name};
use rustgis_map::{
    LabelBackground, LabelClass, LabelGuide, LabelMatcher, LabelPlacement, Labeling, Layer, Renderer, Rgba, SquareSide, SquareTo, Symbol,
};
use serde_json::{Value, json};

use super::layer::s_req;
use super::{b, f, need_feature_layer, ps};
use crate::notice_text::NoticeText;
use crate::{CmdResult, CommandSpec as C, Session};

/// A number, or a number written as text (as `f` reads a parameter).
pub(crate) fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).filter(|x: &f64| x.is_finite())
}

/// A class's repel as `labels.placement` sets it (#4528): off, on as it was, or these settings
/// over the ones it had.
enum Repel {
    Off,
    On,
    Set(serde_json::Map<String, Value>),
}

/// Reads `labels.placement`'s `repel`: true, false or null, or an object of settings.
fn repel_setting(v: &Value) -> Result<Repel, String> {
    match v {
        Value::Null | Value::Bool(false) => Ok(Repel::Off),
        Value::Bool(true) => Ok(Repel::On),
        Value::Object(o) => Ok(Repel::Set(o.clone())),
        _ => Err("repel must be true or false, or an object of its settings".into()),
    }
}

impl Repel {
    /// The class's repel after this: each key given checked and set over `was` (or the defaults),
    /// a number given as text read as one, as this command's other numbers are.
    fn applied(&self, was: Option<rustgis_map::LabelRepel>) -> Result<Option<rustgis_map::LabelRepel>, String> {
        let o = match self {
            Repel::Off => return Ok(None),
            Repel::On => return Ok(Some(was.unwrap_or_default())),
            Repel::Set(o) => o,
        };
        let mut r = was.unwrap_or_default();
        for (key, v) in o {
            // (Text that isn't a number, or anything else, as it is: `set` says what is wrong with it.)
            match if v.is_string() { number(v) } else { None } {
                Some(n) => r.set(key, &json!(n))?,
                None => r.set(key, v)?,
            }
        }
        Ok(Some(r))
    }
}

/// A label offset given as `[right, down]` (points), each kept within the range a class keeps.
fn label_offset(v: &Value) -> Option<[f32; 2]> {
    let range = rustgis_map::symbology::LABEL_OFFSET;
    let [x, y] = v.as_array()?.as_slice() else { return None };
    let within = |v: &Value| number(v).map(|v| v.clamp(*range.start(), *range.end()) as f32);
    Some([within(x)?, within(y)?])
}

/// What `labels.style`'s `background` does to a class's background.
pub(super) type BackgroundChange = Box<dyn Fn(Option<LabelBackground>) -> Option<LabelBackground>>;

/// Reads `labels.style`'s `background`: false or null takes it away, true puts one on (the default,
/// or the one it has), and an object sets the parts it gives on the one it has (else on the
/// default). Anything else, or a part that isn't what it should be, is an error.
pub(super) fn background_change(v: &Value) -> Result<BackgroundChange, String> {
    let o = match v {
        Value::Null | Value::Bool(false) => return Ok(Box::new(|_| None)),
        Value::Bool(true) => return Ok(Box::new(|b| Some(b.unwrap_or_default()))),
        Value::Object(o) => o,
        _ => return Err("background must be true, false, null or {fill, stroke, strokeWidth, padding, radius}".into()),
    };
    // A colour, or "" or null for none.
    let color = |k: &str| -> Result<Option<Option<Rgba>>, String> {
        match o.get(k) {
            None => Ok(None),
            Some(Value::Null) => Ok(Some(None)),
            Some(Value::String(c)) if c.trim().is_empty() => Ok(Some(None)),
            Some(Value::String(c)) => Rgba::from_hex(c.trim())
                .map(|c| Some(Some(c)))
                .ok_or_else(|| format!("background.{k} must be #RRGGBB or #RRGGBBAA, or \"\"")),
            Some(_) => Err(format!("background.{k} must be #RRGGBB or #RRGGBBAA, or \"\"")),
        }
    };
    let number = |v: &Value| number(v).map(|v| v as f32);
    let points = |k: &str| -> Result<Option<f32>, String> {
        o.get(k).map(|v| number(v).ok_or_else(|| format!("background.{k} must be a number of points"))).transpose()
    };
    let (fill, stroke) = (color("fill")?, color("stroke")?);
    let (stroke_width, radius) = (points("strokeWidth")?, points("radius")?);
    let padding = match o.get("padding") {
        None => None,
        Some(v) => match v.as_array().map(Vec::as_slice) {
            Some([x, y]) => Some([number(x), number(y)]),
            _ => None,
        }
        .and_then(|[x, y]| Some([x?, y?]))
        .map(Some)
        .ok_or("background.padding must be [across, up and down] in points")?,
    };
    Ok(Box::new(move |b| {
        let mut b = b.unwrap_or_default();
        if let Some(c) = fill {
            b.fill = c;
        }
        if let Some(c) = stroke {
            b.stroke = c;
        }
        if let Some(w) = stroke_width {
            b.stroke_width = w;
        }
        if let Some(p) = padding {
            b.padding = p;
        }
        if let Some(r) = radius {
            b.radius = r;
        }
        Some(b.checked())
    }))
}

/// Labels are placed as the map shows them, which a tilted view can't be converted from.
fn refused_tilted(s: &Session) -> bool {
    s.map().camera.pitch != 0.0 && !s.map().label_display.paused
}

/// What drawing the frame that places labels holds at its peak, a feature and a vertex (measured
/// with polygons, the dearest, debug), and what is drawn on any computer.
const PLACE_FEATURE_BYTES: usize = 1200;
const PLACE_VERTEX_BYTES: usize = 24;
const PLACE_FLOOR: usize = 128 << 20;

#[cfg(test)]
thread_local! {
    pub(crate) static PLACE_LIMIT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// What there is to draw the frame that places labels with, asked on the app's thread (a worker
/// is given the answer).
pub(super) fn place_limit() -> usize {
    let limit = rustgis_data::memory::planned(PLACE_FLOOR, usize::MAX, 1);
    #[cfg(test)]
    let limit = PLACE_LIMIT.get().unwrap_or(limit);
    limit
}

/// Whether the frame placing layer `l`'s labels in `map` (or, with none, the labels of the map's
/// layers) would hold more than `limit`. It looks at Cancel as it counts, and counts the features
/// for the progress: between features, so one feature's vertex count is a step without a check.
pub(super) fn too_many_to_place(map: &rustgis_map::Map, l: Option<&Layer>, limit: usize) -> Result<bool, String> {
    let others = map.layers.iter().filter(|o| l.is_none_or(|l| o.id != l.id) && o.visible && o.raster.is_none());
    let total: usize = others.clone().chain(l).map(|o| o.dataset.features.len()).sum();
    rustgis_data::progress::begin(total);
    let mut bytes = 0usize;
    for (i, f) in others.chain(l).flat_map(|o| o.dataset.features.rows()).enumerate() {
        if i % 1024 == 0 {
            rustgis_data::progress::step((total - i).min(1024)).map_err(|e| e.to_string())?;
        }
        bytes = bytes.saturating_add(PLACE_FEATURE_BYTES + f.coord_count() * PLACE_VERTEX_BYTES);
    }
    Ok(bytes > limit)
}

/// `map`, a copy of the live one, as a drawing that places labels may use it: nothing drawn here
/// may be fetched, the command declaring no network of its own, so no tiles (their labels are
/// placed after every layer's), no terrain (water's shore heights are read from its tiles, and it
/// places no label), no rasters (no labels), and the layers as the map holds them, not read again
/// (all but layer `keep`, whose source the caller has dealt with).
pub(super) fn drawn_alone(map: &mut rustgis_map::Map, keep: Option<u32>) {
    map.tiles.clear();
    map.view.terrain = None;
    for other in map.layers.iter_mut().filter(|o| Some(o.id) != keep) {
        other.source = None;
        other.visible &= other.raster.is_none();
    }
}

/// Where a point of the picture `(x, y)` of a view `(width, height)` of `camera` is on the map in
/// longitude/latitude (`globe`: the map drawn as a globe, whose picture is read as it is drawn).
pub(super) fn screen_lonlat(
    map: &rustgis_map::Map,
    camera: &rustgis_map::Camera,
    (width, height): (f64, f64),
    globe: Option<&rustgis_map::Globe>,
    (x, y): (f64, f64),
) -> Option<Coord> {
    match globe {
        Some(globe) => globe.inverse(x, y),
        None => map.to_lonlat(camera.to_map(x, y, width, height)),
    }
}

/// Where the map puts layer `l`'s labels, as [`placed_sites`] finds them, unless they aren't
/// placed: the labels are paused, or there are more features to draw than there is memory for.
struct Placed {
    too_many: bool,
    sites: std::collections::HashMap<(u64, usize), Site>,
}

/// Places layer `l`'s labels in `map` (a copy of the live map, drawn on) in a view of `view_size`.
fn place(map: rustgis_map::Map, view_size: (f64, f64), l: &Layer, limit: usize) -> Result<Placed, String> {
    if map.label_display.paused {
        return Ok(Placed { too_many: false, sites: Default::default() });
    }
    if too_many_to_place(&map, Some(l), limit)? {
        return Ok(Placed { too_many: true, sites: Default::default() });
    }
    Ok(Placed { too_many: false, sites: placed_sites(map, view_size, l)? })
}

/// A layer's rows as the frame drew them: its table (shared, so a reload of it is another) and the
/// geometry revision.
#[derive(Clone)]
struct DrawnRows {
    table: std::sync::Weak<rustgis_data::Table>,
    rev: u64,
    /// For rows a script's line changed on its copy ([`Stamp::keep_changed`]).
    #[cfg(not(target_arch = "wasm32"))]
    changed: Option<ChangedRows>,
}

impl DrawnRows {
    fn shared(&self, other: &DrawnRows) -> bool {
        self.table.ptr_eq(&other.table) && self.rev == other.rev
    }

    /// Whether [`ChangedRows`] decide: rows of another table, never the same table at another
    /// revision (a datum grid that arrived moves the drawing, not the rows).
    #[cfg(not(target_arch = "wasm32"))]
    fn told_by_hash(&self, other: &DrawnRows) -> bool {
        self.changed.is_some() && !self.table.ptr_eq(&other.table)
    }
}

/// Rows a script's line changed on its copy of the session. The same line changes the layer here
/// too, into rows of its own when they are converted to the layer's system: equal to these, not
/// shared with them. So they are told by what they hold, as a hash rather than the rows, which
/// each `labels.convert` of a script would otherwise keep a version of (#6133).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
struct ChangedRows {
    hash: u64,
    fields: Vec<Field>,
    kind: rustgis_data::GeometryType,
    crs: rustgis_data::raster::Crs,
}

#[cfg(not(target_arch = "wasm32"))]
impl ChangedRows {
    fn of(ds: &Dataset, kept: &mut RowHashes) -> rustgis_data::Result<Self> {
        Ok(ChangedRows { hash: kept_hash(ds, kept)?, fields: ds.fields.clone(), kind: ds.geometry_type, crs: ds.coord_crs() })
    }

    /// The rows are hashed last. For a script landing in the app that is on the window's thread: its
    /// lines run there one after another, and the rows to compare are made by the line before, so
    /// no thread could have hashed them earlier, and the next line can't start before the answer.
    /// Only a layer the script changed is hashed, once for each time it did ([`kept_hash`]), on
    /// several threads (39 ms on 14, 0.35 s on one, for 500,000 lines of 100 fields in a release
    /// build). `rows_hash` checks the caller's progress probe through `Pace`, so a probe cancels
    /// it; the app installs no probe during a landing because it runs synchronously on the window's
    /// thread, where no Cancel click can be read until it returns.
    fn same(&self, ds: &Dataset, kept: &mut RowHashes) -> rustgis_data::Result<bool> {
        Ok((&self.fields, self.kind, self.crs) == (&ds.fields, ds.geometry_type, ds.coord_crs()) && kept_hash(ds, kept)? == self.hash)
    }
}

/// Hashes of rows by their identity ([`Session::row_hashes`]).
#[cfg(not(target_arch = "wasm32"))]
type RowHashes = Vec<(std::sync::Weak<rustgis_data::Table>, u64)>;

/// The hash of the rows of `ds`, made once: any change gives rows another identity.
#[cfg(not(target_arch = "wasm32"))]
fn kept_hash(ds: &Dataset, kept: &mut RowHashes) -> rustgis_data::Result<u64> {
    kept.retain(|(table, _)| table.strong_count() > 0);
    let table = ds.features.allocation_key();
    if let Some((_, hash)) = kept.iter().find(|(of, _)| of.ptr_eq(&table)) {
        return Ok(*hash);
    }
    let hash = rustgis_data::sync::rows_hash(&ds.features)?;
    kept.push((table, hash));
    Ok(hash)
}

/// A layer group's state that affects whether and how its vector children draw as obstacles.
#[derive(Clone)]
struct DrawnGroup {
    /// The group's stable map-local identity, so replacement or reordering is not mistaken for it.
    id: u32,
    /// Hidden groups do not contribute their children's obstacle footprints.
    visible: bool,
    /// Group opacity changes how strongly its children's obstacle footprints are drawn.
    transparency: f32,
    /// The group's scale bounds decide whether its children contribute obstacles in this view.
    scales: (Option<f64>, Option<f64>),
    /// Direct layer membership decides which obstacle layers inherit the group's drawing state.
    children: Vec<u32>,
    /// Parent membership makes every ancestor's drawing state apply to the group's children.
    parent: Option<u32>,
}

impl DrawnGroup {
    fn of(group: &rustgis_map::LayerGroup) -> Self {
        DrawnGroup {
            id: group.id,
            visible: group.visible,
            transparency: group.transparency,
            scales: (group.min_scale, group.max_scale),
            children: group.children.clone(),
            parent: group.parent,
        }
    }

    fn same(&self, other: &DrawnGroup) -> bool {
        (self.id, self.visible, self.scales, &self.children, self.parent)
            == (other.id, other.visible, other.scales, &other.children, other.parent)
            && self.transparency.to_bits() == other.transparency.to_bits()
    }
}

/// What a label placement is made for: the map and the view it was prepared for. The conversion is
/// applied only while they are the same, as drawing them again here would hold the window.
#[derive(Clone)]
struct Stamp {
    opened: u64,
    map: u64,
    /// The datum grids' generation: a grid that arrives moves the drawing and the conversion.
    grids: u64,
    view: (f64, f64),
    camera: rustgis_map::Camera,
    display: rustgis_map::LabelDisplay,
    /// A hash of the label lock's entries (`None`: no lock), not a copy of them.
    lock: Option<u64>,
    /// The project's system, which the annotation is held in when the labelled layer's is not one
    /// tools work in.
    project_crs: Option<rustgis_data::raster::Crs>,
    /// The time slider, whose window filters the rows of the layers bound to it.
    time: Option<rustgis_map::time::TimeSlider>,
    /// The groups whose drawing settings decide which vector obstacles the frame contains.
    groups: Vec<DrawnGroup>,
    layers: Vec<Drawn>,
}

/// The style and display settings of a vector layer that affect label placement or obstacle
/// footprints in the drawn frame.
#[derive(Clone, PartialEq)]
struct DrawnStyle {
    renderer: Renderer,
    symbol_by: rustgis_map::symbol_by::SymbolBy,
    size_by: Option<rustgis_map::symbol_by::SizeBy>,
    line_strokes: Vec<rustgis_map::symbology::LineStroke>,
    fill_layers: Vec<rustgis_map::fills::FillLayer>,
    no_fill: Option<rustgis_map::NoFill>,
    stroke_levels: bool,
    fill_outline_level: Option<u8>,
    marker_rotation: Option<rustgis_map::symbology::MarkerRotation>,
    diagram: Option<rustgis_map::diagram::DiagramSettings>,
    mask: Option<String>,
    raster_mask: Option<rustgis_map::effects::ValueMask>,
    blend: rustgis_map::effects::Blend,
    feature_blend: rustgis_map::effects::Blend,
    shadow: Option<rustgis_map::effects::DropShadow>,
    glow: Option<rustgis_map::effects::OuterGlow>,
    display_filters: Vec<rustgis_map::effects::DisplayFilter>,
    aggregation: Option<rustgis_map::effects::Aggregation>,
    extrusion: Option<rustgis_map::effects::Extrusion>,
    priority: i32,
    merged: bool,
    inverted: bool,
    graphics: bool,
}

impl DrawnStyle {
    fn of(l: &Layer) -> Self {
        DrawnStyle {
            renderer: l.renderer.clone(),
            symbol_by: l.symbol_by.clone(),
            size_by: l.size_by.clone(),
            line_strokes: l.line_strokes.clone(),
            fill_layers: l.fill_layers.clone(),
            no_fill: l.no_fill,
            stroke_levels: l.stroke_levels,
            fill_outline_level: l.fill_outline_level,
            marker_rotation: l.marker_rotation.clone(),
            diagram: l.diagram.clone(),
            mask: l.mask.clone(),
            raster_mask: l.raster_mask.clone(),
            blend: l.blend,
            feature_blend: l.feature_blend,
            shadow: l.shadow,
            glow: l.glow,
            display_filters: l.display_filters.clone(),
            aggregation: l.aggregation.clone(),
            extrusion: l.extrusion.clone(),
            priority: l.priority,
            merged: l.merged,
            inverted: l.inverted,
            graphics: l.graphics,
        }
    }
}

/// The raster a vector layer's value mask resolved and the parts of it that the mask renderer
/// reads while making obstacle footprints.
#[derive(Clone)]
struct DrawnRasterMask {
    /// The resolved layer's map-local identity distinguishes same-named raster layers.
    id: u32,
    /// The live layer identity detects removing and replacing a raster under a reused layer id.
    instance: u64,
    /// A wholesale data replacement changes the values used to cut obstacle footprints.
    replacement: u64,
    /// The shared raster allocation identifies the exact pixels and georeferencing the mask read.
    data: Option<std::sync::Weak<rustgis_data::raster::Raster>>,
    /// Resampling changes which raster values cover pixels along obstacle edges.
    resampling: rustgis_map::raster::Resampling,
    /// Rotation changes where the raster mask cuts the layer's obstacle footprints.
    rotation: f64,
    /// Values hidden by the raster's own mask have no value in the layer's value mask.
    mask: rustgis_map::raster::RasterMask,
}

impl DrawnRasterMask {
    fn of(map: &rustgis_map::Map, target: &Layer) -> Option<Self> {
        let name = &target.raster_mask.as_ref()?.raster;
        let layer = rustgis_render::value_mask_layer(map, target.id, name)?;
        let raster = layer.raster.as_ref()?;
        Some(DrawnRasterMask {
            id: layer.id,
            instance: layer.instance_id(),
            replacement: layer.replacement_revision(),
            data: raster.preview_ok("tracking the displayed allocation").map(std::sync::Arc::downgrade),
            resampling: raster.style.resampling,
            rotation: raster.style.rotation,
            mask: raster.style.mask.clone(),
        })
    }

    fn same(&self, other: &DrawnRasterMask, map: u64, s: &Session) -> bool {
        let data = match (&self.data, &other.data) {
            (Some(a), Some(b)) => std::sync::Weak::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        let same_instance = self.id == other.id && self.instance == other.instance;
        #[cfg(not(target_arch = "wasm32"))]
        let same_instance = same_instance || super::gp::replayed_layer_matches(s, map, self.id, self.instance, other.id, other.instance);
        #[cfg(target_arch = "wasm32")]
        let _ = (map, s);
        same_instance
            && (self.replacement, self.resampling, &self.mask) == (other.replacement, other.resampling, &other.mask)
            && self.rotation.to_bits() == other.rotation.to_bits()
            && data
    }
}

/// A vector layer of the map, as it was when the placement was prepared: one the frame draws, or a
/// hidden one, which can still guide labels along its lines (by its name).
#[derive(Clone)]
struct Drawn {
    id: u32,
    instance: u64,
    /// Its name: the annotation's default name is made from the converted layer's, and a guide
    /// layer is found by its name.
    name: String,
    /// The scale its symbols and labels are drawn at their size, which their offsets follow.
    reference_scale: Option<f64>,
    /// Its transparency: a wholly transparent layer's features are no obstacles to labels.
    transparency: f32,
    /// Its binding to the time slider, as text (the binding has no comparison of its own).
    time: Option<String>,
    visible: bool,
    scales: (Option<f64>, Option<f64>),
    style: DrawnStyle,
    /// The raster its value mask resolved, because its pixels and mask style cut obstacle footprints.
    raster_mask: Option<DrawnRasterMask>,
    labels: Labeling,
    definition_query: Option<String>,
    /// `None` for the layer converted when it is read in place: its features are those of its
    /// whole source, not the view's, which a read of the view may change meanwhile.
    rows: Option<DrawnRows>,
    /// For the layer converted when it is read in place: the source it was read whole from, and
    /// the fields it listed then. A reload installs another, whose features the placement isn't of.
    opening: Option<(rustgis_map::source::SourceLayer, Vec<Field>)>,
}

/// A hash of the label lock's entries, made without copying them.
fn lock_fingerprint(lock: Option<&[(rustgis_map::symbology::LabelKey, rustgis_map::LockedPlace)]>) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let lock = lock?;
    let mut hasher = std::hash::DefaultHasher::new();
    lock.len().hash(&mut hasher);
    for (key, place) in lock {
        key.hash(&mut hasher);
        place.place.hash(&mut hasher);
        place.callout.map(|[x, y]| (x.to_bits(), y.to_bits())).hash(&mut hasher);
        place.lines.hash(&mut hasher);
    }
    Some(hasher.finish())
}

impl Stamp {
    fn of(s: &Session, id: u32) -> Self {
        let map = s.map();
        let layers = map
            .layers
            .iter()
            .filter(|l| l.id == id || l.raster.is_none())
            .map(|l| {
                let in_place = l.id == id && l.is_streamed();
                Drawn {
                    id: l.id,
                    instance: l.instance_id(),
                    name: l.name.clone(),
                    reference_scale: l.reference_scale,
                    transparency: l.transparency,
                    time: l.time.as_ref().and_then(|t| serde_json::to_string(t).ok()),
                    visible: l.visible,
                    scales: (l.min_scale, l.max_scale),
                    style: DrawnStyle::of(l),
                    raster_mask: DrawnRasterMask::of(map, l),
                    labels: l.labels.clone(),
                    definition_query: l.definition_query.clone(),
                    rows: (!in_place).then(|| DrawnRows {
                        table: l.dataset.features.allocation_key(),
                        rev: l.geometry_rev,
                        #[cfg(not(target_arch = "wasm32"))]
                        changed: None,
                    }),
                    opening: in_place.then(|| l.source.clone().map(|src| (src, l.dataset.fields.clone()))).flatten(),
                }
            })
            .collect();
        Stamp {
            opened: s.opened,
            map: map.instance_id(),
            grids: rustgis_data::raster::crs::grid_generation(),
            view: s.view_size,
            camera: map.camera,
            display: map.label_display,
            lock: lock_fingerprint(map.label_lock.as_deref()),
            project_crs: s.project.coordinate_system,
            time: map.time.clone(),
            groups: map.groups.iter().map(DrawnGroup::of).collect(),
            layers,
        }
    }

    /// On a script's copy, keeps what the layers its lines changed hold ([`ChangedRows`]). Those it
    /// started with are shared with the session it runs for, and need no hash.
    #[cfg(not(target_arch = "wasm32"))]
    fn keep_changed(&mut self, s: &mut Session) -> Result<(), String> {
        let mut kept = std::mem::take(&mut s.row_hashes);
        let done = self.keep_changed_in(s, &mut kept);
        s.row_hashes = kept;
        done
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn keep_changed_in(&mut self, s: &Session, kept: &mut RowHashes) -> Result<(), String> {
        for drawn in &mut self.layers {
            let Some(rows) = &mut drawn.rows else { continue };
            if !s.copied_rows.iter().any(|table| table.ptr_eq(&rows.table)) {
                let l = s.map().layer(drawn.id).ok_or("no such layer")?;
                rows.changed = Some(ChangedRows::of(&l.dataset, kept).map_err(|e| e.to_string())?);
            }
        }
        Ok(())
    }

    /// Whether the map of `s` is the one this was taken of, seen from layer `id`. Rows that can't
    /// be compared are an error of their own, not a changed map.
    fn same_now(&self, s: &mut Session, id: u32) -> Result<bool, String> {
        let now = Stamp::of(s, id);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut kept = std::mem::take(&mut s.row_hashes);
            let same = if self.same(&now, s) { self.same_changed(&now, s, &mut kept) } else { Ok(false) };
            s.row_hashes = kept;
            same.map_err(|e| e.to_string())
        }
        #[cfg(target_arch = "wasm32")]
        Ok(self.same(&now, s))
    }

    /// Whether each layer whose rows aren't shared with this holds the same ones ([`ChangedRows`]).
    #[cfg(not(target_arch = "wasm32"))]
    fn same_changed(&self, now: &Stamp, s: &Session, kept: &mut RowHashes) -> rustgis_data::Result<bool> {
        for (a, b) in self.layers.iter().zip(&now.layers) {
            let (Some(rows), Some(at)) = (&a.rows, &b.rows) else { continue };
            if rows.shared(at) {
                continue;
            }
            let (Some(rows), Some(l)) = (&rows.changed, s.map().layer(b.id)) else { return Ok(false) };
            if !rows.same(&l.dataset, kept)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether all but rows a script changed is the same, which [`Stamp::same_now`] compares last.
    fn same(&self, now: &Stamp, s: &Session) -> bool {
        let rows = |a: &Option<DrawnRows>, b: &Option<DrawnRows>| match (a, b) {
            #[cfg(not(target_arch = "wasm32"))]
            (Some(a), Some(b)) => a.shared(b) || a.told_by_hash(b),
            #[cfg(target_arch = "wasm32")]
            (Some(a), Some(b)) => a.shared(b),
            (None, None) => true,
            _ => false,
        };
        let opening = |a: &Option<(rustgis_map::source::SourceLayer, Vec<Field>)>,
                       b: &Option<(rustgis_map::source::SourceLayer, Vec<Field>)>| {
            match (a, b) {
                (Some((a, fields)), Some((b, at))) => a.same_opening(b) && fields == at,
                (None, None) => true,
                _ => false,
            }
        };
        let raster_mask = |a: &Option<DrawnRasterMask>, b: &Option<DrawnRasterMask>| match (a, b) {
            (Some(a), Some(b)) => a.same(b, self.map, s),
            (None, None) => true,
            _ => false,
        };
        let same_layer = |a: &Drawn, b: &Drawn| {
            let same_instance = a.id == b.id && a.instance == b.instance;
            #[cfg(not(target_arch = "wasm32"))]
            let same_instance = same_instance || super::gp::replayed_layer_matches(s, self.map, a.id, a.instance, b.id, b.instance);
            #[cfg(target_arch = "wasm32")]
            let _ = s;
            same_instance
        };
        #[cfg(not(target_arch = "wasm32"))]
        let map_identity = super::gp::replayed_map_matches(s, self.map, now.map);
        #[cfg(target_arch = "wasm32")]
        let map_identity = self.map == now.map;
        self.opened == now.opened
            && self.grids == now.grids
            && map_identity
            && self.view == now.view
            && self.camera == now.camera
            && self.display == now.display
            && self.lock == now.lock
            && self.project_crs == now.project_crs
            && self.time == now.time
            && self.groups.len() == now.groups.len()
            && self.groups.iter().zip(&now.groups).all(|(a, b)| a.same(b))
            && self.layers.len() == now.layers.len()
            && self.layers.iter().zip(&now.layers).all(|(a, b)| {
                same_layer(a, b)
                    && (a.visible, a.scales) == (b.visible, b.scales)
                    && (&a.name, a.reference_scale, &a.time) == (&b.name, b.reference_scale, &b.time)
                    && a.transparency.to_bits() == b.transparency.to_bits()
                    && a.style == b.style
                    && raster_mask(&a.raster_mask, &b.raster_mask)
                    && a.labels == b.labels
                    && a.definition_query == b.definition_query
                    && rows(&a.rows, &b.rows)
                    && opening(&a.opening, &b.opening)
            })
    }
}

/// What the conversion is made from, taken when the command starts.
struct Given {
    /// The name asked for (trimmed; `None` for the layer's name and " Annotation").
    name: Option<String>,
    scale: f64,
    view_size: (f64, f64),
    paused: bool,
    project_crs: Option<rustgis_data::raster::Crs>,
    limit: usize,
}

impl Given {
    fn of(s: &Session, p: &Value) -> Self {
        Given {
            name: ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).map(String::from),
            scale: s.map().scale(),
            view_size: s.view_size,
            paused: s.map().label_display.paused,
            project_crs: s.project.coordinate_system,
            limit: place_limit(),
        }
    }
}

/// The annotation `labels.convert` makes, built (the features, their classes, the counts of what
/// is said of them) without touching the session, so a thread of its own can build it: landing
/// only adds the layer and says what there is to say.
#[derive(Clone)]
struct Built {
    ds: Dataset,
    labels: Labeling,
    /// The labelled layer's name, scale range and system.
    layer: String,
    scales: (Option<f64>, Option<f64>),
    system: (rustgis_data::raster::Crs, Option<rustgis_data::raster::Crs>),
    paused: bool,
    too_many: bool,
    scale: f64,
    view_size: (f64, f64),
    cut: usize,
    flattened: usize,
    /// Labels moved along their lines, made upright beside them; and of those, the ones the view didn't
    /// place, on their lines instead.
    unslid: usize,
    unslid_onto: usize,
    repeated: usize,
    not_placed: usize,
    kept_callouts: usize,
    lost_callouts: usize,
    lost_dots: usize,
    astray: usize,
    unplaced: usize,
    unplaced_features: usize,
    /// Why the annotation stayed in longitude/latitude, when it did.
    held: Option<String>,
    /// What a whole read of a layer read in place couldn't read.
    unread: Option<super::whole::Unread>,
}

/// What `labels.convert` prepares on a thread of its own: the annotation built from the features
/// of a layer read in place (all of its source's) and from where the map places the labels, for
/// the command to take as it lands when the map and the view are still the ones it was prepared
/// for.
#[derive(Clone)]
struct ConvertAhead {
    stamp: Stamp,
    /// The name asked for, as the annotation is named by it.
    asked: Option<String>,
    built: Result<Built, String>,
    /// The systems its thread converted through by an approximate transformation, said where it
    /// lands as for a conversion made there.
    approximated: Vec<(String, String)>,
    /// Annotation layer id and instance recorded when run on a script/model copy so replay binds
    /// downstream commands to the live annotation layer (#4956).
    #[cfg(not(target_arch = "wasm32"))]
    created_layer: Option<(u32, u64)>,
}

/// The key the preparation of the conversion of `l` is taken by.
fn convert_key(l: &Layer) -> String {
    format!("labels.convert:{}", l.instance_id())
}

/// Layer `live` holding all of its source's features `ds`, shown on the map as the live layer is
/// (for moved labels' places, [`Dataset::shown_in`]).
fn whole_copy(live: &Layer, mut ds: Dataset) -> Layer {
    let mut copy = live.clone();
    ds.shown_in = copy.dataset.shown_in;
    copy.dataset = ds;
    copy.source = None;
    copy
}

/// The conversion's preparation, made on a thread of its own with progress and Cancel: a layer
/// read in place read whole, its labels placed by drawing a frame of the map's vector layers
/// (`map`, a copy made when the command started), and the annotation built from them.
fn prepare_placing(
    map: Option<rustgis_map::Map>,
    (id, given): (u32, Given),
    pending: Option<super::whole::Pending>,
    stamp: Stamp,
    refused: Option<&'static str>,
) -> ConvertAhead {
    // No map when the layer had no label text or the view was tilted, refused where the command
    // lands (or if the layer or view changed by then): nothing to read or place for it.
    let Some(map) = map else {
        let why = refused.unwrap_or("the view is tilted");
        return ConvertAhead {
            stamp,
            asked: given.name,
            built: Err(why.into()),
            approximated: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            created_layer: None,
        };
    };
    // What this thread converted before isn't this preparation's.
    let _ = rustgis_data::raster::crs::take_converted();
    let whole = pending.map(super::whole::Pending::read);
    let drawn = match (map.layer(id), whole) {
        (None, _) => Err("no such layer".to_string()),
        // The command says why it failed where it lands.
        (_, Some((_, _, Err(e)))) => Err(e),
        (Some(live), Some((_, _, Ok((ds, unread))))) => {
            Ok((whole_copy(live, ds), Some(super::whole::Unread::of(live.name.clone(), unread))))
        }
        (Some(live), None) => Ok((live.clone(), None)),
    };
    let built = drawn.and_then(|(l, unread)| {
        let placed = place(map, given.view_size, &l, given.limit)?;
        build(&l, &given, placed, unread)
    });
    let approximated = rustgis_data::raster::crs::take_approximated();
    ConvertAhead {
        stamp,
        asked: given.name,
        built,
        approximated,
        #[cfg(not(target_arch = "wasm32"))]
        created_layer: None,
    }
}

fn prepare_convert(s: &mut Session, p: &Value, ctx: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    let id = s.layer_id(p)?;
    let layer = s.map().layer(id).ok_or("no such layer")?;
    // A layer with no label text or a tilted view prepares nothing, but still goes through the
    // thread: a queued command whose labels are configured or whose view is no longer tilted when
    // it lands is refused as changed, rather than placing its labels on the app's thread.
    let refused = if !has_label_text(layer, s.map().scale()) {
        Some("the layer has no label field")
    } else if refused_tilted(s) {
        Some("the view is tilted")
    } else {
        None
    };
    let pending = if refused.is_some() { None } else { super::whole::Pending::of(layer) };
    let (stamp, map) = (Stamp::of(s, id), refused.is_none().then(|| s.map().detached()));
    let given = Given::of(s, p);
    let work = Some(super::reads::ahead(ctx.name, convert_key(layer), move || prepare_placing(map, (id, given), pending, stamp, refused)));
    Ok(super::reads::Preparation { work, source: layer.source.clone(), ..Default::default() })
}

/// The streamed layers of `map` with at least one visible label class drawn at `camera`'s scale
/// (and viewing distance for `view_height`, when given) that read the view's rows.
pub fn labelled_sources<'a>(
    map: &'a rustgis_map::Map,
    camera: &rustgis_map::Camera,
    view_height: Option<f64>,
) -> impl Iterator<Item = (&'a Layer, &'a rustgis_map::source::SourceLayer)> {
    let ground_res = map.ground_res_at(camera);
    let scale = ground_res / rustgis_geom::PIXEL_M;
    let distance = view_height.map(|h| rustgis_render::viewing_distance(ground_res, h));
    map.layers
        .iter()
        .filter(move |l| map.draws_at(l, scale))
        .filter(move |l| {
            l.labels.enabled
                && l.labels.in_order().any(|c| {
                    c.visible
                        && distance.map_or_else(
                            || c.min_scale.is_none_or(|m| scale <= m) && c.max_scale.is_none_or(|m| scale >= m),
                            |d| c.in_range(scale, d),
                        )
                })
        })
        .filter_map(|l| l.source.as_ref().filter(|s| s.chunk_source().is_none()).map(|s| (l, s)))
}

/// The labelled layers of `drawn`, drawn at `camera`'s scale (and viewing distance for
/// `view_height`, when given), that lacked rows: the rows read for the view still on their way,
/// their read failed, or a sample of the view. A lock taken from it has no label for the rows they
/// bring later. (A layer drawn from its whole file is never a sample while its labels are drawn.)
/// Judged on the copy as it was drawn, not the live map, which may have moved on.
pub fn labels_still_loading(drawn: &rustgis_map::Map, camera: &rustgis_map::Camera, view_height: Option<f64>) -> Vec<String> {
    labelled_sources(drawn, camera, view_height)
        .filter(|(_, s)| s.is_pending() || s.error.is_some() || s.has_failed_window() || s.sampled().is_some())
        .map(|(l, _)| l.name.clone())
        .collect()
}

/// Registers undoable label styling, placement and manual moves, plus map display controls.
pub fn commands() -> Vec<C> {
    vec![
        C::new("labels.lock", "Lock", "Labeling › Map Labeling", |s, p| {
            let map = s.map_mut();
            let d = &mut map.label_display;
            d.locked = b(p, "on").unwrap_or(!d.locked);
            let locked = d.locked;
            // Unlocked, the lock goes at once: a frame drawn without it (tilted, or on a copy of
            // the map) would otherwise leave it to come back when Lock is turned on again (#4607).
            if !locked {
                map.label_lock = None;
                map.label_lock_line_anchors.clear();
            }
            Ok(json!({"locked": locked}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .view()
        .params(r#"{"on"?: bool}"#),
        C::new("labels.pause", "Pause", "Labeling › Map Labeling", |s, p| {
            let d = &mut s.map_mut().label_display;
            d.paused = b(p, "on").unwrap_or(!d.paused);
            Ok(json!({"paused": d.paused}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .view()
        .params(r#"{"on"?: bool}"#),
        C::new("labels.viewUnplaced", "View Unplaced", "Labeling › Map Labeling", |s, p| {
            let d = &mut s.map_mut().label_display;
            d.show_unplaced = b(p, "on").unwrap_or(!d.show_unplaced);
            Ok(json!({"showUnplaced": d.show_unplaced}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .view()
        .params(r#"{"on"?: bool}"#),
        super::label_report::command(),
        C::new("labels.fonts", "Label Fonts", "View › Windows › Labeling", |_, p| {
            // The families a font picker lists, those containing `search` (in any case) if given.
            // While the app is still indexing them (commands run on its UI thread), none yet,
            // and `indexing` says so: asking again later lists them.
            let search = ps(p, "search").map(str::to_lowercase).unwrap_or_default();
            let Some(all) = crate::render::families::available() else { return Ok(json!({"fonts": [], "indexing": true})) };
            let fonts: Vec<&str> =
                all.iter().filter(|f| f.listed && f.name.to_lowercase().contains(&search)).map(|f| f.name.as_str()).collect();
            Ok(json!({"fonts": fonts}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .view()
        .params(r#"{"search"?: text in the family name} → {"fonts": [the installed font families, by name], "indexing"?: true (still being indexed: none listed yet)}"#),
        C::new("labels.convert", "Convert To Annotation", "Labeling › Map Labeling", convert).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(crate::OnACopy::UnlessItTouchesFiles)
            .scoped_read(crate::ScopedRead::Native)
            .read_ahead("Convert To Annotation", true, prepare_convert)
            .inputs(super::whole::read_inputs)
        .when(need_feature_layer)
            .params(r#"{"layer"?, "name"?: string}"#),
        C::new("labels.scaleRange", "Label Visibility Range", "Labeling › Label Range", scale_range).roles(&[]).effects(crate::policy::Effects::NONE)
            .inputs(super::Inputs::single_layer)
        .when(need_feature_layer)
            .params(r#"{"layer"?, "class"?: name (none: the Default class, by whatever name it has), "min"?: scale|null (out beyond), "max"?: scale|null (in beyond), "clear"?: bool (clears the scale and distance limits, as Clear Limits does)}"#),
        C::new("labels.distanceRange", "Label Distance Range", "Labeling › Label Range", distance_range).roles(&[]).effects(crate::policy::Effects::NONE)
            .inputs(super::Inputs::single_layer)
        .when(need_feature_layer)
            .params(r#"{"layer"?, "class"?: name (none: the Default class, by whatever name it has), "closest"?: metres|null, "farthest"?: metres|null, "clear"?: bool}"#),
        C::new("labels.placement", "Label Placement", "Labeling › Label Placement", |s, p| {
            let pos = match ps(p, "position") {
                Some(code) => Some(LabelPlacement::from_code(code).ok_or_else(|| format!("unknown placement '{code}'"))?),
                // A position that isn't a placement name is refused, not dropped for the others (null:
                // none, as for the other keys).
                None if p.get("position").is_some_and(|v| !v.is_null()) => return Err("position must be a placement name".into()),
                None if ["offset", "repeat", "lineOffset", "overrun", "otherPositions", "stack", "minSize", "showAll", "weight", "priorityField", "priorityReversed", "obstacleWeight", "clearance", "removeDuplicates", "callout", "repel", "lineStyle", "to", "side", "fit", "abbreviations", "guide"]
                    .iter()
                    .any(|k| p.get(k).is_some()) =>
                {
                    None
                }
                None => {
                    return Err("position is required (or an offset, a repeat, a lineOffset, an overrun, otherPositions, stack, minSize, showAll, a weight, a priorityField, priorityReversed, an obstacleWeight, a clearance, removeDuplicates, a callout, repel, a lineStyle, to, side, fit, abbreviations or a guide)".into());
                }
            };
            // Along a line placed curved, the label fitted to the room the line gives (#2265).
            let fit = match p.get("fit") {
                None => None,
                Some(Value::Null) => Some(LabelFit::Off),
                Some(v) => Some(serde_json::from_value::<LabelFit>(v.clone()).map_err(|_| "fit must be \"auto\" or \"off\"")?),
            };
            // The words it abbreviates when it doesn't fit (null or {}: the built-in list alone).
            let abbreviations = match p.get("abbreviations") {
                None => None,
                Some(Value::Null) => Some(std::collections::BTreeMap::new()),
                Some(Value::Object(o)) => {
                    let mut kept = std::collections::BTreeMap::new();
                    for (word, short) in o {
                        let short = short.as_str().filter(|s| rustgis_map::symbology::is_abbreviation(word, s)).ok_or_else(|| {
                            format!(
                                "abbreviations: {word:?} must be one word abbreviated to a text, each at most {} characters",
                                rustgis_map::symbology::MAX_ABBREVIATION_CHARS
                            )
                        })?;
                        kept.insert(word.clone(), short.to_owned());
                    }
                    if kept.len() > rustgis_map::symbology::MAX_ABBREVIATIONS {
                        return Err(format!("abbreviations: at most {} words", rustgis_map::symbology::MAX_ABBREVIATIONS));
                    }
                    Some(kept)
                }
                Some(_) => return Err("abbreviations must be an object of words and their abbreviations, as {\"Creek\": \"Cr.\"}".into()),
            };
            let offset = match p.get("offset") {
                None => None,
                Some(o) => Some(label_offset(o).ok_or("offset must be [right, down] in points")?),
            };
            // Along a line, a label every so many points (null or 0: the one at its middle).
            let repeat = match p.get("repeat") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(v) => match number(v) {
                    Some(0.0) => Some(None),
                    Some(r) if r > 0.0 => Some(rustgis_map::symbology::label_repeat(r)),
                    _ => return Err("repeat must be a number of points, or 0 or null for none".into()),
                },
            };
            // Along a line, how far from it (points, above it as the text reads; negative: below).
            let line_offset = match p.get("lineOffset") {
                None => None,
                Some(Value::Null) => Some(0.0),
                Some(v) => Some(number(v).ok_or("lineOffset must be a number of points (negative: below the line), or 0 or null for on it")?),
            };
            // A distance outside the range is brought within it, and says so once the layer is known.
            let line_offset_asked = line_offset.filter(|d| !rustgis_map::symbology::LABEL_OFFSET.contains(d));
            let line_offset = line_offset.map(rustgis_map::symbology::label_line_offset);
            // Along a line, how far past its ends the text may run (points; null: about three quarters of its text size).
            let overrun = match p.get("overrun") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(v) => Some(Some(number(v).ok_or("overrun must be a number of points from 0 to 200, or null for the usual overrun")?)),
            };
            let overrun_asked = overrun.flatten().filter(|d| !rustgis_map::symbology::LABEL_OVERRUN.contains(d));
            let overrun = overrun.map(|o| o.and_then(rustgis_map::symbology::label_overrun));
            // Where labels compete, the heavier class's wins (#2803): 0 to 10, null back to 5. A
            // number out of range or a fraction is held to a whole one, and says so.
            let weight = match p.get("weight") {
                None => None,
                Some(Value::Null) => Some(f64::from(rustgis_map::symbology::DEFAULT_LABEL_WEIGHT)),
                Some(v) => Some(number(v).ok_or("weight must be a number from 0 to 10 (null: 5)")?),
            };
            let weight_asked = weight.filter(|w| w.fract() != 0.0 || !rustgis_map::symbology::LABEL_WEIGHT.contains(w));
            let weight = weight.map(rustgis_map::symbology::label_weight);
            // How much labels keep off the layer's points, lines or polygons (#3526, #3613, #3675,
            // step 5c of #995): 0 to 10, null back to 0. A number out of range or a fraction is held to a whole
            // one, and says so.
            let obstacle = match p.get("obstacleWeight") {
                None => None,
                Some(Value::Null) => Some(0.0),
                Some(v) => Some(number(v).ok_or("obstacleWeight must be a number from 0 to 10 (0 or null: none)")?),
            };
            let obstacle_asked = obstacle.filter(|w| w.fract() != 0.0 || !rustgis_map::symbology::LABEL_WEIGHT.contains(w));
            let obstacle = obstacle.map(rustgis_map::symbology::label_weight);
            // The room its labels keep free of other labels (#2828): 0 to 100 points, null back to
            // 2. A number out of range is held to it, and says so.
            let clearance = match p.get("clearance") {
                None => None,
                Some(Value::Null) => Some(f64::from(rustgis_map::symbology::DEFAULT_LABEL_CLEARANCE)),
                Some(v) => Some(number(v).ok_or("clearance must be a number of points from 0 to 100 (null: 2)")?),
            };
            let clearance_asked = clearance.filter(|c| !rustgis_map::symbology::LABEL_CLEARANCE.contains(c));
            let clearance = clearance.map(rustgis_map::symbology::label_clearance);
            // Duplicates removed within so far (#2847): 1 to 2000 points, false or null off. A
            // number out of range is held to it, and says so.
            let remove_duplicates = match p.get("removeDuplicates") {
                None => None,
                Some(Value::Null | Value::Bool(false)) => Some(None),
                Some(v) => Some(Some(number(v).ok_or("removeDuplicates must be a number of points from 1 to 2000 (false or null: off)")?)),
            };
            let duplicates_asked = remove_duplicates.flatten().filter(|d| !rustgis_map::symbology::LABEL_DUPLICATES.contains(d));
            let remove_duplicates = remove_duplicates.map(|d| d.map(rustgis_map::symbology::label_duplicates));
            // Every label shown, over the others where they crowd.
            let show_all = match p.get("showAll") {
                None => None,
                Some(v) => Some(v.as_bool().ok_or("showAll must be true or false")?),
            };
            // Callouts: on (true: its longest line as it was, or the default), on with this
            // longest line (points), or off (false, 0 or null).
            enum Callout {
                Off,
                On,
                Reach(f32),
            }
            let callout = match p.get("callout") {
                None => None,
                Some(Value::Null | Value::Bool(false)) => Some(Callout::Off),
                Some(Value::Bool(true)) => Some(Callout::On),
                Some(v) => match number(v) {
                    Some(0.0) => Some(Callout::Off),
                    Some(r) if r > 0.0 => Some(rustgis_map::symbology::callout_reach(r).map_or(Callout::Off, Callout::Reach)),
                    _ => return Err("callout must be true or false, or its longest line in points".into()),
                },
            };
            // Crowded labels moved apart together (#4528): on (true: as set before, or the defaults),
            // on with these settings over those, or off (false or null).
            let repel = p.get("repel").map(repel_setting).transpose()?;
            // How the line of a label either moved meets its name (#4825; null: simple).
            let line_style = match p.get("lineStyle") {
                None => None,
                Some(Value::Null) => Some(CalloutStyle::Simple),
                Some(v) => Some(serde_json::from_value::<CalloutStyle>(v.clone()).map_err(|_| "lineStyle must be \"simple\" or \"underline\"")?),
            };
            // A length outside the range is brought within it, and says so.
            let callout_note = match (&callout, p.get("callout").and_then(number)) {
                (Some(Callout::Reach(kept)), Some(asked)) if !rustgis_map::symbology::CALLOUT_REACH.contains(&asked) => {
                    Some(format!("callout length {asked} points adjusted to {kept} (callouts are 5 to 500 points long)"))
                }
                _ => None,
            };
            // A label tries other places when its own is taken: round its point (#1011), or along
            // its line (#1187).
            let others = match p.get("otherPositions") {
                None => None,
                Some(Value::Bool(on)) => Some(*on),
                Some(_) => return Err("otherPositions must be true or false".into()),
            };
            // A point's or a polygon's label that fits nowhere on one line tries its places on two
            // (#3779, #3849).
            let stack = match p.get("stack") {
                None => None,
                Some(Value::Null) => Some(false),
                Some(Value::Bool(on)) => Some(*on),
                Some(_) => return Err("stack must be true or false".into()),
            };
            // A point's label that fits nowhere at its size tries smaller ones down to this (#3898):
            // null off. (None: not given; Some(None): null; Some(Some(size)): a size.)
            let min_size = match p.get("minSize") {
                None => None,
                Some(Value::Null) => Some(None),
                Some(v) => Some(Some(
                    number(v)
                        .filter(|n| rustgis_map::symbology::LABEL_SIZE.contains(n))
                        .and_then(rustgis_map::symbology::label_min_size)
                        .ok_or("minSize must be a number of points from 4 to 72 (null: off)")?,
                )),
            };
            let to = square_to(s, p)?;
            let side = match p.get("side") {
                None => None,
                Some(v) => Some(serde_json::from_value::<SquareSide>(v.clone()).map_err(|_| "side must be \"away\", \"left\" or \"right\"")?),
            };
            // `to: null`: this call takes the line away.
            let clears = matches!(to, Some(None));
            let id = s.layer_id(p)?;
            let layer = s.map().layer(id).ok_or("no such layer")?;
            let held = held_geometries(layer);
            let (points, lines, polygons) = held;
            // On a layer with nothing that can be an obstacle it would do nothing; off is taken anywhere.
            // The rule is the layer's, shared with the Labeling pane's row.
            if obstacle.is_some_and(|w| w > 0) && !layer.takes_obstacle_weight() {
                return Err(if layer.graphics {
                    "obstacleWeight isn't for a graphics layer: its elements are no obstacle"
                } else if !points && !lines && !polygons {
                    "obstacleWeight is for layers with points, lines or polygons"
                } else {
                    "obstacleWeight isn't for a cluster or heat map layer: it draws none of its features as they are"
                }
                .into());
            }
            let guide = label_guide(s, p, s.map().layer(id).ok_or("no such layer")?)?;
            let (priority, priority_note) = label_priority(s.map().layer(id).ok_or("no such layer")?, p)?;
            let reversed = match p.get("priorityReversed") {
                None => None,
                Some(Value::Null) => Some(false),
                Some(Value::Bool(on)) => Some(*on),
                Some(_) => return Err("priorityReversed must be true or false".into()),
            };
            // A repeat or line offset given where it does nothing (not along a line), kept for
            // when the class is placed along one, and said (#2639).
            let mut unused: Vec<&str> = Vec::new();
            // Stacking or a minimum size asked of a class that shows all its labels, each at its own
            // place and size (#3779, #3898).
            let (mut shows_all, mut shows_all_least, mut repels_none, mut no_lines) = (false, false, false, false);
            let done = with_labels(s, p, |labels| {
                // The layer's, whatever class is named.
                if let Some(w) = obstacle {
                    labels.obstacle_weight = w;
                }
                let c = class_in(labels, p)?;
                if let Some(pos) = pos {
                    c.placement = pos;
                }
                if let Some(to) = to {
                    // (A new layer keeps the side asked before.)
                    let kept = c.square_to.as_ref().map(|o| o.side);
                    c.square_to = to.map(|t| SquareTo { side: kept.unwrap_or(t.side), ..t });
                }
                if let Some(side) = side {
                    c.square_to.as_mut().ok_or("side needs a line to be square to: to {\"layer\"}")?.side = side;
                }
                // Asked for, or its line taken away, without a line to be square to: refused. (A
                // class saved so, its line unread, is labelled as auto; edits that touch neither
                // are taken.)
                if c.placement == LabelPlacement::Perpendicular && c.square_to.is_none() && (pos.is_some() || clears) {
                    return Err("perpendicular needs a line layer to be square to: to {\"layer\", \"within\"?}".into());
                }
                if let Some(on) = others {
                    c.other_positions = on;
                }
                if let Some(on) = stack {
                    c.stack = on;
                }
                if let Some(least) = min_size {
                    c.min_size = least;
                }
                if let Some(o) = offset {
                    c.offset = o;
                }
                if let Some(r) = repeat {
                    c.repeat = r;
                }
                if let Some(d) = line_offset {
                    c.line_offset = d;
                }
                if let Some(o) = overrun {
                    c.overrun = o;
                }
                if let Some(a) = show_all {
                    c.show_all = a;
                }
                if let Some(w) = weight {
                    c.weight = w;
                }
                if let Some(by) = priority {
                    c.priority = by;
                    // (Off, it leaves no order for the next one to take.)
                    c.priority_reversed &= c.priority.is_some();
                }
                if let Some(on) = reversed {
                    if on && c.priority.is_none() {
                        return Err("priorityReversed needs a priorityField".into());
                    }
                    c.priority_reversed = on;
                }
                if let Some(r) = clearance {
                    c.clearance = r;
                }
                if let Some(d) = remove_duplicates {
                    c.remove_duplicates = d;
                }
                if let Some(f) = fit {
                    c.fit = f;
                }
                if let Some(g) = guide.clone() {
                    c.guide = g;
                }
                // Square to its line or along a guide, not both: the guide would do nothing.
                if c.guide.is_some() && c.placement == LabelPlacement::Perpendicular && (pos.is_some() || guide.is_some()) {
                    return Err("a perpendicular label is square to its line, so it takes no guide: guide null, or another position".into());
                }
                if let Some(a) = abbreviations.clone() {
                    c.abbreviations = a;
                }
                match callout {
                    Some(Callout::Off) => c.callout = None,
                    Some(Callout::On) => c.callout = Some(c.callout.unwrap_or(rustgis_map::symbology::DEFAULT_CALLOUT)),
                    Some(Callout::Reach(r)) => c.callout = Some(r),
                    None => {}
                }
                if let Some(r) = &repel {
                    c.repel = r.applied(c.repel)?;
                }
                if let Some(style) = line_style {
                    c.line_style = style;
                    no_lines = !style.is_simple() && c.callout.is_none() && c.repel.is_none();
                }
                // Asked of the class as this call leaves it, so a position or a repeat given with
                // it counts. On where it would do nothing is refused; off is taken anywhere.
                if others == Some(true) && !tries_other_places(held, c) {
                    return Err("otherPositions is for points, for polygons whose labels aren't curved or along a guide, and for lines placed parallel or curved without a repeat".into());
                }
                if stack == Some(true) && !(points || polygons) {
                    return Err("stack is for points and polygons".into());
                }
                if min_size.flatten().is_some() && !(points || polygons) {
                    return Err("minSize is for points and polygons".into());
                }
                if repel.as_ref().is_some_and(|r| !matches!(r, Repel::Off)) && !(points || polygons) {
                    return Err("repel is for points and polygons".into());
                }
                repels_none = c.repel.is_some()
                    && (c.show_all || c.remove_duplicates.is_some())
                    && (repel.is_some() || show_all == Some(true) || remove_duplicates.flatten().is_some());
                shows_all = c.stack && c.show_all && (stack == Some(true) || show_all == Some(true));
                shows_all_least = c.min_size.is_some() && c.show_all && (min_size.flatten().is_some() || show_all == Some(true));
                if !(lines && c.placement.along_line()) {
                    if repeat.is_some_and(|r| r.is_some()) {
                        unused.push("repeat");
                    }
                    if line_offset.is_some_and(|d| d != 0.0) {
                        unused.push("lineOffset");
                    }
                    if overrun.is_some_and(|o| o.is_some()) {
                        unused.push("overrun");
                    }
                }
                Ok(())
            })?;
            if shows_all {
                let name = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
                s.notify_text(
                    NoticeText::format(
                        "{name}: stacking is set, but it does nothing while the class shows all labels",
                        [("name", name.into())],
                    ),
                    false,
                );
            }
            if shows_all_least {
                let name = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
                s.notify_text(
                    NoticeText::format(
                        "{name}: minSize kept, but it does nothing while the class shows all labels",
                        [("name", name.into())],
                    ),
                    false,
                );
            }
            if repels_none {
                let name = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
                s.notify_text(
                    NoticeText::format(
                        "{name}: repel kept, but it does nothing while the class shows all labels or removes duplicates",
                        [("name", name.into())],
                    ),
                    false,
                );
            }
            if no_lines {
                let name = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
                s.notify_text(
                    NoticeText::format(
                        "{name}: lineStyle kept, but it does nothing while callout and repel are both off",
                        [("name", name.into())],
                    ),
                    false,
                );
            }
            if !unused.is_empty() {
                let name = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
                s.notify_text(
                    NoticeText::format(
                        "{name}: {keys} kept, but it does nothing here: it places only labels along a line (parallel or curved) where the layer has lines",
                        [("name", name.into()), ("keys", unused.join(" and ").into())],
                    ),
                    false,
                );
            }
            if let Some(note) = priority_note {
                s.notify_text(note, false);
            }
            if let Some(note) = callout_note {
                s.notify(note, false);
            }
            // A distance outside the range is brought within it, and says so.
            if let Some(asked) = p.pointer("/to/within").and_then(number).filter(|w| !rustgis_map::symbology::SQUARE_WITHIN.contains(w)) {
                let kept = rustgis_map::symbology::square_within(asked);
                s.notify(format!("within {asked} points adjusted to {kept} (a perpendicular label's line is 1 to 500 points away)"), false);
            }
            if let Some(asked) = overrun_asked {
                let name = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
                let kept = rustgis_map::symbology::label_overrun(asked).unwrap_or_default();
                let asked = if asked.abs() < 1e6 { asked.to_string() } else { format!("{asked:e}") };
                s.notify_text(
                    NoticeText::format(
                        "{name}: overrun {asked} points adjusted to {kept} (a label runs from 0 to 200 points past its line's ends)",
                        [("name", name.into()), ("asked", asked.into()), ("kept", kept.to_string().into())],
                    ),
                    false,
                );
            }
            if let Some(asked) = line_offset_asked {
                let name = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
                let kept = rustgis_map::symbology::label_line_offset(asked);
                // A huge value in short (1e308, not its 309 digits).
                let asked = if asked.abs() < 1e6 { asked.to_string() } else { format!("{asked:e}") };
                s.notify_text(
                    NoticeText::format(
                        "{name}: lineOffset {asked} points adjusted to {kept} (a label sits at most 200 points above or below its line)",
                        [("name", name.into()), ("asked", asked.into()), ("kept", kept.to_string().into())],
                    ),
                    false,
                );
            }
            if let Some(asked) = weight_asked {
                let name = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
                let kept = rustgis_map::symbology::label_weight(asked);
                let asked = if asked.abs() < 1e6 { asked.to_string() } else { format!("{asked:e}") };
                s.notify_text(
                    NoticeText::format(
                        "{name}: weight {asked} adjusted to {kept} (a label's weight is a whole number from 0 to 10)",
                        [("name", name.into()), ("asked", asked.into()), ("kept", kept.to_string().into())],
                    ),
                    false,
                );
            }
            if let Some(asked) = obstacle_asked {
                let name = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
                let kept = rustgis_map::symbology::label_weight(asked);
                let asked = if asked.abs() < 1e6 { asked.to_string() } else { format!("{asked:e}") };
                s.notify_text(
                    NoticeText::format(
                        "{name}: obstacleWeight {asked} adjusted to {kept} (an obstacle weight is a whole number from 0 to 10)",
                        [("name", name.into()), ("asked", asked.into()), ("kept", kept.to_string().into())],
                    ),
                    false,
                );
            }
            if let Some(asked) = clearance_asked {
                let name = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
                let kept = rustgis_map::symbology::label_clearance(asked);
                let asked = if asked.abs() < 1e6 { asked.to_string() } else { format!("{asked:e}") };
                s.notify_text(
                    NoticeText::format(
                        "{name}: clearance {asked} adjusted to {kept} (a label's clearance is from 0 to 100 points)",
                        [("name", name.into()), ("asked", asked.into()), ("kept", kept.to_string().into())],
                    ),
                    false,
                );
            }
            if let Some(asked) = duplicates_asked {
                let name = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
                let kept = rustgis_map::symbology::label_duplicates(asked);
                let asked = if asked.abs() < 1e6 { asked.to_string() } else { format!("{asked:e}") };
                s.notify_text(
                    NoticeText::format(
                        "{name}: removeDuplicates {asked} adjusted to {kept} (duplicates are removed within 1 to 2000 points)",
                        [("name", name.into()), ("asked", asked.into()), ("kept", kept.to_string().into())],
                    ),
                    false,
                );
            }
            Ok(done)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .inputs(super::Inputs::single_layer)
        .when(need_feature_layer)
        .params(
            r#"{"layer"?, "class"?: name (none: the Default class, by whatever name it has), "position"?: "auto"|"center"|"above"|"below"|"left"|"right"|"aboveRight"|"aboveLeft"|"belowRight"|"belowLeft"|"parallel" (along a line, straight)|"curved" (along a line, following its bends)|"perpendicular" (a point's, square to the nearest line of `to`, starting at the point; none that near: as auto) (required without offset, repeat, lineOffset, overrun, otherPositions, stack, minSize, showAll, weight, priorityField, priorityReversed, obstacleWeight, clearance, removeDuplicates, callout, repel, lineStyle, to, side, fit, abbreviations or guide), "to"?: {"layer": a line or polygon layer's name, "within"?: points (1 to 500; 20)} | null, "side"?: "away" (the side of the line the point isn't on; the default)|"left"|"right" (as the line runs), "offset"?: [right, down] points (-200 to 200 each) the label moves from where its position puts it ([0, 0]: none; perpendicular: [out along the normal, down as the text reads]; a label along a line isn't moved), "repeat"?: points (10 to 10000) between a line's labels, spaced out from the one at its middle, at most 32 a line (0 or null: the one at its middle; parallel and curved only), "lineOffset"?: points (-200 to 200) between a line and its label's nearest edge, above the line as the text reads, negative below it (0 or null: on the line; parallel and curved only), "overrun"?: points (0 to 200) a label may run past each end of its line (null: about three quarters of its text size; parallel and curved only), "otherPositions"?: bool (a label whose place is taken tries others: a point's round the point, corners first; a line's along the line, nearest its middle first, placed parallel or curved without a repeat; a polygon's goes first where its shape fits best inside it, then where it goes without this; then, if its text fits the box of the polygon on the screen, up to 16 places further inside, a text box from the first and then two, corners first, where all of it is inside and in view, or else round that box, corners first; true is refused for any other line label, and on polygons for a curved label or one along a guide), "stack"?: bool (points and polygons: a label that fits nowhere on one line tries the same places with its text on two, broken at the space that leaves the longer line shortest in characters, its lines aligned by labels.style's lineAlign, further inside a polygon only where both lines are inside it; before that a polygon's goes to the first free place where all its text is inside the polygon on one line, or else on two, even with nothing in its way; not text of one word or already on lines, a label moved by hand, square to a line or following a guide or curve, a polygon's turned by its angle expression, or with showAll; false or null: off), "minSize"?: 4 to 72, in points like labels.style's size, so it scales with the labels where a reference scale does (points and polygons: a label that fits nowhere at its size tries every place again, further inside a polygon too, at up to three smaller sizes, spread evenly down to this one, on one line and then, with stack, on two at each; a label already this small or smaller keeps its size; not a label moved by hand, square to a line or following a guide or curve, a polygon's turned by its angle expression, or with showAll; null: off), "fit"?: "auto"|"off" (curved along a line: "auto" abbreviates a name that can't follow the line, sets one longer than a third of it on its straightest stretch, and spreads one over labels.style's stretch of a line more than three times its length; "off" or null: as placed), "abbreviations"?: {word: abbreviation} (whole words a fitted label puts short, ignoring case, over the built-in English, Portuguese and Spanish list, as {"Creek": "Cr.", "Córrego": "Cór."}; null or {}: the built-in list alone), "showAll"?: bool (every label drawn, over the others where they crowd), "weight"?: 0 to 10 (where labels compete for a place, the heavier class's wins, whatever its layer's place; equal weights: the layer above, then the class listed first; a fraction rounded; null: 5), "priorityField"?: expression|null (what ranks the class's own labels where they compete: a field's name, as "population", or an expression; the higher number wins, whatever the rows' order, and a feature without a number comes after those with one; among one class's labels only, after the weight, the layer and the class; it leaves no label out; null or "": none), "priorityReversed"?: bool (the lower number wins, as for a road's class; needs a priorityField; null: false), "obstacleWeight"?: 0 to 10 (the layer's, for layers with points, lines or polygons, whatever class is named: a label whose class's weight isn't above it isn't placed over one of the layer's points, lines or polygons, their outlines and the fill where it is drawn, holes aside (an extruded polygon's roof counts only while it isn't raised further than its edge reaches; on the globe polygons are flat), its own feature's aside; labels moved by hand go where they were put; a fraction rounded; 0 or null: no obstacle), "clearance"?: points (1/96 inch, a symbol's, not the text's; 0 to 100: the room the class's labels keep free of other labels, two labels keeping both their clearances apart; null: 2), "removeDuplicates"?: points (1/96 inch, a symbol's, not the text's; 1 to 2000: a label is left out within this distance of one placed before it for another feature of its layer and class with the same text; a label moved by hand always shows; false or null: off), "callout"?: true|false|points (1/96 inch, a symbol's, not the text's; 5 to 500: a label crowded off its spot moves to a free one nearby, a line drawn back to its feature at most this long; true keeps its length, or 40; false, 0 or null: none; not labels along a line or with an icon), "repel"?: true|false|{"boxPadding"?: 0 to 50 (2), "pointPadding"?: 0 to 50 (1), "direction"?: "both"|"x"|"y" (both), "maxOverlaps"?: 0 to 1000|null (10; null: no limit), "minSegment"?: 0 to 500 (4), "maxIterations"?: 1 to 10000 (2000), "breaks"?: 1 to 3 (3)} (points and polygons, lengths in points of 1/96 inch, a symbol's, a value out of its range refused: after the other labels are placed, the labels of classes that repel left out or put at another of their positions, and those round them, are moved apart together from their own places, pushed off the labels, the points of other labelled features and the obstacles they overlap and pulled back, in counted steps, so the same view gives the same labels; kept only where that shows more of them; boxPadding: the room two of them keep between them, besides their clearances; pointPadding: more room off the other points; direction "x" or "y": moved along that axis only; a label crowded where it starts by more than maxOverlaps others (labels, points and parts of obstacles; a turned or curved label once for each piece met) is left out, unless it was placed without this; a line joins a label moved off its own place to its point (a polygon's label point) when it ends farther than minSegment from it, or from 1 point away where the class has callouts; breaks: the most lines a name may be broken into, at its spaces, where that leaves it nearer its point or clear of others (1: none); an object sets its keys over the settings the class has, or over the defaults; true or {} turns it on with those; not a label turned, curved, moved by hand or made smaller or stacked to fit, or with showAll or removeDuplicates; false or null: off), "lineStyle"?: "simple"|"underline" (how the line of a label moved by callout or repel, or by hand in a class with callout, meets its name: "simple" or null: it ends by the letters; "underline": the name, its last line if it has several, is underlined and the line ends at the underline, under the name or at its nearer end, as in a technical drawing; the underline takes room under the name; a name whose feature is above it, a turned or curved one, one with a background and one whose line or underline would run into another label keep the simple line), "guide"?: {"layer": a line layer's name (as ridge or valley lines; not drawn by this), "field"?: a field both layers have} | null (points and polygons, not perpendicular ones: each label curved along its guide line, the one with the feature's value in field, else the longest in view under the label inside its polygon, or the nearest to its point within the text's width; a feature with none its text fits along is labelled as without a guide; null: none)}"#,
        ),
        // Labels moved by hand (the Move Label tool, as QGIS's): kept by their feature's id.
        C::new("labels.move", "Move Label", "Labeling › Label Placement", |s, p| {
            // By its id (what a move is kept by) or its row (as read_features gives it, #3391).
            let given = |k: &str| p.get(k).filter(|v| !v.is_null());
            let by_id = given("feature").map(|v| v.as_u64().ok_or("feature is a feature's id")).transpose()?;
            let row = given("row")
                .map(|v| v.as_u64().and_then(|r| usize::try_from(r).ok()).ok_or("row is a row number, as read_features gives it"))
                .transpose()?;
            let feature = match (by_id, row) {
                (Some(_), Some(_)) => return Err("give feature (a feature's id) or row, not both".into()),
                (None, None) => return Err("feature is a feature's id, or row a row number (as read_features gives it)".into()),
                (Some(f), None) => f,
                (None, Some(r)) => {
                    // The layer's own error first: a missing layer isn't a missing row.
                    let id = s.layer_id(p)?;
                    s.map()
                        .layer(id)
                        .and_then(|l| l.dataset.features.row(r).map(|f| f.id()))
                        .ok_or_else(|| format!("row {r} is not one of the layer's loaded rows"))?
                }
            };
            let along = match given("along") {
                None => None,
                Some(v) => {
                    Some(number(v).filter(|a| (0.0..=1.0).contains(a)).ok_or("along is a share of the line, 0 (its start) to 1 (its end)")?)
                }
            };
            let side = given("side").map(|v| serde_json::from_value(v.clone()).map_err(|_| "side is left or right, as the line runs"));
            let side: Option<LineSide> = side.transpose()?;
            let to = match p.get("to") {
                None | Some(Value::Null) if along.is_some() => None,
                Some(Value::Null) if side.is_some() => {
                    return Err("side goes with a place beside the line: give to or along with it, or leave it out to put the label back".into());
                }
                None => return Err("to is [x, y] (longitude, latitude), or null to put it back".into()),
                Some(Value::Null) => None,
                Some(v) => {
                    let a = v.as_array().filter(|a| a.len() == 2).ok_or("to is [x, y] (longitude, latitude)")?;
                    let xy = [a.first().and_then(number), a.get(1).and_then(number)];
                    match xy {
                        [Some(x), Some(y)] if rustgis_map::symbology::is_label_place([x, y]) => Some([x, y]),
                        _ => return Err("to is [x, y]: a longitude (within ±540) and a latitude (within ±90)".into()),
                    }
                }
            };
            let line = if along.is_some() || (side.is_some() && to.is_some()) { Some(place_on_line(s, p, feature, to, along, side)?) } else { None };
            let to = line.map_or(to, |l| Some(l.0));
            // A class at its most drops the moves of features since deleted, to make room.
            let layer = s.layer_id(p).ok().and_then(|id| s.map().layer(id));
            if to.is_some() && layer.is_some_and(|l| !l.dataset.features.rows().any(|f| f.id() == feature)) {
                return Err("feature is not present in the layer's loaded features".into());
            }
            let live: Option<std::collections::HashSet<u64>> = layer
                .filter(|l| !l.dataset.windowed)
                .filter(|l| l.labels.in_order().any(|c| c.moved.len() >= rustgis_map::symbology::MAX_MOVED_LABELS))
                .map(|l| l.dataset.features.rows().map(|f| f.id()).collect());
            let mut pruned = 0usize;
            with_labels(s, p, |labels| {
                let c = class_in(labels, p)?;
                if let Some(live) = &live
                    && c.moved.len() >= rustgis_map::symbology::MAX_MOVED_LABELS
                {
                    let before = c.moved.len();
                    c.moved.retain(|m| live.contains(&m.id));
                    pruned = before - c.moved.len();
                }
                if c.move_label_along(feature, to, line.map(|l| l.1)) {
                    Ok(())
                } else {
                    Err(format!("a label class keeps at most {} labels moved", rustgis_map::symbology::MAX_MOVED_LABELS))
                }
            })?;
            if pruned > 0 {
                s.notify(format!("{pruned} saved label move(s) of features no longer in the layer dropped to make room"), false);
            }
            // Kept, as the map's projection may change, but said: where the flat map's projection
            // can't draw it, the label isn't drawn.
            if let Some([x, y]) = to
                && !s.map().projection.is_globe()
                && s.map().to_map(Coord::new(x, y)).is_none()
            {
                s.notify(
                    format!(
                        "the label moved to ({x}, {y}) is outside the area the map's projection ({}) draws, so it isn't drawn in it",
                        s.map().projection.label()
                    ),
                    false,
                );
            }
            let (label, hidden) = moved_label(s, p, feature);
            if let Some(said) = hidden.filter(|_| to.is_some()) {
                s.notify(said, false);
            }
            // Locked, the labels are locked again where they are placed next (`with_labels`: the
            // moves changed), as the one moved may not have been placed when the lock was taken.
            let mut said = json!({"feature": feature, "label": label});
            if let (Some((at, line)), Some(said)) = (line, said.as_object_mut()) {
                said.insert("at".into(), json!(at));
                said.insert("line".into(), json!(line));
            }
            Ok(said)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .inputs(super::Inputs::single_layer)
        .when(need_feature_layer)
        .params(r#"{"layer"?, "class"?: name (none: the Default class), "feature"?: the feature's id (read_features's _id), "row"?: its row (read_features's _row; one of feature or row), "to"?: [x, y] (longitude, latitude: where the label's text is centred) | null (back where its class puts it); needed unless along is given, "side"?: "left"|"right" (for a line's label placed curved or parallel: the label is kept along its line, at the place on it nearest to, on this side as the line runs, which shows where the class has a lineOffset; not with to null unless along is given), "along"?: 0 to 1 (for such a label too: kept along its line this share of the way from its start, measured on the web map, on side, else the side it was on, else the left; given with to, the label goes to to, and along only says which leg, where the line passes there twice); answers with the feature's id and its label's text (its class's text expression, else its field), and at and line for one kept along its line, and says when the definition query or the class's where leaves the feature out}"#),
        C::new("labels.resetMoved", "Reset Moved", "Labeling › Label Placement", |s, p| {
            let all = match p.get("all") {
                None | Some(Value::Null) => false,
                Some(v) => v.as_bool().ok_or("all must be true or false")?,
            };
            let r = with_labels(s, p, |labels| {
                if all {
                    labels.default.moved.clear();
                    labels.classes.iter_mut().for_each(|c| c.moved.clear());
                } else {
                    class_in(labels, p)?.moved.clear();
                }
                Ok(())
            })?;
            // As after a move, those put back are locked again where they are placed next; with
            // nothing moved, nothing changes and the lock holds (`with_labels`).
            Ok(r)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .inputs(super::Inputs::single_layer)
        .when(need_feature_layer)
        .params(r#"{"layer"?, "class"?: name (none: the Default class), "all"?: bool (every class of the layer)}"#),
        // Label classes: each labels every feature its clause takes, as in ArcGIS Pro; the classes
        // listed first, Default last, are placed first (`Labeling`, #732).
        C::new("labels.class.add", "Add Label Class", "View › Windows › Labeling", add_class).roles(&[]).effects(crate::policy::Effects::NONE)
            .inputs(super::Inputs::single_layer)
        .when(need_feature_layer)
            .params(r#"{"layer"?, "name": string, "where"?: sql (a definition query's language; none takes every feature), "from"?: class (whose field and text symbol it starts with; none: the Default class)}"#),
        C::new("labels.class.remove", "Remove Label Class", "View › Windows › Labeling", |s, p| {
            let name = s_req(p, "class")?.trim().to_string();
            with_labels(s, p, |labels| {
                let i = extra_class(labels, &name)?;
                labels.classes.remove(i);
                Ok(())
            })
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .inputs(super::Inputs::single_layer)
        .when(need_feature_layer)
        .params(r#"{"layer"?, "class": name (not Default)}"#),
        // Every class but Default; none to remove is no error, so a script can start with it.
        C::new("labels.class.clear", "Remove All Label Classes", "View › Windows › Labeling", |s, p| {
            let mut removed = 0;
            with_labels(s, p, |labels| {
                removed = labels.classes.len();
                labels.classes.clear();
                Ok(())
            })?;
            Ok(json!({"removed": removed}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .inputs(super::Inputs::single_layer)
        .when(need_feature_layer)
        .params(r#"{"layer"?}"#),
        C::new("labels.class.rename", "Rename Label Class", "View › Windows › Labeling", |s, p| {
            let class = s_req(p, "class")?.trim().to_string();
            let name = s_req(p, "name")?.to_string();
            let mut kept = String::new();
            let renamed = with_labels(s, p, |labels| {
                kept = class_name(labels, &name, Some(&class))?;
                labels.class_mut(&class).ok_or_else(|| format!("no label class named '{class}'"))?.name = kept.clone();
                Ok(())
            })?;
            said_cut(s, p, &name, &kept);
            Ok(renamed)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .inputs(super::Inputs::single_layer)
        .when(need_feature_layer)
        .params(r#"{"layer"?, "class": name, "name": string}"#),
        C::new("labels.class.update", "Update Label Class", "View › Windows › Labeling", |s, p| {
            let id = s.layer_id(p)?;
            let clause = s.map().layer(id).map(|l| clause(p, &l.dataset)).transpose()?.flatten();
            let visible = b(p, "visible");
            // Along a line, a label dragged by hand slides along it, or moves anywhere. (Not one of
            // `labels.placement`'s settings: an older version refuses that with none it knows, and so
            // would stop a task there. This command it runs, leaving `slide` out.)
            let slide = match p.get("slide") {
                None => None,
                Some(Value::Null) => Some(false),
                Some(Value::Bool(on)) => Some(*on),
                Some(_) => return Err("slide must be true or false".into()),
            };
            let lines = slide == Some(true) && s.map().layer(id).is_some_and(|l| held_geometries(l).1);
            let mut unused = false;
            let r = with_class(s, p, |c| {
                if let Some(w) = clause {
                    c.where_ = w;
                }
                if let Some(v) = visible {
                    c.visible = v;
                }
                if let Some(on) = slide {
                    c.slide = on;
                    unused = on && !(lines && c.placement.along_line());
                }
            })?;
            if unused {
                let name = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
                s.notify_text(
                    NoticeText::format(
                        "{name}: {keys} kept, but it does nothing here: it places only labels along a line (parallel or curved) where the layer has lines",
                        [("name", name.into()), ("keys", "slide".to_string().into())],
                    ),
                    false,
                );
            }
            Ok(r)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .inputs(super::Inputs::single_layer)
        .when(need_feature_layer)
        .params(r#"{"layer"?, "class"?: name (none: the Default class, by whatever name it has), "where"?: sql|null, "visible"?: bool, "slide"?: bool (a label dragged with the Move Label tool slides along its line; Alt moves it anywhere; false, as at first: it always moves anywhere; parallel and curved only)}"#),
        C::new("labels.class.move", "Move Label Class", "View › Windows › Labeling", |s, p| {
            let name = s_req(p, "class")?.trim().to_string();
            let to = f(p, "to").filter(|v| v.is_finite()).ok_or("to is required: the class's place in the list, 0 first")?;
            with_labels(s, p, |labels| {
                let i = extra_class(labels, &name)?;
                let c = labels.classes.remove(i);
                let to = (to.max(0.0) as usize).min(labels.classes.len());
                labels.classes.insert(to, c);
                Ok(())
            })
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .inputs(super::Inputs::single_layer)
        .when(need_feature_layer)
        .params(r#"{"layer"?, "class": name (not Default), "to": number (its place among the classes listed before Default, 0 first: placed first when labels compete for room)}"#),
        C::new("labels.by", "Labels by Expression", "View › Windows › Labeling", labels_by).roles(&[]).effects(crate::policy::Effects::NONE)
            .inputs(super::Inputs::single_layer)
        .when(need_feature_layer)
            .params(r#"{"layer"?, "class"?: name (none: the Default class, by whatever name it has), "text"?: expression|null (each label's text, in place of the class's field; a feature it gives null or blanks for isn't labelled), "size"?: expression|null (the text's size in points, 4 to 72), "color"?: expression|null (the text's colour: '#RRGGBB', a CSS colour name or 'r,g,b[,a]' as color_rgb gives it), "angle"?: expression|null (a point's or polygon's label turned by it, in degrees clockwise; labels along lines keep the line's)} (each expression in the language of queries, per feature, @map_scale the map's scale, @page_feature_id, @page_name and @page_number the map series page (null off a series page); a key left out keeps its expression, null or "" removes it; where a size, color or angle expression gives null the class's own setting is used)"#),
    ]
}

/// Whether the layer holds points, lines and polygons: declared so, or among its features, as the renderer
/// goes by each feature's geometry.
fn held_geometries(l: &Layer) -> (bool, bool, bool) {
    (l.has_geometry(GeometryType::Point), l.has_geometry(GeometryType::Polyline), l.has_geometry(GeometryType::Polygon))
}

/// `labels.placement`'s `to`: the line or polygon layer a perpendicular label is square to, by
/// name, and how near (points); null clears it, none leaves it.
fn square_to(s: &Session, p: &Value) -> Result<Option<Option<SquareTo>>, String> {
    let to = match p.get("to") {
        None => return Ok(None),
        Some(Value::Null) => return Ok(Some(None)),
        Some(v) => v,
    };
    let name = to.get("layer").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty());
    let name = name.ok_or("to is {\"layer\": a line or polygon layer's name, \"within\"?: points}")?;
    let layer = s
        .map()
        .layer_by_name(name)
        .ok_or_else(|| rustgis_data::error::ErrorCode::LayerNotFound.message(format!("no layer named '{name}'")))?;
    if !layer.has_geometry(GeometryType::Polyline) && !layer.has_geometry(GeometryType::Polygon) {
        return Err(format!("'{name}' has no lines or polygons to be square to"));
    }
    let within = match to.get("within") {
        None | Some(Value::Null) => rustgis_map::symbology::square_within(f64::NAN),
        Some(v) => rustgis_map::symbology::square_within(number(v).filter(|w| *w > 0.0).ok_or("within must be a number of points")?),
    };
    Ok(Some(Some(SquareTo { layer: layer.name.clone(), within, side: Default::default() })))
}

/// `labels.placement`'s `guide` (#2262): the line layer a point's or polygon's label is curved
/// along, by name, and the field both layers have that matches a feature to its line; null clears
/// it, none leaves it.
fn label_guide(s: &Session, p: &Value, labelled: &Layer) -> Result<Option<Option<LabelGuide>>, String> {
    let g = match p.get("guide") {
        None => return Ok(None),
        Some(Value::Null) => return Ok(Some(None)),
        Some(v) => v,
    };
    if !labelled.has_geometry(GeometryType::Point) && !labelled.has_geometry(GeometryType::Polygon) {
        return Err("guide is for point and polygon labels (a line's label follows its own line: position \"curved\")".into());
    }
    let name = g.get("layer").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty());
    let name = name.ok_or("guide is {\"layer\": a line layer's name, \"field\"?: a field both layers have}")?;
    let layer = s
        .map()
        .layer_by_name(name)
        .ok_or_else(|| rustgis_data::error::ErrorCode::LayerNotFound.message(format!("no layer named '{name}'")))?;
    if !layer.has_geometry(GeometryType::Polyline) {
        return Err(format!("'{name}' has no lines to guide labels along"));
    }
    // Only a window of it at hand, a view's worth: labels couldn't follow the lines out of it.
    if layer.source.is_some() {
        return Err(format!(
            "'{name}' is read in place from its file, a view at a time: Load All Features (layer.loadAll) before guiding labels along it"
        ));
    }
    let field = match g.get("field") {
        None | Some(Value::Null) => None,
        Some(Value::String(f)) if f.trim().is_empty() => None,
        Some(Value::String(f)) => {
            for l in [layer, labelled] {
                if l.dataset.field_index(f).is_none() {
                    return Err(format!("guide field '{f}' isn't a field of '{}'", l.name));
                }
            }
            Some(f.clone())
        }
        Some(_) => return Err("guide's field is a field's name, or null for none".into()),
    };
    Ok(Some(Some(LabelGuide { layer: layer.name.clone(), field })))
}

/// Whether a class on a layer holding these (points, lines, polygons) has other places to try when
/// its label's own is taken: round a point at any position (#1011), along a line for a label at its
/// middle (#1187), or in and round a polygon for a label neither curved nor along a guide (#3268). Each
/// repeat is already a place of its own, so repeats get none.
fn tries_other_places((points, lines, polygons): (bool, bool, bool), c: &LabelClass) -> bool {
    points || (lines && c.placement.along_line() && c.repeat.is_none()) || (polygons && c.places_inside_polygons())
}

/// `labels.placement`'s `priorityField` (#4826): none where it isn't given, else the expression kept
/// (a field's own name in quotes) or none for null or blank, and what to say of one that gave no
/// number in the rows read. One seen to give none on the whole layer would rank nothing: refused,
/// as a heat map's weight is ([`super::effects::weighs_nothing`]: a numeric field not filled in
/// yet isn't judged). So is a field another shares its name with but for case (#1955).
fn label_priority(l: &Layer, p: &Value) -> Result<(Option<Option<String>>, Option<NoticeText>), String> {
    use super::effects::Weighing;
    let text = match p.get("priorityField") {
        None => return Ok((None, None)),
        Some(Value::Null) => return Ok((Some(None), None)),
        Some(v) => v.as_str().ok_or("priorityField is a field's name or an expression, or null for none")?,
    };
    if text.trim().is_empty() {
        return Ok((Some(None), None));
    }
    let ds = &l.dataset;
    // A field by its name as it is, spaces at its ends too (`pop ` beside `pop`), though an
    // expression would need it in quotes.
    let (given, text) = (text, text.trim());
    let named = ds
        .field_index(given)
        .or_else(|| ds.field_index(text))
        .and_then(|i| ds.fields.get(i))
        .map(|f| format!("\"{}\"", f.name.replace('"', "\"\"")));
    let by = named.unwrap_or_else(|| text.to_owned());
    let e = rustgis_data::query::parse_with_diagnostics(&by, ds)
        .map_err(|e| rustgis_data::error::ErrorCode::with_context(&e, "priorityField"))?;
    for (i, f) in ds.fields.iter().enumerate() {
        if rustgis_data::query::reads_field(&e, i) {
            super::edit::kept_field(ds, &f.name, "a label priority")?;
        }
    }
    // Read in place, a layer's values aren't judged: a field of another type than a number is said.
    let not_number = |i: usize| ds.fields.get(i).is_some_and(|f| !f.ty.is_numeric());
    let note = match super::effects::weighs_nothing(text, &e, ds) {
        Weighing::Weighs if ds.windowed && rustgis_data::query::given_field(&e, &not_number).is_some() => Some(NoticeText::format(
            "{layer}: label priority {priority} isn't checked for numbers, as the layer is read in place, so it may rank none; give a numeric field or an expression of one",
            [("layer", l.name.clone().into()), ("priority", text.to_owned().into())],
        )),
        Weighing::Weighs => None,
        Weighing::Nothing(named) => {
            return Err(format!(
                "priorityField: {named} gives no number for any of the layer's {} features, so it would rank none; give a numeric field or an expression of one",
                ds.features.len()
            ));
        }
        Weighing::Unchecked(named, read) => Some(NoticeText::format(
            "{layer}: label priority {priority} gives no number for the first {count} features (the rest of the layer isn't read for this), so it may rank none; give a numeric field or an expression of one",
            [("layer", l.name.clone().into()), ("priority", named.into()), ("count", read.to_string().into())],
        )),
    };
    Ok((Some(Some(by)), note))
}

/// `labels.by`: sets a label class's expressions, each checked against the layer's fields.
fn labels_by(s: &mut Session, p: &Value) -> CmdResult {
    const KEYS: [&str; 4] = ["text", "size", "color", "angle"];
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    let mut changes: Vec<(&str, Option<String>)> = Vec::new();
    for key in KEYS {
        let text = match p.get(key) {
            None => continue,
            Some(Value::Null) => None,
            Some(Value::String(t)) if t.trim().is_empty() => None,
            Some(Value::String(t)) => Some(t.clone()),
            Some(_) => return Err(format!("{key} is an expression's text, or null for none")),
        };
        if let Some(t) = &text {
            rustgis_data::query::parse_with_diagnostics(t, &l.dataset)
                .map_err(|e| rustgis_data::error::ErrorCode::with_context(&e, key))?;
        }
        changes.push((key, text));
    }
    if changes.is_empty() {
        return Err("give text, size, color or angle: an expression, or null for none".into());
    }
    let mut by = None;
    let mut was_on = false;
    with_labels(s, p, |labels| {
        was_on = labels.enabled;
        let c = class_in(labels, p)?;
        for (key, text) in changes {
            let slot = match key {
                "text" => &mut c.by.text,
                "size" => &mut c.by.size,
                "color" => &mut c.by.color,
                _ => &mut c.by.angle,
            };
            *slot = text;
        }
        by = Some(c.by.clone());
        // Labels by a text expression need no field, but labels must be on to show.
        if c.by.text.is_some() {
            labels.enabled = true;
        }
        Ok(())
    })?;
    super::layer::say_unread_label_fields(s, id, was_on);
    let by = by.unwrap_or_default();
    Ok(json!({"text": by.text, "size": by.size, "color": by.color, "angle": by.angle}))
}

/// Changes the label class `p` names (`"class"`; Default when none) of the layer it names.
pub(crate) fn with_class(s: &mut Session, p: &Value, f: impl FnOnce(&mut LabelClass)) -> CmdResult {
    with_labels(s, p, |labels| {
        f(class_in(labels, p)?);
        Ok(())
    })
}

/// The text `class` gives the label of `ds`'s row at the map's scale, as the map draws it (and `convert`
/// takes it) before it is wrapped or put short: a text expression first, else the field.
pub fn label_text(ds: &Dataset, class: &LabelClass, row: usize, scale: f64) -> Option<String> {
    let by_text = rustgis_map::label_by::LabelExprs::new(&class.by, ds, Some(scale)).filter(|e| e.has_text());
    match by_text.and_then(|e| e.text(ds, row)) {
        Some(text) => text,
        None => {
            let field = ds.fields.iter().position(|f| f.name == class.field)?;
            Some(ds.features.value(row, field)).filter(|v| !v.is_null()).map(|v| v.to_string())
        }
    }
}

/// For a label moved (#3391): its text, as its class's text expression or field gives it (null
/// where the feature isn't loaded or has none), and a notice when the map doesn't draw it there.
fn moved_label(s: &Session, p: &Value, feature: u64) -> (Option<String>, Option<String>) {
    let Some(l) = s.layer_id(p).ok().and_then(|id| s.map().layer(id)) else { return (None, None) };
    let ds = &l.dataset;
    let Some(row) = ds.features.rows().position(|f| f.id() == feature) else { return (None, None) };
    let class = match class_param(p, "class") {
        Ok(Some(n)) => l.labels.class(n),
        _ => Some(&l.labels.default),
    };
    let label = class.and_then(|c| label_text(ds, c, row, s.map().scale()));
    let env = rustgis_data::query::Env::default();
    // A definition query that doesn't read draws every feature (`Layer::query_rows`).
    let query = rustgis_data::rows::Query::compile(l.definition_query.as_deref(), ds).ok();
    let why = if query.is_some_and(|q| q.is_filtered() && !q.matches(ds, row, &env)) {
        Some(format!("feature {feature} isn't drawn (the definition query leaves it out); its label is moved but won't show"))
    } else {
        // The class's where hides its label only: the feature, and other classes' labels, still draw.
        let hidden = |why: String| format!("the label of feature {feature} won't show ({why}); it is moved all the same");
        class.and_then(|c| match c.query(ds) {
            None => Some(hidden(format!("label class {}'s where doesn't read", c.name))),
            // At the map's scale, as `LabelMatcher` reads it (`@map_scale`).
            Some(Some(e)) if !rustgis_data::query::matches(&e, ds, row, &env.at_scale(Some(s.map().scale()))) => {
                Some(hidden(format!("label class {}'s where leaves it out", c.name)))
            }
            Some(_) => None,
        })
    };
    (label, why)
}

/// The label class `p` names (`"class"`; Default when none).
pub(crate) fn class_in<'a>(labels: &'a mut Labeling, p: &Value) -> Result<&'a mut LabelClass, String> {
    match class_param(p, "class")? {
        None => Ok(&mut labels.default),
        Some(n) => labels.class_mut(n).ok_or_else(|| format!("no label class named '{n}'")),
    }
}

/// The parts of a line of `ds` on the web map's plane, which keeps shapes as the screen has them; none
/// for any other shape.
fn line_on_plane(ds: &Dataset, held: &Geometry) -> Option<Vec<Vec<(f64, f64)>>> {
    let shape = ds.geometry_to_lonlat(held).ok()?;
    let Geometry::Line(parts) = shape.as_ref() else { return None };
    Some(parts.iter().map(|part| part.iter().map(|c| on_plane(*c)).collect()).collect())
}

fn on_plane(c: Coord) -> (f64, f64) {
    let m = rustgis_geom::lonlat_to_merc_unclamped(c);
    (m.x, m.y)
}

/// A layer with labels moved along its lines, as the last command or step of one left it
/// ([`Session::keep_slid_labels`]): its rows, shared with the project but for what has changed since, and
/// those labels, class by class.
pub(crate) struct SlidLayer {
    map: u64,
    layer: u32,
    data: Dataset,
    moved: Vec<Vec<MovedLabel>>,
}

impl SlidLayer {
    fn of(map: u64, l: &Layer) -> Option<SlidLayer> {
        let slid = |c: &LabelClass| c.moved.iter().filter(|m| m.line.is_some()).copied().collect::<Vec<_>>();
        let moved: Vec<_> = l.labels.in_order().map(slid).filter(|m| !m.is_empty()).collect();
        (!moved.is_empty() && !l.is_streamed()).then(|| SlidLayer { map, layer: l.id, data: l.dataset.clone(), moved })
    }

    fn has(&self, m: &MovedLabel) -> bool {
        self.moved.iter().any(|c| c.binary_search_by_key(&m.id, |m| m.id).is_ok_and(|i| c.get(i) == Some(m)))
    }

    /// Puts right the labels of `l`, this layer now. On the command's thread with no Cancel, as it ends an
    /// edit already made, and looks only at the rows stored with those that changed: at their ids, and at the
    /// lines of their slid labels.
    fn keep(&self, l: &mut Layer) {
        if l.is_streamed() || self.data.features.shares_geometry(&l.dataset.features) {
            return;
        }
        let ids: std::collections::HashSet<u64> = self.moved.iter().flatten().map(|m| m.id).collect();
        let lines = |ds: &Dataset, other: &Dataset| -> std::collections::HashMap<u64, Option<Vec<Vec<(f64, f64)>>>> {
            let rows = ds.features.rows_apart_from(&other.features).filter(|f| ids.contains(&f.id()));
            rows.map(|f| (f.id(), f.geometry().and_then(|g| line_on_plane(ds, g.as_ref())))).collect()
        };
        let (old, now) = (lines(&self.data, &l.dataset), lines(&l.dataset, &self.data));
        for c in l.labels.classes.iter_mut().chain(std::iter::once(&mut l.labels.default)) {
            // One whose line is gone goes with it, as when that is a command of its own: a later step may
            // bring back the line as it was before the label was last put right.
            c.moved.retain(|m| m.line.is_none() || !old.contains_key(&m.id) || now.contains_key(&m.id));
            for m in &mut c.moved {
                if let (Some(line), Some(Some(old)), Some(Some(now))) = (m.line, old.get(&m.id), now.get(&m.id))
                    && old != now
                    && self.has(m)
                    && let Some(line) = line.followed(on_plane(Coord::new(m.at[0], m.at[1])), old, now)
                {
                    m.line = Some(line);
                }
            }
        }
    }
}

impl Session {
    /// Keeps each label moved along a line where it is once that line has changed, whatever command changed
    /// it: one now drawn the other way (Flip Line, that taken back by Restore From Archive or a discard, or a
    /// line come home with an offline copy) has it on its other side. Done after every command and every step
    /// of one, so that the next to look finds the label right; one moved in that step stays as put.
    pub(crate) fn keep_slid_labels(&mut self) {
        for was in std::mem::take(&mut self.slid_layers).iter() {
            let map = self.project.maps.iter_mut().find(|m| m.instance_id() == was.map);
            if let Some(l) = map.and_then(|m| m.layers.iter_mut().find(|l| l.id == was.layer)) {
                was.keep(l);
            }
        }
        self.remember_slid_labels();
    }

    /// Takes the labels as they are, right for their lines: when a command starts, and when a project is put
    /// back whole, lines and labels together.
    pub(crate) fn remember_slid_labels(&mut self) {
        let layers = self.project.maps.iter().flat_map(|m| m.layers.iter().map(|l| (m.instance_id(), l)));
        self.slid_layers = layers.filter_map(|(map, l)| SlidLayer::of(map, l)).collect();
    }
}

/// Where on its line `labels.move` keeps feature `feature`'s label: nearest `to`, or that share
/// `along` it.
fn place_on_line(
    s: &Session,
    p: &Value,
    feature: u64,
    to: Option<[f64; 2]>,
    along: Option<f64>,
    side: Option<LineSide>,
) -> Result<([f64; 2], LinePlace), String> {
    let layer = s.map().layer(s.layer_id(p)?).ok_or("the layer no longer exists")?;
    let class = match class_param(p, "class")? {
        None => &layer.labels.default,
        Some(n) => layer.labels.class(n).ok_or_else(|| format!("no label class named '{n}'"))?,
    };
    if !class.placement.along_line() {
        return Err("along and side move a label along its line: set labels.placement's position to curved or parallel first".into());
    }
    let row = layer.dataset.features.rows().find(|f| f.id() == feature).ok_or("feature is not present in the layer's loaded features")?;
    let held = row.geometry().ok_or("the feature has no shape")?;
    // (A place that can't be given in longitude/latitude has its own reason.)
    layer.dataset.geometry_to_lonlat(&held)?;
    // (Run on the window's thread, as every edit of a label is. It reads this one line, once as a label is dropped or
    // an arrow pressed: some 2 ms for a thousand vertices and half a second for a million, unoptimized.)
    let parts = line_on_plane(&layer.dataset, &held).ok_or("along and side move a line's label")?;
    let on = match (to, along) {
        // (Given both, along tells apart the legs within a metre of the place.)
        (Some([x, y]), _) => nearest_on_line(&parts, on_plane(Coord::new(x, y)), along, 1.0),
        (None, along) => share_on_line(&parts, along.unwrap_or(0.5)),
    };
    let on = on.ok_or("the feature's line has no length")?;
    let at = match (to, along) {
        // Found on the line as the map draws it, which between its vertices may be elsewhere (bent on
        // the globe): kept there, as the map takes the place on the line it draws nearest to it.
        (Some([x, y]), Some(_)) => Coord::new(x, y),
        _ => rustgis_geom::merc_to_lonlat(Coord::new(on.point.0, on.point.1)),
    };
    let side = side.or_else(|| class.moved_label(feature)?.line.map(|l| l.side)).unwrap_or(LineSide::Left);
    Ok(([at.x, at.y], LinePlace { along: on.share, side }))
}

/// The class name `p` gives as `key`: none when it's missing or null (the Default class), and a
/// refusal when it isn't a name, rather than changing Default by mistake.
fn class_param<'a>(p: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            v.as_str().map(str::trim).filter(|n| !n.is_empty()).map(Some).ok_or_else(|| format!("{key} must be a label class's name"))
        }
    }
}

/// Changes the labels of the layer `p` names; nothing changes when `f` refuses.
pub(crate) fn with_labels(s: &mut Session, p: &Value, f: impl FnOnce(&mut Labeling) -> Result<(), String>) -> CmdResult {
    let id = s.layer_id(p)?;
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    let mut labels = l.labels.clone();
    f(&mut labels)?;
    let relock = !lock_holds(l, &labels);
    l.labels = labels;
    if relock {
        s.map_mut().label_lock = None;
        s.map_mut().label_lock_line_anchors.clear();
    }
    Ok(Value::Null)
}

/// Whether `a` and `b` list the same classes in the same order. A lock names each label by its
/// class's place in the list (`LabelKey`), so when the list changes the labels are locked again
/// where they are placed next (`Map::label_lock` emptied, #732).
pub(crate) fn same_class_list(a: &Labeling, b: &Labeling) -> bool {
    a.classes.iter().map(|c| &c.name).eq(b.classes.iter().map(|c| &c.name))
}

/// Whether a lock taken with the layer's labels still names those of `b`: the same classes, listed
/// alike, putting their point labels in the same places, with unchanged overlap, callouts, repel
/// and moves.
pub(crate) fn lock_holds(l: &Layer, b: &Labeling) -> bool {
    same_class_list(&l.labels, b)
        && same_places(l, b)
        && l.labels
            .in_order()
            .zip(b.in_order())
            .all(|(x, y)| x.show_all == y.show_all && x.callout == y.callout && x.repel == y.repel && x.moved == y.moved)
}

/// Whether the layer's classes and those of `b` (listed alike) put their labels in the same places.
/// A lock names the place round its point or along its line a label took by its number among its
/// class's (#1011, #1187, #3268), so another position, or trying the others turned on or off, locks the
/// labels again; with no class trying them a new position keeps the lock, as before. The flag only
/// counts where it has an effect: kept on a line's class at a position off the line, or with a
/// repeat, it does nothing ([`tries_other_places`]). Along a line, off it, each place is tried on
/// both sides, the label's own first: its number says which, so the other side, or a distance
/// where there was none, locks the labels again too; another distance on the same side doesn't.
/// Stacking a point's or a polygon's label adds places after those, so it counts as trying others does (#3779),
/// and so does a minimum size, a point's or a polygon's (#3898).
fn same_places(l: &Layer, b: &Labeling) -> bool {
    let held = held_geometries(l);
    let (_, lines, _) = held;
    let classes = |labels: &Labeling| {
        let tries = |c: &LabelClass| c.other_positions && tries_other_places(held, c);
        // -1 below, 1 above, 0 on the line (-0.0 too).
        let side = |c: &LabelClass| {
            if lines && c.placement.along_line() { i8::from(c.line_offset > 0.0) - i8::from(c.line_offset < 0.0) } else { 0 }
        };
        // A minimum size counts only for points and polygons, by its value: it numbers the places a
        // lock names.
        let least = |c: &LabelClass| c.min_size.filter(|_| held.0 || held.2);
        // Stacking counts only for points and polygons.
        let stacks = |c: &LabelClass| (held.0 || held.2) && c.stack;
        // A repeat counts only along a line, where it places labels.
        let repeats = |c: &LabelClass| lines && c.placement.along_line() && c.repeat.is_some();
        // A polygon's places inside count on their own: on a layer with points or lines too, a guide
        // can leave a class trying other places and end those.
        let inside = |c: &LabelClass| held.2 && c.other_positions && c.places_inside_polygons();
        let places = |c: &LabelClass| (c.placement, tries(c), stacks(c), repeats(c), side(c), inside(c), least(c));
        labels.classes.iter().chain([&labels.default]).map(places).collect::<Vec<_>>()
    };
    classes(&l.labels).into_iter().zip(classes(b)).all(|(x, y)| x == y || !(x.1 || x.2 || x.6.is_some() || y.1 || y.2 || y.6.is_some()))
}

/// The place of the class named `name` among those checked before Default (of the
/// `MAX_LABEL_CLASSES` that count, as `Labeling::class` finds them).
fn extra_class(labels: &Labeling, name: &str) -> Result<usize, String> {
    if labels.default.name.eq_ignore_ascii_case(name) {
        return Err(format!("{name} is the Default class: it stays last in the list"));
    }
    let mut counted = labels.classes.iter().take(MAX_LABEL_CLASSES);
    counted.position(|c| c.name.eq_ignore_ascii_case(name)).ok_or_else(|| format!("no label class named '{name}'"))
}

/// A class name: trimmed, kept to the limit (the command says a cut, `said_cut`), and not
/// another class's (`renaming` is the class being renamed, which may keep its own).
fn class_name(labels: &Labeling, name: &str, renaming: Option<&str>) -> Result<String, String> {
    let name = label_class_name(name);
    if name.is_empty() {
        return Err("a label class needs a name".into());
    }
    let own = |c: &LabelClass| renaming.is_some_and(|r| c.name.eq_ignore_ascii_case(r.trim()));
    if labels.in_order().any(|c| c.name.eq_ignore_ascii_case(&name) && !own(c)) {
        return Err(format!("there is already a label class named '{name}'"));
    }
    Ok(name)
}

/// A name given past a label class's limit is cut to it, and that is said with how much, the
/// layer it's on and the name kept (#2122).
fn said_cut(s: &mut Session, p: &Value, given: &str, kept: &str) {
    let given = given.trim().chars().count();
    if given > MAX_LABEL_CLASS_NAME {
        let layer = s.layer_id(p).ok().and_then(|id| s.map().layer(id)).map(|l| l.name.clone()).unwrap_or_default();
        let kept_len = kept.chars().count();
        s.notify_text(
            NoticeText::format(
                "Label Classes: {layer}: a label class's name takes at most {max} characters, so the name given ({given}) is cut to {kept}, kept as '{class}'",
                [
                    ("layer", layer.into()),
                    ("max", MAX_LABEL_CLASS_NAME.to_string().into()),
                    ("given", given.to_string().into()),
                    ("kept", kept_len.to_string().into()),
                    ("class", kept.to_string().into()),
                ],
            ),
            false,
        );
    }
}

/// A class clause parameter (`"where"`): `None` leaves it, `Some(None)` clears it, and a clause is
/// kept only if it reads against `ds`.
fn clause(p: &Value, ds: &Dataset) -> Result<Option<Option<String>>, String> {
    match p.get("where") {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(w)) if w.trim().is_empty() => Ok(Some(None)),
        Some(Value::String(w)) => {
            rustgis_data::query::parse_with_diagnostics(w, ds)
                .map_err(|e| rustgis_data::error::ErrorCode::with_context(&e, "the class's clause doesn't read"))?;
            Ok(Some(Some(w.trim().to_string())))
        }
        Some(_) => Err("where must be a SQL clause".into()),
    }
}

/// Adds a class from existing styling and a checked clause, without inheriting feature-specific moves.
fn add_class(s: &mut Session, p: &Value) -> CmdResult {
    let name = s_req(p, "name")?.to_string();
    let from = class_param(p, "from")?.map(String::from);
    let id = s.layer_id(p)?;
    let clause = s.map().layer(id).map(|l| clause(p, &l.dataset)).transpose()?.flatten().flatten();
    let mut added = String::new();
    with_labels(s, p, |labels| {
        if labels.classes.len() >= MAX_LABEL_CLASSES {
            return Err(format!("a layer keeps at most {MAX_LABEL_CLASSES} label classes besides Default"));
        }
        let name = class_name(labels, &name, None)?;
        let base = match &from {
            None => &labels.default,
            Some(n) => labels.class(n).ok_or_else(|| format!("no label class named '{n}'"))?,
        };
        let class = LabelClass { name: name.clone(), visible: true, where_: clause, moved: Vec::new(), ..base.clone() };
        labels.classes.push(class);
        added = name;
        Ok(())
    })?;
    said_cut(s, p, &name, &added);
    Ok(json!({"class": added}))
}

/// A limit parameter: `Some(None)` clears it, `Some(Some(v))` sets it, `None` leaves it.
fn limit(p: &Value, k: &str) -> Result<Option<Option<f64>>, String> {
    match p.get(k) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(t)) if t.trim().is_empty() => Ok(Some(None)),
        Some(_) => match f(p, k) {
            Some(v) if v > 0.0 => Ok(Some(Some(v.min(1e12)))),
            Some(v) if v.abs() < f64::EPSILON => Ok(Some(None)),
            _ => Err(format!("{k} must be a positive number")),
        },
    }
}

fn scale_range(s: &mut Session, p: &Value) -> CmdResult {
    let clear = b(p, "clear").unwrap_or(false);
    let (min, max) = (limit(p, "min")?, limit(p, "max")?);
    with_class(s, p, |c| {
        if clear {
            c.min_scale = None;
            c.max_scale = None;
            c.closest = None;
            c.farthest = None;
        }
        if let Some(v) = min {
            c.min_scale = v;
        }
        if let Some(v) = max {
            c.max_scale = v;
        }
    })
}

fn distance_range(s: &mut Session, p: &Value) -> CmdResult {
    let clear = b(p, "clear").unwrap_or(false);
    let (closest, farthest) = (limit(p, "closest")?, limit(p, "farthest")?);
    with_class(s, p, |c| {
        if clear {
            c.closest = None;
            c.farthest = None;
        }
        if let Some(v) = closest {
            c.closest = v;
        }
        if let Some(v) = farthest {
            c.farthest = v;
        }
    })
}

/// Whether layer `l` has text to convert into annotations at `scale`: a class's label field, or a
/// text expression. Decided on its fields, so before a layer read in place is read whole.
pub(crate) fn has_label_text(l: &rustgis_map::Layer, scale: f64) -> bool {
    l.labels.in_order().any(|c| {
        l.dataset.field_index(&c.field).is_some()
            || rustgis_map::label_by::LabelExprs::new(&c.by, &l.dataset, Some(scale)).is_some_and(|e| e.has_text())
    })
}

/// What a label the map draws a callout line from keeps of it: the point its line starts at, and
/// whether the line is lost because that point couldn't be given in longitude and latitude, which
/// is counted and said (#4558). A label with no line, or not placed, loses nothing.
fn kept_line(drawn: Option<&Site>) -> (Option<Coord>, bool) {
    let from = drawn.and_then(|site| site.from);
    (from, drawn.is_some() && from.is_none())
}

/// The notice for the lines and/or polygon dots annotation `name` left out.
fn lost_lines_note(name: &str, lines: usize, dots: usize) -> Option<NoticeText> {
    match (lines, dots) {
        (0, 0) => None,
        (lines, 0) => Some(NoticeText::format(
            "{name}: {n} callout line(s) couldn't be kept (the feature's point couldn't be given in longitude and latitude), so those labels have no line",
            [("name", name.to_string().into()), ("n", lines.to_string().into())],
        )),
        (0, dots) => Some(NoticeText::format(
            "{name}: {n} callout line(s) lost the dot they start at, as other lines of their class have none",
            [("name", name.to_string().into()), ("n", dots.to_string().into())],
        )),
        (lines, dots) => Some(NoticeText::format(
            "{name}: {lines} callout line(s) couldn't be kept (the feature's point couldn't be given in longitude and latitude), so those labels have no line; {dots} callout line(s) lost the dot they start at, as other lines of their class have none",
            [("name", name.to_string().into()), ("lines", lines.to_string().into()), ("dots", dots.to_string().into())],
        )),
    }
}

/// A label as the map placed it: its middle in longitude/latitude, its angle in degrees
/// clockwise when it was turned, and the form it took to fit (#3779, #3898).
struct Site {
    /// `None` on its feature's label point, which is then kept exactly, not read back from pixels.
    at: Option<Coord>,
    angle: Option<f32>,
    /// Its text as drawn, when on several lines.
    text: Option<String>,
    /// Its size, before its layer's reference scale, when smaller than its own.
    size: Option<f32>,
    /// A callout or repel moved it: the map draws its line back to the feature (#4558, #4528).
    callout: bool,
    /// That line starts at a dot, as a polygon's does (#4825).
    dot: bool,
    /// Where that line starts, in longitude/latitude: the feature's place as the map drew it (its
    /// projected label point, not the one worked out here), kept so a line drawn again starts there.
    from: Option<Coord>,
}

/// Where the map, as it stands and in a view the size of the command's, puts each of layer `l`'s
/// labels, by feature id and class: drawn off screen on a copy of the map holding `l` (the whole
/// of a layer read in place), its labels on. A repeated label gives the one at its line's middle.
fn placed_sites(
    mut map: rustgis_map::Map,
    (width, height): (f64, f64),
    l: &rustgis_map::Layer,
) -> Result<std::collections::HashMap<(u64, usize), Site>, String> {
    let copy = map.layer_mut(l.id).ok_or("no such layer")?;
    *copy = l.clone();
    copy.labels.enabled = true;
    drawn_alone(&mut map, Some(l.id));
    // A lock holding none of the layer's labels (taken with them off or out of view) would place none.
    if map.label_lock.as_ref().is_some_and(|lock| lock.iter().all(|(k, _)| k.0 != l.id)) {
        map.label_lock = None;
        map.label_lock_line_anchors.clear();
        map.label_display.locked = false;
    }
    let camera = map.camera;
    let view = rustgis_render::View { width, height, pixels_per_point: 1.0, camera, sky: false };
    // The drawing looks at Cancel itself: a frame it gave up is a cancelled run, not a failed one.
    let frame = rustgis_render::render_offscreen(&mut map, &view).ok_or_else(|| {
        rustgis_data::progress::check().err().map_or_else(|| "the labels couldn't be placed; try again".to_string(), |e| e.to_string())
    })?;
    let globe = map.projection.is_globe().then(|| rustgis_map::Globe::new(&camera, width, height));
    let to = l.dataset.drawn_conversion().map_err(|e| format!("{}: {e}", l.name))?;
    let keyed: std::collections::HashSet<u64> = frame.keyed_labels().filter(|(k, _)| k.0 == l.id).map(|(k, _)| k.1).collect();
    // The label points of the features the view labelled, found in one pass.
    let count = l.dataset.features.len();
    rustgis_data::progress::begin(count);
    let mut own = std::collections::HashMap::<u64, (Coord, usize)>::new();
    for (i, f) in l.dataset.features.rows().enumerate() {
        if i % 1024 == 0 {
            rustgis_data::progress::step((count - i).min(1024)).map_err(|e| e.to_string())?;
        }
        if let Some(at) = keyed.contains(&f.id()).then(|| f.geometry()?.label_point()).flatten() {
            own.insert(f.id(), (at, i));
        }
    }
    let on_screen = |lonlat: Coord| match &globe {
        Some(globe) => globe.forward(lonlat),
        None => map.to_map(lonlat).map(|m| camera.to_screen(m, width, height)),
    };
    // Each class's size, to tell a label drawn smaller: its own, or its expression's.
    let scale = map.scale();
    let factor = l.size_factor(scale);
    let sizes: Vec<(f32, Option<rustgis_map::label_by::LabelExprs>)> =
        l.labels.in_order().map(|c| (c.size, rustgis_map::label_by::LabelExprs::new(&c.by, &l.dataset, Some(scale)))).collect();
    // A label's angle is the screen's; the map's turns with it. The globe's is drawn as it is.
    let turn = if globe.is_some() { 0.0 } else { camera.bearing as f32 };
    Ok(frame
        .keyed_labels()
        .filter(|(k, _)| k.0 == l.id && k.3 == 0)
        .filter_map(|(k, label)| {
            // A curved one by its middle: between its two middle characters when even.
            let n = label.glyphs.len();
            let (x, y, angle) = match (label.glyphs.get(n.saturating_sub(1) / 2), label.glyphs.get(n / 2)) {
                (Some(a), Some(b)) => (label.x + (a.dx + b.dx) / 2.0, label.y + (a.dy + b.dy) / 2.0, Some(b.angle)),
                _ => (label.center_x(), label.y, label.angle),
            };
            let (x, y) = (f64::from(x), f64::from(y));
            let at = screen_lonlat(&map, &camera, (width, height), globe.as_ref(), (x, y));
            // One whose middle is off the world (past the globe's edge) isn't a placed one.
            let at = at.filter(|c| c.is_finite())?;
            let mine = own.get(&k.1);
            let there = mine.and_then(|(c, _)| to.point(*c)).and_then(on_screen);
            let at = there.is_none_or(|(a, b)| (a - x).abs() > 0.5 || (b - y).abs() > 0.5).then_some(at);
            let size = mine.zip(sizes.get(k.2)).and_then(|(&(_, row), (size, by))| {
                let full = by.as_ref().and_then(|e| e.size(&l.dataset, row)).unwrap_or(*size);
                let drawn = label.size / factor;
                (drawn < full - 0.01).then_some(drawn)
            });
            let text = label.text.contains('\n').then(|| label.text.clone());
            // A label along a line is laid out its own way and gets no line from a point: the rows
            // below give it none, so it doesn't call for the line fields either.
            let along_line = label.collide.callout.is_some()
                && mine.is_some_and(|&(_, row)| {
                    l.labels.in_order().nth(k.2).is_some_and(|c| c.placement.along_line())
                        && matches!(l.dataset.features.row(row).and_then(|f| f.geometry()).as_deref(), Some(Geometry::Line(_)))
                });
            let from = label.collide.callout.and(label.collide.callout_anchor).and_then(|[ax, ay]| {
                let at = (f64::from(label.x + ax), f64::from(label.y + ay));
                screen_lonlat(&map, &camera, (width, height), globe.as_ref(), at).filter(|c| c.is_finite())
            });
            Some((
                (k.1, k.2),
                Site {
                    at,
                    angle: angle.map(|a| (a.to_degrees() + turn).rem_euclid(360.0)),
                    text,
                    size,
                    callout: label.collide.callout.is_some() && !along_line,
                    dot: label.collide.callout_dot,
                    from,
                },
            ))
        })
        .collect())
}

/// Converts a layer's labels into an annotation layer: one point per label, where the map places
/// it in the view (at the label point when it isn't placed there, and along lines), carrying
/// the label text and drawn with the same text symbol. Each class labelling a feature
/// gives it a point (a hidden class none); with classes besides Default, a CLASS field keeps
/// which, and the annotation has the same classes, each picking its points by it. The layer's
/// own labels turn off. A layer read in place converts all of its source's features, not just
/// those of the view, and says the rows it couldn't read; it stays read in place. The app reads
/// them ahead on a thread of its own, as for Load All Features, whatever asks for the conversion
/// there; a script or the command line reads them where the command runs. Landing on the app's
/// thread is only the one undoable step that adds the annotation layer and turns the layer's
/// labels off.
///
/// It places the labels first, drawing one frame of the map's vector layers on a copy (no rasters,
/// tiles or terrain), at the command's view size and with the layer's labels on, unless they hold
/// more than there is memory to draw, when each label is left at its feature's label point. Its
/// cost grows with all those layers, not only this one, so the app does that on its thread of its
/// own too, with the read, and builds the annotation there as well (its definition query, its
/// features and their classes), with progress and **Cancel** ([`prepare_convert`]); the command
/// takes it as it lands when the map and the view are still the ones it was prepared for;
/// otherwise it says so and changes nothing, as drawing them again here would hold the window.
/// A script or the command line places them where the command runs.
fn convert(s: &mut Session, p: &Value) -> CmdResult {
    let id = s.layer_id(p)?;
    let scale = s.map().scale();
    let ahead = match super::reads::take::<ConvertAhead>(s, &convert_key(s.map().layer(id).ok_or("no such layer")?)) {
        Some(a) => Some(a),
        #[cfg(not(target_arch = "wasm32"))]
        None => super::gp::take_read::<ConvertAhead>(s, "labels.convert", p)?,
        #[cfg(target_arch = "wasm32")]
        None => None,
    };
    // Refused before a layer read in place is read whole for nothing.
    if !has_label_text(s.map().layer(id).ok_or("no such layer")?, scale) {
        return Err("the layer has no label field".into());
    }
    if refused_tilted(s) {
        return Err("the view is tilted; look straight down to convert labels, as they're placed as the map shows them".into());
    }
    let given = Given::of(s, p);
    #[cfg(not(target_arch = "wasm32"))]
    let recording = matches!(s.tools_ahead, Some(super::gp::Ahead::Recording(_)));
    #[cfg(not(target_arch = "wasm32"))]
    let mut stamp = recording.then(|| Stamp::of(s, id));
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(stamp) = &mut stamp {
        stamp.keep_changed(s)?;
    }
    #[cfg(not(target_arch = "wasm32"))]
    let map_instance = s.map().instance_id();
    #[cfg(not(target_arch = "wasm32"))]
    let worker_map = ahead.as_ref().map(|a| a.stamp.map);
    let (built, worker_created, approximated): (Result<Built, String>, Option<(u32, u64)>, Vec<(String, String)>) = match ahead {
        Some(made) => {
            if !made.stamp.same_now(s, id)? || made.asked != given.name {
                let name = &s.map().layer(id).ok_or("no such layer")?.name;
                return Err(format!("{name}: the map or its view changed while the labels were placed: convert again"));
            }
            s.crs_converted_elsewhere.extend(made.approximated.iter().cloned());
            #[cfg(not(target_arch = "wasm32"))]
            let created = made.created_layer;
            #[cfg(target_arch = "wasm32")]
            let created = None;
            (made.built, created, made.approximated)
        }
        None => {
            // Its features, all of them: a copy of a layer read in place holds those of its whole source.
            let live = s.map().layer(id).ok_or("no such layer")?;
            let (l, unread) = if live.is_streamed() {
                let (ds, unread) = super::whole::take_or_read(s, id)?;
                (whole_copy(s.map().layer(id).ok_or("no such layer")?, ds), Some(unread))
            } else {
                (live.clone(), None)
            };
            #[cfg(not(target_arch = "wasm32"))]
            let before_approx = if recording {
                let _ = rustgis_data::raster::crs::take_converted();
                true
            } else {
                false
            };
            let built = place(s.map().detached(), given.view_size, &l, given.limit).and_then(|placed| build(&l, &given, placed, unread));
            #[cfg(not(target_arch = "wasm32"))]
            let approx = if before_approx {
                let a = rustgis_data::raster::crs::take_approximated();
                s.crs_converted_elsewhere.extend(a.iter().cloned());
                a
            } else {
                Vec::new()
            };
            #[cfg(target_arch = "wasm32")]
            let approx = Vec::new();
            (built, None, approx)
        }
    };
    #[cfg(target_arch = "wasm32")]
    let _ = (worker_created, approximated);
    let built = match built {
        Ok(built) => built,
        Err(err) => {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(stamp) = stamp {
                super::gp::record_read(
                    s,
                    "labels.convert",
                    p,
                    ConvertAhead { stamp, asked: given.name, built: Err(err.clone()), approximated, created_layer: None },
                );
            }
            return Err(err);
        }
    };
    #[cfg(not(target_arch = "wasm32"))]
    let recorded_built = recording.then(|| built.clone());
    let (out, _new_id) = land(s, id, built)?;
    #[cfg(not(target_arch = "wasm32"))]
    {
        let new_id = _new_id;
        if let (Some((worker_id, worker_instance)), Some(live_instance)) =
            (worker_created, s.map().layer(new_id).map(rustgis_map::Layer::instance_id))
        {
            super::gp::bind_replayed_layer(s, worker_map.unwrap_or(map_instance), worker_id, worker_instance, new_id, live_instance);
        }
        if let (Some(stamp), Some(built)) = (stamp, recorded_built) {
            let created_layer = s.map().layer(new_id).map(|l| (new_id, l.instance_id()));
            let created = created_layer.map(|(lid, inst)| (map_instance, lid, inst)).into_iter().collect();
            super::gp::record_read_with_layers(
                s,
                "labels.convert",
                p,
                ConvertAhead { stamp, asked: given.name, built: Ok(built), approximated, created_layer },
                created,
            );
        }
    }
    Ok(out)
}

/// [`Layer::visible_rows`] of `l` (a layer in memory, or a copy holding its whole source), its
/// definition query evaluated looking at Cancel, with the rows counted for the progress.
fn checked_visible_rows(l: &Layer) -> Result<Vec<bool>, String> {
    let n = l.dataset.features.len();
    let query = match rustgis_data::rows::Query::compile(l.definition_query.as_deref(), &l.dataset) {
        Ok(query) if query.is_filtered() => query,
        // No query, or one that doesn't read: every feature, as the map draws them then.
        _ => return Ok(vec![true; n]),
    };
    let env = rustgis_data::query::Env::default();
    rustgis_data::progress::begin(n);
    let mut rows = Vec::with_capacity(n);
    for row in 0..n {
        if row % 1024 == 0 {
            rustgis_data::progress::step((n - row).min(1024)).map_err(|e| e.to_string())?;
        }
        rows.push(query.matches(&l.dataset, row, &env));
    }
    Ok(rows)
}

/// The annotation for layer `l` (its features all of its source's when it is read in place), its
/// labels as `placed` has them: built from nothing but what it is given, so it can be made on a
/// thread of its own, looking at Cancel as it goes.
fn build(l: &Layer, g: &Given, placed: Placed, unread: Option<super::whole::Unread>) -> Result<Built, String> {
    let (scale, paused) = (g.scale, g.paused);
    let fields: Vec<Option<usize>> = l.labels.in_order().map(|c| l.dataset.field_index(&c.field)).collect();
    // Its classes' expressions, as the map draws them now (at its scale).
    let exprs: Vec<Option<rustgis_map::label_by::LabelExprs>> =
        l.labels.in_order().map(|c| rustgis_map::label_by::LabelExprs::new(&c.by, &l.dataset, Some(scale))).collect();
    // A line's labels along it keep the line's angle, not the expression's, as the map draws
    // them: decided for each feature by its geometry.
    let along = |c: &LabelClass, g: Option<&Geometry>| c.placement.along_line() && matches!(g, Some(Geometry::Line(_)));
    let only_lines = !l.has_geometry(GeometryType::Point) && !l.has_geometry(GeometryType::Polygon);
    let by_text = |i: usize| exprs.get(i).and_then(Option::as_ref).filter(|e| e.has_text());
    if fields.iter().all(Option::is_none) && (0..fields.len()).all(|i| by_text(i).is_none()) {
        return Err("the layer has no label field".into());
    }
    let classes = !l.labels.classes.is_empty();
    // Not placed paused, or with more to draw than there is memory for: then at label points.
    let Placed { too_many, sites } = placed;
    let placing = !paused && !too_many;
    // Labels the view didn't place, left at their feature's label point.
    let mut not_placed = 0usize;
    let rows = checked_visible_rows(l)?;
    let matcher = LabelMatcher::new(&l.labels, &l.dataset, Some(scale));
    let mut out_fields = vec![Field::new("TEXT", FieldType::Text)];
    if classes {
        out_fields.push(Field::new("CLASS", FieldType::Text));
    }
    // Each label's size, colour and angle by expression kept as fields the annotation's classes
    // draw by, when a class has them.
    let kept = |pick: fn(&rustgis_map::label_by::LabelBy) -> bool| l.labels.in_order().any(|c| c.visible && pick(&c.by));
    let (by_size, by_color) = (kept(|b| b.size.is_some()), kept(|b| b.color.is_some()));
    let along_only: Vec<bool> = l.labels.in_order().map(|c| only_lines && c.placement.along_line()).collect();
    let by_angle = l.labels.in_order().zip(&along_only).any(|(c, along)| c.visible && c.by.angle.is_some() && !along)
        || sites.iter().any(|((_, i), site)| site.angle.is_some() && along_only.get(*i) == Some(&false));
    // A label drawn smaller to fit keeps that size in SIZE too.
    let size_field = by_size || sites.values().any(|site| site.size.is_some());
    // A label the map draws a line from back to its feature (one a callout or repel moved, or one
    // moved by hand in a class with callouts) keeps that point in FROM_X and FROM_Y, for its line
    // (#4558, #4528).
    let class_list: Vec<&rustgis_map::LabelClass> = l.labels.in_order().collect();
    let draws_lines = |i: usize| class_list.get(i).is_some_and(|c| c.visible && (c.callout.is_some() || c.repel.is_some()));
    // The classes with such a label.
    let lined: std::collections::HashSet<usize> =
        sites.iter().filter(|((_, i), site)| site.callout && draws_lines(*i)).map(|((_, i), _)| *i).collect();
    let callout_fields = !lined.is_empty();
    // Labels drawn with a line that keep their feature's point.
    let (mut kept_callouts, mut lost_callouts) = (0usize, 0usize);
    // Texts cut to their most characters, said once.
    let mut cut = 0usize;
    // Labels along lines made upright points on them (not those moved by hand), and of them those
    // whose class repeats along lines (each converted once), said once each.
    let (mut flattened, mut repeated) = (0usize, 0usize);
    // And labels moved along their lines, made upright where they were, or not drawn, on their lines.
    let (mut unslid, mut unslid_onto) = (0usize, 0usize);
    for (on, name, kind) in
        [(size_field, "SIZE", FieldType::Double), (by_color, "COLOR", FieldType::Text), (by_angle, "ANGLE", FieldType::Double)]
    {
        if on {
            out_fields.push(Field::new(name, kind));
        }
    }
    // After SIZE, COLOR and ANGLE: Dataset::push is positional, in the order the values are attached.
    if callout_fields {
        out_fields.push(Field::new("FROM_X", FieldType::Double));
        out_fields.push(Field::new("FROM_Y", FieldType::Double));
    }
    let mut ds = Dataset::new(g.name.clone().unwrap_or_else(|| format!("{} Annotation", l.name)), GeometryType::Point, out_fields);
    // Made in the labelled layer's own coordinates when it holds them in a projected system, as
    // the analysis tools work in it (rustgis_analysis::works_in): a label point found there, as a
    // map in that system draws it (#2032 C2e-5). Else made in longitude/latitude, then held as the
    // labelled layer is (Dataset::hold_as).
    let system = (l.dataset.coord_crs(), l.dataset.crs);
    let own = rustgis_analysis::works_in(system.0);
    let mut moved = Vec::new();
    let to = l.dataset.drawn_conversion().map_err(|e| format!("{}: {e}", l.name))?;
    // A moved label's place, kept in longitude/latitude, in the layer's own system.
    let to_own = if own { Some(rustgis_data::raster::Crs::LonLat.to(system.0).map_err(|e| format!("{}: {e}", l.name))?) } else { None };
    // A moved label is drawn where the map puts its place, by the direct operation into the
    // map's system when there is one (Dataset::shown_through): its annotation is put at the
    // layer's coordinates the map draws there, given in longitude/latitude through WGS 84 as
    // hold_as reads them back.
    let shown = match l.dataset.shown_through() {
        Some(_) => Some(l.dataset.shown_from_lonlat().map_err(|e| format!("{}: {e}", l.name))?),
        None => None,
    };
    // Those the map's way doesn't reach are put through WGS 84, and said; in the layer's own
    // system, those WGS 84 can't put there either are left at their feature's label point, and
    // said.
    let astray = std::cell::Cell::new(0usize);
    let unplaced = std::cell::Cell::new(0usize);
    // Features left without annotation, a place of theirs having none in longitude/latitude.
    let mut unplaced_features = 0usize;
    // `None` for one left at its feature's label point, which isn't moved there any more.
    let put_at = |[x, y]: [f64; 2]| -> Option<Coord> {
        let c = Coord::new(x, y);
        let by_map = shown.as_ref().map(|back| back.point(c).filter(|c| c.is_finite()));
        let Some(to_own) = &to_own else {
            return Some(match by_map {
                None => c,
                Some(own) => own.and_then(|own| to.point(own)).filter(|l| l.is_finite()).unwrap_or_else(|| {
                    astray.set(astray.get() + 1);
                    c
                }),
            });
        };
        match by_map {
            Some(Some(own)) => Some(own),
            by_map => match to_own.point(c).filter(|c| c.is_finite()) {
                Some(own) => {
                    astray.set(astray.get() + usize::from(by_map.is_some()));
                    Some(own)
                }
                None => {
                    unplaced.set(unplaced.get() + 1);
                    None
                }
            },
        }
    };
    // A class's label text for a row, and whether it was cut: `None` when it gives none (no
    // expression or field, an expression with no value, a null field), so no label is made.
    let text_of = |i: usize, row: usize| -> Option<(String, bool)> {
        match by_text(i).and_then(|e| e.text_cut(&l.dataset, row)) {
            Some(Some((t, was_cut))) => Some((t, was_cut)),
            Some(None) => None,
            None => {
                let fi = fields.get(i).copied().flatten()?;
                let v = l.dataset.value(row, fi);
                (!v.is_null()).then(|| (v.to_string(), false))
            }
        }
    };
    let total = l.dataset.features.len();
    rustgis_data::progress::begin(total);
    for (row, ft) in l.dataset.features.rows().enumerate() {
        if row % 1024 == 0 {
            rustgis_data::progress::step((total - row).min(1024)).map_err(|e| e.to_string())?;
        }
        if rows.get(row) != Some(&true) {
            continue;
        }
        // In the system the annotation layer is made in (above).
        let Some(g) = ft.geometry() else { continue };
        // One with a place that can't be given in longitude/latitude, which the map doesn't
        // draw either, becomes no annotation, and is said.
        let g = if own {
            g
        } else if let Some(g) = rustgis_data::Dataset::converted_row_to_lonlat(&to, g) {
            g
        } else {
            // Counted only when it has a label to convert: a visible class giving it text.
            unplaced_features += usize::from(matcher.classes_of(&l.dataset, row).any(|(i, c)| c.visible && text_of(i, row).is_some()));
            continue;
        };
        let Some(at) = g.label_point() else { continue };
        for (i, class) in matcher.classes_of(&l.dataset, row).filter(|(_, c)| c.visible) {
            let Some((text, was_cut)) = text_of(i, row) else { continue };
            cut += usize::from(was_cut);
            let along_line = along(class, ft.geometry().as_deref());
            let site = sites.get(&(ft.id(), i)).filter(|_| !along_line);
            // Drawn on more lines to fit (#3779, #4528), it keeps those breaks; a wrapped one is the
            // class's to wrap.
            let stacked = site
                .and_then(|site| site.text.as_ref())
                .filter(|t| rustgis_map::symbology::broken(&class.wrap(&text), t.split('\n').count()).as_ref() == Some(*t));
            let mut attrs = vec![Attr::Text(stacked.cloned().unwrap_or(text))];
            if classes {
                attrs.push(Attr::Text(class.name.clone()));
            }
            // A label moved by hand becomes an annotation where it was put, and stays moved there
            // (its class's offset leaves it).
            // One that can't be placed in the layer's own system stays at its label point, and
            // isn't moved in the annotation's labels either.
            // One kept beside its line is put where it is drawn there; while its class places
            // labels otherwise, its place on the line waits, as on the map.
            let kept = class.moved_label(ft.id()).filter(|m| m.line.is_none() || class.placement.along_line());
            let slid = kept.filter(|m| m.line.is_some() && along_line);
            let moved_to = kept.filter(|_| slid.is_none()).map(|m| m.at);
            let (put, at) = match moved_to.map(|put| (put, put_at(put))) {
                None if let Some(m) = slid => {
                    let held = ft.geometry();
                    let there = match sites.get(&(ft.id(), i)) {
                        // (On its feature's label point, that.)
                        Some(site) => site.at.or_else(|| l.dataset.geometry_to_lonlat(held.as_deref()?).ok()?.label_point()),
                        // Not placed: on the line itself, as it is now.
                        None => held.as_deref().and_then(|g| line_on_plane(&l.dataset, g)).and_then(|parts| {
                            let along = m.line.map(|l| l.along);
                            let on = nearest_on_line(&parts, on_plane(Coord::new(m.at[0], m.at[1])), along, 1.0)?;
                            Some(rustgis_geom::merc_to_lonlat(Coord::new(on.point.0, on.point.1)))
                        }),
                    };
                    let there = there.map(|c| [c.x, c.y]);
                    match there.and_then(put_at) {
                        Some(placed) => (there, placed),
                        None => (None, at),
                    }
                }
                Some((put, Some(placed))) => (Some(put), placed),
                Some((_, None)) => (None, at),
                None => {
                    let placed = site.and_then(|site| site.at).and_then(|c| put_at([c.x, c.y]));
                    let unseen = site.is_none() && !along_line && placing;
                    not_placed += usize::from(unseen);
                    (None, placed.unwrap_or(at))
                }
            };
            let e = exprs.get(i).and_then(Option::as_ref);
            let number = |v: Option<f32>| v.map_or(Attr::Null, |v| Attr::Float(f64::from(v)));
            if size_field {
                attrs.push(number(site.and_then(|site| site.size).or_else(|| e.and_then(|e| e.size(&l.dataset, row)))));
            }
            if by_color {
                let c = e.and_then(|e| e.color(&l.dataset, row));
                attrs.push(c.map_or(Attr::Null, |c| Attr::Text(format!("{},{},{},{}", c.r(), c.g(), c.b(), c.a()))));
            }
            if by_angle {
                let turns = class.by.angle.is_some() && !along_line;
                let by_expr = || e.filter(|_| turns).and_then(|e| e.angle(&l.dataset, row));
                // The expression's own number where it draws the same (kept upright, half a turn).
                let angle = match (by_expr(), site.and_then(|site| site.angle)) {
                    (Some(e), Some(a)) if ((e - a + 90.0).rem_euclid(180.0) - 90.0).abs() < 0.01 => Some(e),
                    (e, a) => a.or(e),
                };
                attrs.push(number(angle));
            }
            if callout_fields {
                // The feature's own point, in longitude and latitude, for a label the map draws a line from.
                let may_have_line = draws_lines(i) && !along_line;
                let drawn = site.filter(|site| may_have_line && site.callout);
                let (from, lost) = kept_line(drawn);
                kept_callouts += usize::from(from.is_some());
                lost_callouts += usize::from(lost);
                let [x, y] = from.map_or([Attr::Null, Attr::Null], |c| [Attr::Float(c.x), Attr::Float(c.y)]);
                attrs.extend([x, y]);
            }
            ds.push(Some(Geometry::Point(at)), attrs);
            let flat = moved_to.is_none() && along_line;
            flattened += usize::from(flat && slid.is_none());
            unslid += usize::from(slid.is_some());
            unslid_onto += usize::from(slid.is_some() && !sites.contains_key(&(ft.id(), i)));
            repeated += usize::from(flat && slid.is_none() && class.repeat.is_some());
            if let (Some(put), Some(new)) = (put, ds.features.rows().next_back()) {
                moved.push((i, new.id(), put));
            }
        }
    }
    if ds.features.is_empty() {
        if unplaced_features > 0 {
            return Err(format!(
                "the layer has no labels to convert: {unplaced_features} feature(s) have a place that can't be given in longitude/latitude"
            ));
        }
        return Err("the layer has no labels to convert".into());
    }
    let mut labels = l.labels.clone();
    labels.enabled = true;
    // The classes that count, as for the layer's own labels.
    labels.classes.truncate(MAX_LABEL_CLASSES);
    // (By their places in the labeling order: the classes, then Default.)
    for (i, c) in labels.classes.iter_mut().chain(std::iter::once(&mut labels.default)).enumerate() {
        c.field = "TEXT".into();
        // On its point, never round it: an annotation stays where it is (#1011).
        c.placement = LabelPlacement::Center;
        c.other_positions = false;
        c.slide = false;
        // And on one line, not moved again.
        c.stack = false;
        c.min_size = None;
        // A class that repels draws its lines with callouts off: they are turned on for them, at
        // their shortest reach, as a line kept is drawn however long it is (#4528).
        if c.repel.take().is_some() && c.callout.is_none() && lined.contains(&i) {
            c.callout = rustgis_map::symbology::callout_reach(*rustgis_map::symbology::CALLOUT_REACH.start());
        }
        // The places read already include it. Paused, none were read, so it stays.
        if placing {
            c.offset = [0.0; 2];
            // Nor curved along its guide again from there.
            c.guide = None;
        }
        // The annotations have none of the fields that ranked the labels (#4826).
        (c.priority, c.priority_reversed) = (None, false);
        // Not along a line any more, so its distance from one goes too (#1187).
        c.line_offset = 0.0;
        c.overrun = None;
        // The line of a label a callout or repel moved starts at its feature's point (#4558).
        // Only a class that draws lines: one with callouts off has none to start.
        c.callout_from = (callout_fields && c.callout.is_some()).then(|| ["FROM_X".to_owned(), "FROM_Y".to_owned()]);
        // At a dot where the map drew one for all the class's lines (#4825): of points' and polygons'
        // labels together none has, as a point's line starts at its marker.
        c.callout_dot = c.callout_from.is_some()
            && lined.contains(&i)
            && sites.iter().all(|((_, class), site)| *class != i || !site.callout || site.dot);
        // The annotations' ids aren't the features': each moved label is already at its place.
        c.moved.clear();
        // Each class picks the points it labelled, Default too once there are others (#732):
        // with no clause it would label theirs as well.
        c.where_ = classes.then(|| format!("\"CLASS\" = '{}'", c.name.replace('\'', "''")));
        // Its text is in TEXT; its size, colour and angle by expression in their fields.
        let field = |on: bool, had: &Option<String>, name: &str| (on && had.is_some()).then(|| format!("\"{name}\""));
        c.by = rustgis_map::label_by::LabelBy {
            text: None,
            // Empty in SIZE, the class's own.
            size: size_field.then(|| "\"SIZE\"".into()),
            color: field(by_color, &c.by.color, "COLOR"),
            angle: by_angle.then(|| "\"ANGLE\"".into()),
        };
    }
    // (Numbered as the labeling order is: the classes, then Default.)
    let dotless = |i: usize| !labels.classes.get(i).unwrap_or(&labels.default).callout_dot;
    let lost_dots = sites.iter().filter(|((_, i), site)| site.dot && site.from.is_some() && lined.contains(i) && dotless(*i)).count();
    for (class, id, at) in moved {
        labels.classes.get_mut(class).unwrap_or(&mut labels.default).move_label(id, Some(at));
    }
    let scales = (l.min_scale, l.max_scale);
    // Before the labelled layer changes, so a cancel leaves it as it was.
    let held = if own {
        (ds.held_in, ds.crs) = system;
        None
    } else {
        super::workflows::hold_as_in(g.project_crs, &mut ds, system)?
    };
    Ok(Built {
        ds,
        labels,
        layer: l.name.clone(),
        scales,
        system,
        paused,
        too_many,
        scale,
        view_size: g.view_size,
        cut,
        flattened,
        unslid,
        unslid_onto,
        repeated,
        not_placed,
        kept_callouts,
        lost_callouts,
        lost_dots,
        astray: astray.get(),
        unplaced: unplaced.get(),
        unplaced_features,
        held,
        unread,
    })
}

/// Adds the annotation `built` to the map, turns the labelled layer `id`'s own labels off, and says
/// what there is to say: the one undoable step, made on the app's thread.
fn land(s: &mut Session, id: u32, built: Built) -> Result<(Value, u32), String> {
    let Built {
        ds,
        labels,
        layer,
        scales: (min_scale, max_scale),
        system,
        paused,
        too_many,
        scale,
        view_size,
        cut,
        flattened,
        unslid,
        unslid_onto,
        repeated,
        not_placed,
        kept_callouts,
        lost_callouts,
        lost_dots,
        astray,
        unplaced,
        unplaced_features,
        held,
        unread,
    } = built;
    let n = ds.features.len();
    let unplaced_features_note = (unplaced_features > 0).then(|| {
        NoticeText::format(
            "{name}: {n} feature(s) of {layer} have a place that can't be given in longitude/latitude, so their labels aren't converted",
            [("name", ds.name.clone().into()), ("n", unplaced_features.to_string().into()), ("layer", layer.clone().into())],
        )
    });
    let flattened_note = (flattened > 0).then(|| {
        NoticeText::format(
            "{name}: {n} label(s) along lines made upright points at their lines' middle vertex, no longer laid along the line",
            [("name", ds.name.clone().into()), ("n", flattened.to_string().into())],
        )
    });
    let unslid_note = (unslid > unslid_onto).then(|| {
        NoticeText::format(
            "{name}: {n} label(s) moved along their lines are now upright points where they were, no longer laid along the line",
            [("name", ds.name.clone().into()), ("n", (unslid - unslid_onto).to_string().into())],
        )
    });
    let unslid_onto_note = (unslid_onto > 0).then(|| {
        NoticeText::format(
            "{name}: {n} label(s) moved along their lines weren't drawn (outside the view, or labels not placed) and are now upright points on the lines themselves",
            [("name", ds.name.clone().into()), ("n", unslid_onto.to_string().into())],
        )
    });
    let repeated_note = (repeated > 0).then(|| {
        NoticeText::format(
            "{name}: {n} label(s) whose class repeats along lines converted once each",
            [("name", ds.name.clone().into()), ("n", repeated.to_string().into())],
        )
    });
    let astray_note = (astray > 0).then(|| {
        NoticeText::format(
            "{name}: {n} label(s) the map's own conversion doesn't reach put through WGS 84, which may be some decimetres from where they were drawn",
            [("name", ds.name.clone().into()), ("n", astray.to_string().into())],
        )
    });
    let unplaced_note = (unplaced > 0).then(|| {
        NoticeText::format(
            "{name}: {n} label(s) whose place can't be given in {system} became annotation at their feature's label point",
            [("name", ds.name.clone().into()), ("n", unplaced.to_string().into()), ("system", system.0.label().into())],
        )
    });
    let cut_note = (cut > 0).then(|| {
        format!(
            "{}: {cut} label text{} cut to {} characters",
            ds.name,
            if cut == 1 { "" } else { "s" },
            rustgis_map::label_by::MAX_LABEL_TEXT
        )
    });
    let placed_note = if paused {
        NoticeText::format(
            "{name}: the map's labels are paused, so each label not moved by hand is at its feature's label point and the classes keep their offset and guide",
            [("name", ds.name.clone().into())],
        )
    } else if too_many {
        NoticeText::format(
            "{name}: too many features to place their labels in the free memory, so each label not moved by hand is at its feature's label point and the classes keep their offset and guide; to place them, hide other layers, or export the features you need to a new layer and convert that with the others hidden",
            [("name", ds.name.clone().into())],
        )
    } else {
        NoticeText::format(
            "{name}: labels placed at 1:{scale}, as in a {w} × {h} view",
            [
                ("name", ds.name.clone().into()),
                ("scale", format!("{scale:.0}").into()),
                ("w", format!("{:.0}", view_size.0).into()),
                ("h", format!("{:.0}", view_size.1).into()),
            ],
        )
    };
    let not_placed_note = (not_placed > 0).then(|| {
        NoticeText::format(
            "{name}: {n} label(s) weren't placed in that view (outside it, hidden, out of scale range, with no room, not held by the label lock or past the 20,000 labels a view considers) and are at their feature's label point",
            [("name", ds.name.clone().into()), ("n", not_placed.to_string().into())],
        )
    });
    let callouts_kept_note = (kept_callouts > 0).then(|| {
        NoticeText::format(
            "{name}: {n} label(s) with a line to their feature keep their point for that line; a label whose text covers its point draws none",
            [("name", ds.name.clone().into()), ("n", kept_callouts.to_string().into())],
        )
    });
    let callouts_lost_note = lost_lines_note(&ds.name, lost_callouts, lost_dots);
    if let Some(held) = held {
        s.notify(held, false);
    }
    if let Some(src) = s.map_mut().layer_mut(id) {
        src.labels.enabled = false;
    }
    let new_id = super::layer::add_dataset(s, ds);
    if let Some(a) = s.map_mut().layer_mut(new_id) {
        // The annotation is all text: the points themselves are invisible.
        let clear = Rgba::new(0, 0, 0, 0);
        a.renderer = Renderer::Single(Symbol { fill: clear, stroke: clear, stroke_width: 0.0, size: 0.0, marker: Default::default() });
        a.labels = labels;
        a.min_scale = min_scale;
        a.max_scale = max_scale;
    }
    // Locked, the labels are locked again where they're placed next, the annotation's with them:
    // the lock taken before holds none of its labels, so it would draw none (#4265).
    let m = s.map_mut();
    if m.label_lock.is_some() {
        m.label_lock = None;
        m.label_lock_line_anchors.clear();
    }
    // Text cut, and labels of features it can't place, are lost from the annotation.
    if let Some(note) = cut_note {
        s.say(rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::ChangedCut, note));
    }
    if let Some(note) = unplaced_note {
        s.notify_loss(rustgis_data::loss::LossCode::ChangedPosition, note);
    }
    if too_many {
        s.notify_loss(rustgis_data::loss::LossCode::ChangedPosition, placed_note);
    } else {
        s.notify_text(placed_note, false);
    }
    if let Some(note) = not_placed_note {
        s.notify_loss(rustgis_data::loss::LossCode::ChangedPosition, note);
    }
    if let Some(note) = callouts_lost_note {
        s.notify_loss(rustgis_data::loss::LossCode::DroppedCalloutLine, note);
    }
    if let Some(note) = callouts_kept_note {
        s.notify_text(note, false);
    }
    for note in [flattened_note, repeated_note].into_iter().flatten() {
        s.notify_text(note, false);
    }
    for note in [unslid_note, unslid_onto_note].into_iter().flatten() {
        s.notify_loss(rustgis_data::loss::LossCode::ChangedPosition, note);
    }
    if let Some(note) = astray_note {
        s.notify_loss(rustgis_data::loss::LossCode::ApproximatedTransformation, note);
    }
    if let Some(note) = unplaced_features_note {
        s.notify_loss(rustgis_data::loss::LossCode::DroppedFeature, note);
    }
    if let Some(unread) = &unread {
        unread.say(s);
    }
    Ok((json!({"layer": new_id, "annotations": n}), new_id))
}

#[cfg(test)]
mod callout_line_tests {
    use super::*;

    fn site(callout: bool, from: Option<Coord>) -> Site {
        Site { at: None, angle: None, text: None, size: None, callout, dot: false, from }
    }

    /// A line whose start the map couldn't give in longitude and latitude (the inverse projection
    /// failed or wasn't finite) is lost and counted; one that has it is kept; a label with no line
    /// or not placed loses nothing (#4558).
    #[test]
    fn a_line_without_a_start_is_lost_and_one_with_it_is_kept() {
        let start = Coord::new(1.5, -2.5);
        assert_eq!(kept_line(Some(&site(true, Some(start)))), (Some(start), false));
        assert_eq!(kept_line(Some(&site(true, None))), (None, true));
        assert_eq!(kept_line(None), (None, false), "not placed: no line either side");
    }

    #[test]
    fn the_lost_line_notice_names_the_layer_and_the_count() {
        assert!(lost_lines_note("Cities", 0, 0).is_none());
        let said = lost_lines_note("Cities", 3, 0).unwrap().english();
        assert!(said.starts_with("Cities: 3 callout line(s) couldn't be kept"), "{said}");
        let dots = lost_lines_note("Cities", 0, 2).unwrap().english();
        assert!(dots.starts_with("Cities: 2 callout line(s) lost the dot they start at"), "{dots}");
        let both = lost_lines_note("Cities", 3, 2).unwrap().english();
        assert!(
            both.contains("3 callout line(s) couldn't be kept") && both.contains("2 callout line(s) lost the dot they start at"),
            "{both}"
        );
    }

    /// Lines lost by a class with callouts and by one that repels without them (#4528) are said in
    /// one notice, and only they are: the third line keeps its start.
    #[test]
    fn lines_two_classes_lose_are_said_in_one_notice() {
        let mut s = Session::new(crate::sample::world_project());
        s.run("labels.class.add", &json!({"layer": "Cities", "name": "Big", "where": "pop_max > 5000000"})).unwrap();
        s.run("labels.placement", &json!({"layer": "Cities", "class": "Big", "callout": 60})).unwrap();
        s.run("labels.placement", &json!({"layer": "Cities", "class": "Default", "repel": true})).unwrap();
        let l = s.map().layer_by_name("Cities").unwrap().clone();
        let matcher = LabelMatcher::new(&l.labels, &l.dataset, None);
        // The labels of one class (by its place in the labeling order), as many as asked.
        let of = |class: usize, n: usize| {
            let ids = l.dataset.features.rows().enumerate();
            let ids = ids.filter(|(row, _)| matcher.classes_of(&l.dataset, *row).any(|(i, _)| i == class)).map(|(_, f)| f.id());
            ids.take(n).map(|id| (id, class)).collect::<Vec<_>>()
        };
        // One label a callout moved and one of two repel moved, whose start couldn't be given.
        let (callout, repel) = (of(0, 1), of(1, 2));
        assert_eq!((callout.len(), repel.len()), (1, 2));
        let start = Some(Coord::new(1.5, -2.5));
        let starts = [None, None, start];
        let sites = callout.into_iter().chain(repel).zip(starts).map(|(k, from)| (k, site(true, from))).collect();
        let built = build(&l, &Given::of(&s, &json!({})), Placed { too_many: false, sites }, None).unwrap();
        let mark = s.notice_mark();
        land(&mut s, l.id, built).unwrap();
        let said = s.notices_since(mark);
        let lost: Vec<&str> =
            said.iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalloutLine)).map(|n| n.text.as_str()).collect();
        assert!(matches!(lost[..], [one] if one.starts_with("Cities Annotation: 2 callout line(s) couldn't be kept")), "{lost:?}");
    }

    /// Dropping both a line and a dot in one conversion emits a single DroppedCalloutLine notice
    /// carrying both counts (#4825).
    #[test]
    fn lost_lines_and_lost_dots_are_said_in_one_notice() {
        let mut s = Session::new(crate::sample::world_project());
        s.run("labels.placement", &json!({"layer": "Cities", "repel": true})).unwrap();
        let l = s.map().layer_by_name("Cities").unwrap().clone();
        let ids: Vec<u64> = l.dataset.features.rows().take(3).map(|f| f.id()).collect();
        assert_eq!(ids.len(), 3);
        let start = Some(Coord::new(1.5, -2.5));
        let sites = [
            ((ids[0], 0), Site { dot: true, ..site(true, None) }),
            ((ids[1], 0), Site { dot: true, ..site(true, start) }),
            ((ids[2], 0), Site { dot: false, ..site(true, start) }),
        ]
        .into_iter()
        .collect();
        let built = build(&l, &Given::of(&s, &json!({})), Placed { too_many: false, sites }, None).unwrap();
        let mark = s.notice_mark();
        land(&mut s, l.id, built).unwrap();
        let lost: Vec<&str> = s
            .notices_since(mark)
            .iter()
            .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCalloutLine))
            .map(|n| n.text.as_str())
            .collect();
        assert_eq!(lost.len(), 1, "one DroppedCalloutLine notice: {lost:?}");
        assert!(
            lost[0].contains("1 callout line(s) couldn't be kept") && lost[0].contains("1 callout line(s) lost the dot they start at"),
            "{lost:?}"
        );
    }

    /// Rows a script's line changed on its copy are told by what they hold: equal ones made apart
    /// are the same, and one value, place or field that differs isn't (#6133). Rows it left alone
    /// are told by identity, as before, and keep no hash.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn rows_a_script_changed_are_told_by_what_they_hold() {
        let mut s = Session::new(crate::sample::world_project());
        let id = s.map().layer_by_name("Cities").unwrap().id;
        let apart = |s: &mut Session, change: &dyn Fn(&mut Vec<rustgis_data::Feature>)| {
            let ds = &mut s.map_mut().layer_mut(id).unwrap().dataset;
            let mut rows: Vec<_> = ds.features.rows().map(|row| row.to_feature()).collect();
            change(&mut rows);
            ds.features = rows.into();
        };
        let started = s.map().layers.iter().map(|l| l.dataset.features.allocation_key()).collect::<Vec<_>>();
        apart(&mut s, &|_| {});
        s.copied_rows = started;
        let mut stamp = Stamp::of(&s, id);
        assert!(stamp.same_now(&mut s, id).unwrap());
        apart(&mut s, &|_| {});
        assert!(!stamp.same_now(&mut s, id).unwrap(), "no hash was kept: told by identity");
        stamp = Stamp::of(&s, id);
        stamp.keep_changed(&mut s).unwrap();
        assert_eq!(s.row_hashes.len(), 1);
        stamp.keep_changed(&mut s).unwrap();
        assert_eq!(s.row_hashes.len(), 1, "made once for the same rows");
        s.map_mut().layer_mut(id).unwrap().geometry_rev += 1;
        assert!(!stamp.same_now(&mut s, id).unwrap(), "the same rows, drawn elsewhere");
        let kept = stamp.layers.iter().filter(|l| l.rows.as_ref().is_some_and(|rows| rows.changed.is_some())).map(|l| l.id);
        assert_eq!(kept.collect::<Vec<_>>(), [id], "only the layer changed is hashed");
        apart(&mut s, &|_| {});
        assert!(stamp.same_now(&mut s, id).unwrap(), "equal rows, not shared");
        stamp.grids = stamp.grids.wrapping_add(1);
        assert!(!stamp.same_now(&mut s, id).unwrap(), "a datum grid arrived: refused even for equal rows");
        stamp.grids = stamp.grids.wrapping_sub(1);
        let changes: [&dyn Fn(&mut Vec<rustgis_data::Feature>); 2] =
            [&|rows| rows[3] = rustgis_data::Feature::new(rows[3].id, rows[3].geometry.clone(), vec![]), &|rows| {
                rows[3] = rustgis_data::Feature::new(rows[3].id, None, rows[3].attrs.clone())
            }];
        for change in changes {
            let was = s.map().layer(id).unwrap().dataset.features.clone();
            apart(&mut s, change);
            assert!(!stamp.same_now(&mut s, id).unwrap());
            s.map_mut().layer_mut(id).unwrap().dataset.features = was;
        }
        s.map_mut().layer_mut(id).unwrap().dataset.fields[0].name.push('2');
        assert!(!stamp.same_now(&mut s, id).unwrap(), "a field renamed");
    }
}
