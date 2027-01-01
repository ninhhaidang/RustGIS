//! Data › Data Design (domains, subtypes, attribute rules, contingent values), Archiving and
//! Relationships, and Edit › Manage Edits, Snapping, Features (modify tools), Elevation and
//! Corrections. Every feature edit goes through [`apply`], which enforces the layer's design.

use rustgis_data::value::PastClasses;
use rustgis_data::{Feature, FieldType, Geometry, GeometryType, GeometryZ, RowRef, Value, ValueRef};
use rustgis_geom::{
    Aeqd, Coord, Extent, MAX_LAT, POLE_TOLERANCE, SphericalMean, haversine_m, lonlat_to_merc, lonlat_to_plane, merc_to_lonlat,
    plane_to_lonlat,
};
use rustgis_map::design::{
    AttributeRule, ContingentSet, Domain, DomainKind, Elevation, FeatureTemplate, Relationship, RuleKind, Subtype, Subtypes, TopologyRule,
};
use serde_json::{Value as Json, json};
use std::borrow::Cow;
use std::collections::HashMap;

use super::{b, f, kept, need_feature_layer, ps};
use crate::{CmdResult, CommandSpec as C, OnACopy, Session};

mod shared_vertex;
mod sketch;
pub use sketch::{MAX_LINE, trace_between};
mod snap_derived;
mod snap_vertex;

/// One edited feature: its state before (none for an insert) and its row after (none for a
/// delete). The state before is the whole row ([`Feature`]) or, for an edit of one cell,
/// [`Before`].
pub(crate) struct Change<B = Feature> {
    pub before: Option<B>,
    pub row: Option<usize>,
}

/// An edited row's state before the edit, for an edit that may have changed only one cell.
pub(crate) enum Before {
    /// The whole row.
    Row(Feature),
    /// Only field `field` changed, from `value`: the geometry and every other field are as they
    /// were. Not for a layer that keeps an archive, which records whole rows, nor for a delete.
    Cell { field: usize, value: Value },
}

/// What [`apply_with`] reads of a change's state before.
#[derive(Clone, Copy)]
pub(crate) enum Prior<'a> {
    Row(RowRef<'a>),
    Cell(usize, &'a Value),
}

/// A change's state before, as [`apply_with`] reads it.
pub(crate) trait AsPrior {
    fn prior(&self) -> Prior<'_>;
}

impl AsPrior for Feature {
    fn prior(&self) -> Prior<'_> {
        Prior::Row(self.as_row())
    }
}

impl AsPrior for Before {
    fn prior(&self) -> Prior<'_> {
        match self {
            Before::Row(f) => Prior::Row(f.as_row()),
            Before::Cell { field, value } => Prior::Cell(*field, value),
        }
    }
}

impl<B: AsPrior> Change<B> {
    fn before(&self) -> Option<Prior<'_>> {
        self.before.as_ref().map(AsPrior::prior)
    }
}

/// A row's state before an edit, as [`refusal`] compares it with the row now: the whole row, or
/// the old values of the only fields the edit can have changed (every other field is as it was).
pub(crate) enum Was<'a> {
    Row(RowRef<'a>),
    Cells(Vec<(usize, Cow<'a, Value>)>),
}

/// Edits since the last save, per layer: (added, modified, deleted).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EditCounts {
    pub added: usize,
    pub modified: usize,
    pub deleted: usize,
}

/// Whether a retained display expression reads area; stale field references do not count.
pub(crate) fn has_area_display(l: &rustgis_map::Layer) -> bool {
    has_area_display_with(l, &l.renderer, &l.labels, &l.symbol_by)
}

/// Like [`has_area_display`], evaluating candidate symbology (`renderer`, `labels`, `symbol_by`)
/// against `l`'s fields, definition query and display filters before applying or pasting it (#4381).
pub(crate) fn has_area_display_with(
    l: &rustgis_map::Layer,
    renderer: &rustgis_map::symbology::Renderer,
    labels: &rustgis_map::Labeling,
    by: &rustgis_map::symbol_by::SymbolBy,
) -> bool {
    let uses_area =
        |text: &str| rustgis_data::query::parse_fields(text, &l.dataset).is_ok_and(|expr| rustgis_data::query::uses_area(&expr));
    l.definition_query
        .as_deref()
        .into_iter()
        .chain(l.display_filters.iter().map(|filter| filter.where_.as_str()))
        .chain(renderer.expression())
        .chain(by.texts())
        .chain(std::iter::once(&labels.default).chain(labels.classes.iter()).flat_map(|class| {
            [&class.where_, &class.by.text, &class.by.size, &class.by.color, &class.by.angle, &class.priority]
                .into_iter()
                .filter_map(|text| text.as_deref())
        }))
        .any(uses_area)
}

/// Commands that may need a background ambiguous-area scan on pole-reaching layers before running (#4381).
pub const AREA_COMMANDS: [&str; 2] = ["style.apply", "layer.pasteSymbology"];

const AREA_KEY: &str = "ambiguous areas";

struct AreaNeeded {
    map: u64,
    layer: u32,
    measure: rustgis_map::AreasMeasure,
}

struct AreaDone {
    needed: AreaNeeded,
    areas: rustgis_data::Result<rustgis_map::source::AmbiguousAreas>,
}

struct AreaPrepared {
    done: Vec<AreaDone>,
    clipboard: Option<super::symbology_copy::SymbologyClip>,
}

/// Ask-time state preserved by [`areas_ahead`] and installed by [`install_measured_areas`].
pub(crate) struct MeasuredAreas {
    pub(crate) clipboard: Option<super::symbology_copy::SymbologyClip>,
}

fn areas_needed(s: &Session, command: &str, p: &Json) -> Vec<AreaNeeded> {
    let map = s.map().instance_id();
    let layers: Vec<&rustgis_map::Layer> = match command {
        "style.apply" => {
            let Some(name) = super::ps(p, "name") else { return Vec::new() };
            let Some(st) = s.project.styles.iter().find(|t| t.name.eq_ignore_ascii_case(name)) else { return Vec::new() };
            let Ok(id) = s.layer_id(p) else { return Vec::new() };
            let Some(l) = s.map().layer(id) else { return Vec::new() };
            if st.geometry != l.geometry_type() || !has_area_display_with(l, &st.renderer, &st.labels, &l.symbol_by) {
                return Vec::new();
            }
            vec![l]
        }
        "layer.pasteSymbology" => super::symbology_copy::area_candidates(s, p),
        _ => return Vec::new(),
    };
    layers.into_iter().filter_map(|l| Some(AreaNeeded { map, layer: l.id, measure: l.ambiguous_areas_measure()? })).collect()
}

/// Whether `command` (`style.apply` or `layer.pasteSymbology`) with `p` needs an uncached
/// ambiguous-area scan on at least one target layer (#4381).
pub fn measures_ambiguous_areas(s: &Session, command: &str, p: &Json) -> bool {
    AREA_COMMANDS.contains(&command) && !areas_needed(s, command, p).is_empty()
}

/// Prepares the background ambiguous-area scan for `style.apply` or `layer.pasteSymbology`, or
/// `None` when every target layer can answer without scanning (#4381).
pub(crate) fn areas_ahead(s: &Session, command: &str, p: &Json) -> Option<super::reads::ReadWork> {
    let needed = areas_needed(s, command, p);
    if needed.is_empty() {
        return None;
    }
    let clipboard = (command == "layer.pasteSymbology").then(|| s.symbology_clipboard.clone()).flatten();
    Some(super::reads::ahead("Checking polygon areas", AREA_KEY.into(), move || {
        let total: usize = needed.iter().map(|n| n.measure.len()).sum();
        rustgis_data::progress::begin(total);
        let mut done = Vec::with_capacity(needed.len());
        for needed in needed {
            let areas = rustgis_data::progress::check().and_then(|()| needed.measure.run());
            let cancelled = matches!(areas, Err(rustgis_data::DataError::Cancelled));
            done.push(AreaDone { needed, areas });
            if cancelled {
                break;
            }
        }
        AreaPrepared { done, clipboard }
    }))
}

/// Installs ambiguous-area counts measured off the window thread before `style.apply` or
/// `layer.pasteSymbology` mutates the map. Returns `Ok(None)` when the command ran synchronously
/// without a background scan, `Ok(Some(_))` when every measured layer installed cleanly, or `Err`
/// without mutating layer symbology if the scan was cancelled, failed, or a layer's geometry
/// changed while the scan was running (#4381).
pub(crate) fn install_measured_areas(s: &mut Session) -> Result<Option<MeasuredAreas>, String> {
    let Some(AreaPrepared { done, clipboard }) = super::reads::take::<AreaPrepared>(s, AREA_KEY) else { return Ok(None) };
    for d in &done {
        if let Err(err) = &d.areas {
            return Err(err.to_string());
        }
    }
    for AreaDone { needed: AreaNeeded { map, layer, measure }, areas } in done {
        let areas = areas.map_err(|e| e.to_string())?;
        if let Some(l) = s.project.maps.iter().find(|m| m.instance_id() == map).and_then(|m| m.layer(layer))
            && !l.keep_ambiguous_areas(&measure, areas)
        {
            return Err(format!("{} changed while checking polygon areas; retry", l.name));
        }
    }
    Ok(Some(MeasuredAreas { clipboard }))
}

/// Explain unavailable areas in retained display expressions without discarding their text.
pub(crate) fn display_area_message(l: &rustgis_map::Layer) -> Option<String> {
    display_area_messages(std::iter::once(l))
}

/// Count unavailable values across affected layers in one notice, naming the read scope.
pub(crate) fn display_area_messages<'a>(layers: impl Iterator<Item = &'a rustgis_map::Layer>) -> Option<String> {
    let (mut rings, mut features, mut names, mut windowed) = (0usize, 0usize, Vec::new(), false);
    for layer in layers.filter(|layer| has_area_display(layer)) {
        let before = features;
        // Kept with the layer, and found without reading its rings when it neither reaches both
        // poles nor spans more than 180° of longitude (#4381, #5280); a layer only that wide counts
        // none here until the background check has counted it. Applying or pasting a symbology
        // doesn't read every feature again.
        let counts = layer
            .source
            .as_ref()
            .and_then(|source| source.unavailable_areas(&layer.dataset.features))
            .unwrap_or_else(|| layer.ambiguous_areas());
        rings = rings.saturating_add(counts.rings);
        features = features.saturating_add(counts.features);
        if features > before {
            names.push(layer.name.clone());
            windowed |= layer.source.is_some();
        }
    }
    if rings == 0 {
        return None;
    }
    let scope = if windowed { "; streamed-layer counts cover only decoded features for the current views" } else { "" };
    Some(format!(
        "{} layer(s) ({}): area is ambiguous for {rings} ring(s) in {features} feature(s): {}{scope}; area values for affected features are unavailable; saved display expressions are retained",
        names.len(),
        crate::names_said(&names),
        rustgis_data::AMBIGUOUS_WHY
    ))
}

/// Source-owned refusal shared by editing conditions and their terminal errors.
pub(crate) const EDITING_DISABLED: &str = "editing is turned off (Edit › Edit)";

/// Editing is on and a feature layer is active.
pub(crate) fn need_editable(s: &Session) -> Option<&'static str> {
    if !s.map().editing.settings.enabled {
        return Some(EDITING_DISABLED);
    }
    need_feature_layer(s)
}

/// Editing is on, and a feature layer is active or the command's parameters name a standalone
/// table (`"table"`, [`Session::named_table`]).
pub(crate) fn need_editable_or_table(s: &Session) -> Option<&'static str> {
    if s.condition_table.is_some() && s.map().editing.settings.enabled {
        return None;
    }
    need_editable(s)
}

/// Editing is on and features are selected.
pub(crate) fn need_editable_selection(s: &Session) -> Option<&'static str> {
    if !s.map().editing.settings.enabled {
        return Some(EDITING_DISABLED);
    }
    super::need_selection(s)
}

/// Editing is on and features are selected, or a standalone table is named (`edit.delete` with
/// `"table"` deletes the `"rows"` it is given: a table's selection is the attribute table's own).
pub(crate) fn need_editable_selection_or_table(s: &Session) -> Option<&'static str> {
    if s.condition_table.is_some() && s.map().editing.settings.enabled {
        return None;
    }
    need_editable_selection(s)
}

/// [`need_editable_selection_or_table`], or only graphics are selected: graphics are annotations,
/// which `graphics.style` and `graphics.edit` change with editing off, so Delete removes them too.
/// A selection that holds any other layer's features, or a graphics layer with a data design (an
/// archive, say), still needs editing.
pub(crate) fn need_editable_selection_or_graphics(s: &Session) -> Option<&'static str> {
    // Not for a standalone table's rows, which are no graphics: they keep asking for editing.
    let only_graphics = s.condition_table.is_none()
        && s.map().selection_count() > 0
        && s.map().layers.iter().all(|l| l.selection.is_empty() || deletes_without_editing(l));
    if only_graphics { None } else { need_editable_selection_or_table(s) }
}

/// Whether a layer's features are deleted with editing off: a graphics layer with no data design.
/// [`apply`] keeps a deleted row in the layer's archive and checks its constraints, which a layer
/// with a design needs editing for.
pub(crate) fn deletes_without_editing(l: &rustgis_map::Layer) -> bool {
    l.graphics && l.design.is_empty()
}

/// Why a layer's rows cannot be deleted with the map's current editing setting: editing is off and
/// the layer is not a plain graphics layer.
pub fn layer_delete_disabled(s: &Session, l: &rustgis_map::Layer) -> Option<&'static str> {
    (!s.map().editing.settings.enabled && !deletes_without_editing(l)).then_some(EDITING_DISABLED)
}

/// Most edits an archive keeps.
const MAX_ARCHIVE: usize = 100_000;

/// Most combinations a contingent value set holds.
const MAX_COMBOS: usize = 100_000;

fn now() -> f64 {
    web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// Enforces a layer's design on edited rows: subtype defaults and elevation for new features,
/// calculation rules, then domains, contingent values and constraint rules (an error undoes the
/// whole command). Records the archive and the edit counts.
pub(crate) fn apply(s: &mut Session, id: u32, changes: Vec<Change>) -> Result<(), String> {
    apply_with(s, id, changes, true)
}

/// [`apply`], with `new_defaults` false for added rows that carry another feature's attributes
/// (the pieces of a cut): they keep them, with no subtype defaults or elevation filled in.
/// Calculation rules and checks still run on every row.
pub(crate) fn apply_with<B: AsPrior>(s: &mut Session, id: u32, changes: Vec<Change<B>>, new_defaults: bool) -> Result<(), String> {
    apply_core(s, id, changes, new_defaults, None)
}

pub(crate) fn apply_sampled(
    s: &mut Session,
    id: u32,
    changes: Vec<Change>,
    samples: Option<super::surface::Samples>,
) -> Result<(), String> {
    apply_core(s, id, changes, true, samples)
}

fn apply_core<B: AsPrior>(
    s: &mut Session,
    id: u32,
    changes: Vec<Change<B>>,
    new_defaults: bool,
    samples: Option<super::surface::Samples>,
) -> Result<(), String> {
    if changes.is_empty() {
        return Ok(());
    }
    if !s.map().editing.settings.enabled {
        return Err(rustgis_data::error::ErrorCode::EditingDisabled.message(EDITING_DISABLED));
    }
    let elevation = s.map().editing.settings.elevation.clone();
    // Elevation from a surface: sampled before the layer is borrowed mutably.
    let new_rows: Vec<usize> =
        if new_defaults { changes.iter().filter(|c| c.before.is_none()).filter_map(|c| c.row).collect() } else { Vec::new() };
    // The surface is read at the label point of the shape as the layer holds it, placed on the
    // surface's grid by the direct operation between the two systems (none of it when they are
    // one), made once for all the new features (a conversion that can't be made refuses only a
    // feature with a place to read). A label point the surface's system can't give refuses the
    // edit rather than leave the feature without its `z`; one off the surface, or over no data,
    // gets none.
    let (layer_name, layer_crs) = s.map().layer(id).map(|l| (l.name.clone(), l.dataset.coord_crs())).ok_or("no such layer")?;
    let to_surface = match &elevation {
        Elevation::Surface(name) if !new_rows.is_empty() && samples.is_none() => {
            match surface_layer(s, name).and_then(|l| l.raster.as_ref()?.preview_ok("determining the coordinate system")).map(|r| r.crs) {
                Some(crs) if crs != layer_crs => Some(layer_crs.to(crs).map_err(|e| format!("{layer_name}: {e}"))),
                _ => None,
            }
        }
        _ => None,
    };
    let overview_surface = match &elevation {
        Elevation::Surface(name) if !new_rows.is_empty() && samples.is_none() => surface_layer(s, name)
            .filter(|l| {
                l.raster
                    .as_ref()
                    .and_then(|r| r.preview_ok("detecting overview inputs for a loss notice"))
                    .is_some_and(|r| r.overview.is_some())
            })
            .map(|l| l.name.clone()),
        _ => None,
    };
    let consulted = std::cell::Cell::new(0usize);
    let z_of = |s: &Session, g: &Geometry| -> Result<Option<f64>, String> {
        match &elevation {
            Elevation::None => Ok(None),
            Elevation::Constant(z) => Ok(Some(*z)),
            Elevation::Surface(name) => {
                let Some(c) = g.label_point() else { return Ok(None) };
                let Some(r) =
                    surface_layer(s, name).and_then(|l| l.raster.as_ref()?.preview_ok("surface sampling uses tiles where available"))
                else {
                    return Ok(None);
                };
                let w = match &to_surface {
                    Some(Err(e)) => return Err(e.clone()),
                    Some(Ok(to)) => to.point(c).ok_or_else(|| {
                        format!(
                            "{layer_name}: this feature's place in {} can't be given in the system of the surface {name}, {}",
                            layer_crs.label(),
                            r.crs.label()
                        )
                    })?,
                    None => c,
                };
                Ok(r.pixel_at_world(w)
                    .and_then(|(col, row)| {
                        consulted.set(consulted.get() + 1);
                        r.value(0, col, row)
                    })
                    .map(f64::from))
            }
        }
    };
    // Sampled from a surface at each place in the layer's own coordinates (see `z_of`). Done before
    // anything below changes the session, so a refusal leaves it as it was.
    let mut zs: Vec<(usize, Option<f64>)> = Vec::with_capacity(new_rows.len());
    for (i, r) in new_rows.iter().enumerate() {
        let stored = s.map().layer(id).and_then(|l| l.dataset.features.geometry(*r));
        let z = match &samples {
            Some(samples) => *samples.values.get(i).ok_or("the prepared surface heights do not match the added features")?,
            None => match stored {
                Some(g) => z_of(s, &g)?,
                None => None,
            },
        };
        zs.push((*r, z));
    }
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    // New features: subtype defaults fill empty fields; elevation goes in `z`. A default its field
    // can't hold as given (one saved before it was checked, or for a field retyped since) is left
    // out, and said once the edit is kept, naming its fields; one that isn't finite refuses the edit.
    let (mut unheld, mut unheld_rows): (Vec<String>, usize) = (Vec::new(), 0);
    if let Some(st) = l.design.subtypes.clone()
        && let Some(sfi) = l.dataset.field_index(&st.field)
    {
        for r in &new_rows {
            let mut left_out = false;
            let code = l.dataset.value(*r, sfi).as_f64().map(|v| v as i64);
            let Some(sub) = code.and_then(|c| st.subtypes.iter().find(|x| x.code == c)) else { continue };
            for (field, v) in &sub.defaults {
                if let Some(fi) = l.dataset.field_index(field)
                    && let Some(ty) = l.dataset.fields.get(fi).map(|f| f.ty)
                    && let Some(cell) = l.dataset.features.row(*r).and_then(|f| f.values().nth(fi))
                    && cell.is_null()
                {
                    // One that isn't finite refuses the edit, as it always has: no cell takes it.
                    if super::edit::non_finite_input(v, ty) {
                        return Err(format!("field '{field}' requires a finite number"));
                    }
                    match super::edit::held_default(field, v, ty) {
                        Ok(held) => {
                            l.dataset.features.set_value(*r, fi, held);
                        }
                        Err(_) => {
                            left_out = true;
                            if !unheld.contains(field) {
                                unheld.push(field.clone());
                            }
                        }
                    }
                }
            }
            unheld_rows += usize::from(left_out);
        }
    }
    if elevation != Elevation::None && !zs.is_empty() {
        l.dataset.ensure_field("z", FieldType::Double);
        if let Some(zi) = l.dataset.field_index("z") {
            for (r, z) in &zs {
                l.dataset.features.set_value(*r, zi, z.map(Value::Float).unwrap_or(Value::Null));
            }
        }
    }
    let rows: Vec<usize> = changes.iter().filter_map(|c| c.row).collect();
    // Parsing against the fields separates a measurement failure from a stale rule. The latter
    // may still be skipped below, but an ambiguous area must never disable a valid rule.
    let metadata = rustgis_data::Dataset::new(l.dataset.name.clone(), l.dataset.geometry_type, l.dataset.fields.clone());
    let uses_area = |text: &str| rustgis_data::query::parse(text, &metadata).is_ok_and(|expr| rustgis_data::query::uses_area(&expr));
    let display_area = has_area_display(l);
    let rule_area = l
        .design
        .rules
        .iter()
        .any(|rule| (rule.kind == RuleKind::Constraint || l.dataset.field_index(&rule.field).is_some()) && uses_area(&rule.expression));
    if (display_area || rule_area)
        && let Some(message) = l.dataset.ambiguous_area_message(changes.iter().filter_map(|change| {
            let feature = l.dataset.features.row(change.row?)?;
            // A cell edit leaves the geometry as it was.
            let reshaped = match change.before() {
                None => true,
                Some(Prior::Row(before)) => before.geometry() != feature.geometry(),
                Some(Prior::Cell(..)) => false,
            };
            (rule_area || reshaped).then_some(feature.geometry()).flatten()
        }))
    {
        return Err(format!("{}: {message}", l.dataset.name));
    }
    // Validation (`refusal`), against each row's state before the first edit. Taken before the
    // calculation rules run: a cell edit's state before holds the one cell it changed, so the
    // fields the rules write are recorded here too, or a domain on one of them would go unchecked.
    let mut original = HashMap::new();
    if !l.design.domains.is_empty() || !l.design.contingent.is_empty() {
        let ruled: Vec<usize> =
            l.design.rules.iter().filter(|r| r.kind == RuleKind::Calculation).filter_map(|r| l.dataset.field_index(&r.field)).collect();
        // A row edited more than once still validates against its state before the first edit.
        for c in &changes {
            if let Some(r) = c.row {
                original.entry(r).or_insert_with(|| {
                    c.before().map(|prior| match prior {
                        Prior::Row(f) => Was::Row(f),
                        Prior::Cell(field, value) => Was::Cells(
                            std::iter::once((field, Cow::Borrowed(value)))
                                .chain(
                                    ruled
                                        .iter()
                                        .filter(|fi| **fi != field)
                                        .map(|&fi| (fi, Cow::Owned(l.dataset.features.value(r, fi).to_value()))),
                                )
                                .collect(),
                        ),
                    })
                });
            }
        }
    }
    // Calculation rules, in order. Those that no longer read, by name, said once the edit is kept.
    let layer = l.dataset.name.clone();
    // What each calculation rule's whole-number field cut: the rule and the field's name. Each
    // rule's cuts are said, even when a later rule writes the same field: it may read them.
    // With them, per rule, the results its field couldn't hold and those an error made null
    // (`WriteLosses`), and its type.
    let (cuts, unread) = calculation_rules(&l.design, &mut l.dataset, &metadata, &rows, 0);
    let (constraints, unread_constraints) = constraint_rules(&l.design, &metadata);
    for r in &rows {
        if let Some(refused) = refusal(&l.design, &l.dataset, &constraints, *r, original.get(r).and_then(Option::as_ref), 0) {
            return Err(refused);
        }
    }
    // Archive and counts.
    let t = now();
    let mut counts = EditCounts::default();
    let archiving = l.design.archive.is_some();
    // Kept without the joined values (#4161): they aren't the layer's, and a restore would not fit.
    let joined = super::join::joined_columns(l);
    let mut entries = Vec::new();
    for c in &changes {
        let after = c.row.and_then(|r| l.dataset.features.row(r));
        match (c.before(), after) {
            (None, Some(_)) => counts.added += 1,
            (Some(_), None) => counts.deleted += 1,
            _ => counts.modified += 1,
        }
        // Features are copied into the archive only when the layer keeps one.
        if archiving {
            let before = match c.before() {
                None => None,
                Some(Prior::Row(f)) => Some(f),
                // The caller gives whole rows to a layer that archives (see `Before::Cell`).
                Some(Prior::Cell(..)) => return Err(format!("{layer}: an edit of one cell can't be archived without its row")),
            };
            let fid = before.map(RowRef::id).or_else(|| after.map(RowRef::id)).unwrap_or(0);
            entries.push(rustgis_map::design::ArchiveEntry {
                time: t,
                id: fid,
                before: before.map(|r| super::join::own_feature(r, &joined)),
                after: after.map(|r| super::join::own_feature(r, &joined)),
            });
        }
    }
    if let Some(archive) = &mut l.design.archive {
        archive.extend(entries);
        // A long-running archive keeps its most recent edits.
        if archive.len() > MAX_ARCHIVE {
            let drop = archive.len() - MAX_ARCHIVE;
            archive.drain(..drop);
        }
    }
    let approximated = consulted.get();
    if let Some(name) = overview_surface
        && approximated > 0
    {
        s.notify_loss(
            rustgis_data::loss::LossCode::ApproximatedOverview,
            crate::notice_text::NoticeText::format(
                "{layer}: surface elevation for {count} added features uses the overview's values, not full-resolution samples",
                [("layer", name.into()), ("count", approximated.to_string().into())],
            ),
        );
    }
    if let Elevation::Surface(surface) = &elevation {
        let missing =
            zs.iter().filter(|(r, z)| z.is_none() && s.map().layer(id).is_some_and(|l| l.dataset.features.has_geometry(*r))).count();
        if missing > 0 {
            s.notify_loss(
                rustgis_data::loss::LossCode::DroppedCalculationResult,
                crate::notice_text::NoticeText::format(
                    if missing == 1 {
                        "{surface}: surface elevation is unavailable for {count} added feature in {layer}"
                    } else {
                        "{surface}: surface elevation is unavailable for {count} added features in {layer}"
                    },
                    [("surface", surface.clone().into()), ("count", missing.to_string().into()), ("layer", layer_name.clone().into())],
                ),
            );
        }
    }
    if let Some(samples) = &samples {
        crate::cmd::raster::say_scaled(s, &samples.name, samples.scaled, false);
    }
    if let Some(samples) = samples
        && samples.rounded > 0
    {
        s.notify_loss(
            rustgis_data::loss::LossCode::ChangedRounded,
            crate::notice_text::NoticeText::format(
                if samples.rounded == 1 {
                    "{surface}: {count} full-resolution surface elevation sample rounded to f32"
                } else {
                    "{surface}: {count} full-resolution surface elevation samples rounded to f32"
                },
                [("surface", samples.name.into()), ("count", samples.rounded.to_string().into())],
            ),
        );
    }
    let e = s.edit_counts.entry(id).or_default();
    e.added += counts.added;
    e.modified += counts.modified;
    e.deleted += counts.deleted;
    // All refusals are past: construction metadata changes only for a kept edit.
    // Construction belongs to an object, not a reusable numeric id. Each removed or inserted
    // feature that passes here (cut/paste, split pieces, edits) forgets its construction. Some
    // row changes don't (GeoPackage and offline-area syncs, archive restore): there a feature
    // keeps its construction only while its geometry still equals it (see `box_spec`). Undo
    // keeps its own cache snapshot.
    for change in &changes {
        let feature = match (change.before(), change.row) {
            (Some(Prior::Row(before)), None) => Some(before.id()),
            (None, Some(row)) => s.map().layer(id).and_then(|l| l.dataset.features.row(row)).map(RowRef::id),
            _ => None,
        };
        if let Some(feature) = feature {
            crate::construction::forget_feature(s, id, feature);
        }
    }
    // Said once the edit is kept: a rejected one changed nothing.
    for (rule, field, losses, ty) in cuts {
        let by = crate::notice_text::NoticeText::format("Attribute rule {rule}", [("rule", rule.into())]);
        for (code, notice) in losses.notices(by, &field, ty) {
            s.notify_loss(code, notice);
        }
    }
    if unheld_rows > 0 {
        let features = if unheld_rows == 1 { "1 new feature".to_string() } else { format!("{unheld_rows} new features") };
        let fields: Vec<String> = unheld.iter().map(|f| format!("'{f}'")).collect();
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedValue,
            format!("{layer}: subtype defaults left out of {features}, as their fields can't hold them as given: {}", fields.join(", "))
                .into(),
        );
    }
    if !unread.is_empty() {
        s.notify(
            format!(
                "{layer}: {} calculation rule(s) skipped because they no longer read, so their fields weren't computed: {}",
                unread.len(),
                unread.join(", ")
            ),
            false,
        );
    }
    // Said only for an edit with rows: one with none (a deletion) checks nothing anyway.
    if !rows.is_empty() && !unread_constraints.is_empty() {
        s.notify(
            format!(
                "{layer}: {} constraint rule(s) skipped because they no longer read, so edits weren't checked against them: {}",
                unread_constraints.len(),
                unread_constraints.join(", ")
            ),
            false,
        );
    }
    Ok(())
}

/// What each calculation rule of `design` cut, by rule: its name, its field's, what writing its
/// results lost (counted once per row, as Calculate Field counts them) and the field's type.
type RuleCuts = Vec<(String, String, super::edit::WriteLosses, FieldType)>;

/// Runs `design`'s calculation rules, in order, on `rows` of `ds`, whose first row has `offset`
/// rows before it in the layer (0 but for the Calculate Field preview's one-row copy, #2837):
/// what each cut, and the names of the rules that no longer read against `metadata` (the
/// layer's fields), skipped rather than blocking every edit.
pub(crate) fn calculation_rules(
    design: &rustgis_map::design::Design,
    ds: &mut rustgis_data::Dataset,
    metadata: &rustgis_data::Dataset,
    rows: &[usize],
    offset: usize,
) -> (RuleCuts, Vec<String>) {
    let (mut cuts, mut unread) = (Vec::new(), Vec::new());
    for rule in design.rules.iter().filter(|r| r.kind == RuleKind::Calculation) {
        let Some(fi) = ds.field_index(&rule.field) else { continue };
        let ty = ds.fields.get(fi).map(|f| f.ty).unwrap_or(FieldType::Text);
        // A rule that no longer reads (a hand-edited file, one past the length limit from an
        // earlier version) is skipped rather than blocking every edit, and said.
        let Ok(calc) = super::edit::Calculation::parse(&rule.expression, metadata) else {
            // Said only for an edit with rows: one with none (a deletion) computes nothing anyway.
            if !rows.is_empty() {
                unread.push(rule.name.clone());
            }
            continue;
        };
        // Counted as Calculate Field counts them.
        // A change set may repeat a row: its losses are counted once.
        let mut losses = super::edit::WriteLosses::once_per_row();
        for r in rows {
            let v = losses.write(*r, calc.eval_or_fault_at(ds, *r, offset), ty);
            if ds.features.set_value(*r, fi, v).is_none() {
                losses.unwritten(*r);
            }
        }
        let name = ds.fields.get(fi).map(|f| f.name.clone()).unwrap_or_default();
        cuts.push((rule.name.clone(), name, losses, ty));
    }
    (cuts, unread)
}

/// A constraint rule that reads: its name, its expression as written, and parsed.
pub(crate) type ConstraintRule = (String, String, rustgis_data::query::Expr);

/// `design`'s constraint rules that read against `metadata` (the layer's fields), and the names
/// of those that no longer read (a hand-edited file, one past the length limit from an earlier
/// version, a field gone), which are skipped and for the caller to say.
pub(crate) fn constraint_rules(
    design: &rustgis_map::design::Design,
    metadata: &rustgis_data::Dataset,
) -> (Vec<ConstraintRule>, Vec<String>) {
    let (mut read, mut unread) = (Vec::new(), Vec::new());
    for rule in design.rules.iter().filter(|r| r.kind == RuleKind::Constraint) {
        match rustgis_data::query::parse(&rule.expression, metadata) {
            Ok(e) => read.push((rule.name.clone(), rule.expression.clone(), e)),
            Err(_) => unread.push(rule.name.clone()),
        }
    }
    (read, unread)
}

/// The error an edit of row `r` of `ds` is refused with, by the first of `design`'s checks it
/// breaks: a domain or an allowed combination of values, on the fields the edit changed from
/// `before` (all of a new feature's), so a value set before the domain doesn't block unrelated
/// edits, then the `constraints` ([`constraint_rules`]). `offset` as [`calculation_rules`] reads
/// it.
pub(crate) fn refusal(
    design: &rustgis_map::design::Design,
    ds: &rustgis_data::Dataset,
    constraints: &[(String, String, rustgis_data::query::Expr)],
    r: usize,
    before: Option<&Was<'_>>,
    offset: usize,
) -> Option<String> {
    let before = before.zip(ds.features.row(r));
    let touched = |fi: usize| match before {
        None => true,
        Some((Was::Row(old), now)) => old.get(fi) != now.get(fi),
        // A cell the row doesn't hold reads as null, as the old value recorded for it did.
        Some((Was::Cells(cells), now)) => cells.iter().any(|(f, old)| *f == fi && old.as_ref() != now.value(fi)),
    };
    for d in &design.domains {
        if let Some(fi) = ds.field_index(&d.field).filter(|fi| touched(*fi)) {
            let v = ds.value(r, fi);
            if !d.allows(v) {
                return Some(format!("{} isn't allowed in {} (its domain)", v, d.field));
            }
        }
    }
    for c in &design.contingent {
        let vals: Vec<ValueRef> = c.fields.iter().map(|f| ds.field_index(f).map(|fi| ds.value(r, fi)).unwrap_or(ValueRef::Null)).collect();
        let any_touched = c.fields.iter().any(|f| ds.field_index(f).is_some_and(touched));
        if !any_touched || vals.iter().all(|v| v.is_null()) {
            continue;
        }
        let ok = c
            .combos
            .iter()
            .any(|combo| combo.iter().zip(&vals).all(|(want, got)| want.is_null() || got.is_null() || want.to_string() == got.to_string()));
        if !ok {
            let shown: Vec<String> = vals.iter().map(|v| v.to_string()).collect();
            return Some(format!("{} isn't a valid combination of {} ({})", shown.join(", "), c.fields.join(", "), c.name));
        }
    }
    for (name, expr, e) in constraints {
        if !rustgis_data::query::matches_at(e, ds, r, &rustgis_data::query::Env::default(), offset) {
            return Some(format!("the edit breaks the rule {name} ({expr})"));
        }
    }
    None
}

/// Registers data-design and editing commands, including opt-in exact-coordinate polygon moves.
/// Feature edits share `apply` for rules, archives and counts inside the session transaction.
pub fn commands() -> Vec<C> {
    vec![
        // Data design.
        C::new("data.domain", "Domains", "Data › Data Design", domain).roles(&[]).effects(crate::policy::Effects::NONE).when(need_feature_layer).params(
            r#"{"layer"?, "field": string, "coded"?: [[code, description], …] (or min and max, not both), "min"?: number, "max"?: number, "clear"?: bool, "force"?: bool (set it even though existing values fall outside)}"#,
        ),
        C::new("data.subtypes", "Subtypes", "Data › Data Design", subtypes).roles(&[]).effects(crate::policy::Effects::NONE).when(need_feature_layer).params(
            r#"{"layer"?, "field": integer field, "subtypes": [{"code": n, "name": string, "defaults"?: {field: value}}], "symbolize"?: bool, "clear"?: bool}"#,
        ),
        C::new("data.attributeRule", "Attribute Rules", "Data › Data Design", attribute_rule).roles(&[]).effects(crate::policy::Effects::NONE).when(need_feature_layer).params(
            r#"{"layer"?, "name": string, "kind": "calculation"|"constraint", "field"?: field set by a calculation, "expression": expression (a calculation's value, or a constraint's condition), "remove"?: bool}"#,
        ),
        C::new("data.contingentValues", "Contingent Values", "Data › Data Design", contingent).roles(&[]).effects(crate::policy::Effects::NONE).when(need_feature_layer).params(
            r#"{"layer"?, "name": string, "fields": [field, …], "combos": [[value, …], …], "remove"?: bool}"#,
        ),
        C::new("data.archive", "Add Archive", "Data › Archiving", |s, p| {
            let on = b(p, "on").unwrap_or(true);
            let id = s.layer_id(p)?;
            let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
            l.design.archive = if on { Some(l.design.archive.take().unwrap_or_default()) } else { None };
            Ok(json!({"archiving": on}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_feature_layer)
        .params(r#"{"layer"?, "on"?: bool}"#),
        C::new("data.archiveHistory", "Archive History", "Data › Archiving", |s, p| {
            let id = s.layer_id(p)?;
            let l = s.map().layer(id).ok_or("no such layer")?;
            let a = l.design.archive.as_ref().ok_or("archiving is off for this layer")?;
            let rows: Vec<Json> = a
                .iter()
                .rev()
                .take(500)
                .map(|e| json!({"time": e.time, "feature": e.id, "action": match (&e.before, &e.after) { (None, _) => "insert", (_, None) => "delete", _ => "update" }}))
                .collect();
            Ok(json!({"edits": a.len(), "recent": rows}))
        }).roles(&[]).effects(crate::policy::Effects::NONE).params(r#"{"layer"?: name|id (default: the active layer)}"#)
        .view()
        .when(need_feature_layer),
        C::new("data.archiveRestore", "Restore From Archive", "Data › Archiving", archive_restore).roles(&[]).effects(crate::policy::Effects::NONE)
            .when(need_editable)
            .params(r#"{"layer"?, "time": seconds since 1970 (the layer as it was then)}"#),
        C::new("data.relate", "Related Data", "Data › Relationship", relate).inputs(relationship_inputs).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r#"{"name": string, "origin": layer, "originKey": field, "destination": layer, "destinationKey": field, "remove"?: bool}"#,
        ),
        C::new("data.related", "Select Related", "Data › Relationship", related).inputs(related_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .params(r#"{"name"?: relationship (all when omitted), "select"?: bool (select the related rows; default true)}"#),
        // Manage edits.
        C::new("edit.enable", "Edit", "Edit › Manage Edits", |s, p| {
            let set = &mut s.map_mut().editing.settings;
            set.enabled = b(p, "on").unwrap_or(!set.enabled);
            Ok(json!({"enabled": set.enabled}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
        .params(r#"{"on"?: bool}"#),
        C::new("edit.settings", "Editing Settings", "Edit › Manage Edits", |s, p| {
            let set = &mut s.map_mut().editing.settings;
            if let Some(v) = b(p, "showVertices") {
                set.show_vertices = v;
            }
            Ok(json!({"enabled": set.enabled, "showVertices": set.show_vertices}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"showVertices"?: bool}"#),
        C::new("edit.status", "Edit Status", "Edit › Manage Edits", |s, _| {
            let rows: Vec<Json> = s
                .edit_counts
                .iter()
                .filter_map(|(id, c)| s.map().layer(*id).map(|l| json!({"layer": l.name, "added": c.added, "modified": c.modified, "deleted": c.deleted})))
                .collect();
            Ok(json!({"unsaved": s.dirty(), "layers": rows}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .view(),
        C::new("edit.template", "Manage Templates", "Edit › Manage Edits", template).roles(&[]).effects(crate::policy::Effects::NONE).when(need_feature_layer).params(
            r#"{"layer"?, "name": string, "defaults"?: {field: value}, "description"?: string, "remove"?: bool}"#,
        ),
        // Snapping.
        C::new("edit.snapping", "Snapping", "Edit › Snapping", |s, p| {
            let sn = &mut s.map_mut().editing.snapping;
            sn.enabled = b(p, "on").unwrap_or(!sn.enabled);
            if let Some(t) = f(p, "tolerancePx") {
                sn.tolerance_px = t.clamp(1.0, 100.0);
            }
            for (k, slot) in [
                ("vertex", &mut sn.vertex),
                ("edge", &mut sn.edge),
                ("end", &mut sn.end),
                ("midpoint", &mut sn.midpoint),
                ("intersection", &mut sn.intersection),
                ("center", &mut sn.center),
                ("quadrant", &mut sn.quadrant),
                ("geometricCenter", &mut sn.geometric_center),
            ] {
                if let Some(v) = b(p, k) {
                    *slot = v;
                }
            }
            Ok(json!({
                "enabled": sn.enabled, "tolerancePx": sn.tolerance_px, "vertex": sn.vertex, "edge": sn.edge, "end": sn.end,
                "midpoint": sn.midpoint, "intersection": sn.intersection, "center": sn.center, "quadrant": sn.quadrant,
                "geometricCenter": sn.geometric_center,
            }))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(
            r#"{"on"?: bool, "tolerancePx"?: number, "vertex"?: bool, "edge"?: bool, "end"?: bool, "midpoint"?: bool, "intersection"?: bool, "center"?: bool, "quadrant"?: bool, "geometricCenter"?: bool}"#,
        ),
        C::new("edit.snap", "Snap Point", "Edit › Snapping", snap).roles(&[]).effects(crate::policy::Effects::NONE).view().params(r#"{"lon", "lat"}"#),
        // Modify features.
        C::new("edit.move", "Move", "Edit › Features › Modify", |s, p| {
            let unit = distance_unit_metres(p)?;
            // A distance that is given and isn't a number is refused, not read as none (#5692).
            let (east, north) = (f(p, "dx"), f(p, "dy"));
            kept(p, "dx", east, "dx takes a number")
                .and(kept(p, "dy", north, "dy takes a number"))
                .map_err(|e| rustgis_data::error::ErrorCode::InvalidParameter.message(e))?;
            let (mut dx, mut dy) = (east.unwrap_or(0.0) * unit, north.unwrap_or(0.0) * unit);
            if let Some((k, rot)) = s.map().editing.settings.ground_to_grid {
                (dx, dy) = ground_to_grid(dx, dy, k, rot);
            }
            if !(dx.is_finite() && dy.is_finite()) || dx.abs() > 4e7 || dy.abs() > 4e7 {
                return Err("dx and dy must be finite distances in the command's units (limit: 40,000 km per axis after ground-to-grid)".into());
            }
            // A layer held in a projected system moves along its own grid (#2032 C2f-6). Any
            // other in Web Mercator, as always, while a feature and its result stay within its
            // square (each moved once, and kept for the move); one that doesn't, and those
            // sharing a vertex with it, move on the ground (#1033), or for a move of no distance
            // stay as they are.
            let own = one_grid(s, dx == 0.0 && dy == 0.0);
            let mut shifted: HashMap<(u32, usize), Geometry> = HashMap::new();
            for l in s.map().layers.iter().filter(|l| !l.is_raster() && !l.selection.is_empty() && !own.contains_key(&l.id)) {
                let to = l.dataset.shown_conversion()?;
                for r in &l.selection {
                    // Moved in longitude/latitude, from the layer's own coordinates (`modify_in` writes
                    // it back in them). A feature with a place that can't be given there stays
                    // as it is (`modify_in` counts it).
                    let Some(own) = l.dataset.features.geometry(*r) else { continue };
                    let Some(g) = rustgis_data::Dataset::converted_to_lonlat(&to, &own) else { continue };
                    if !within_square(&g) {
                        continue;
                    }
                    // A vertex missing a coordinate stays as it was, as on the ground.
                    let done = g.map_coords(&|c: Coord| if c.is_finite() { shift(c, dx, dy) } else { c });
                    if within_square(&done) {
                        shifted.insert((l.id, *r), done);
                    }
                }
            }
            let still = dx == 0.0 && dy == 0.0;
            if still && shifted.is_empty() {
                return Err("a move of no distance changes nothing".into());
            }
            let (planes, ground, coarse) = if still {
                (HashMap::new(), 0, 0)
            } else {
                move_planes(s, &own, |key| shifted.contains_key(&key), dx.hypot(dy))?
            };
            let mut placed = HashMap::new();
            placed.try_reserve(ground).map_err(|_| "not enough memory to move the selection on the ground")?;
            // Each group's move, worked out once: its planes and its turn's sine and cosine.
            let mut moves: HashMap<(i64, i64), (Aeqd, Aeqd, f64, f64)> = HashMap::new();
            let done = move_features(s, &own, |key, g| match (own.get(&key.0), planes.get(&key)) {
                // A move of no distance (with other layers' features in Web Mercator) leaves
                // these as they are, with no edit of them recorded.
                (Some(_), _) if still => Ok(None),
                (Some(grid), _) => {
                    let d = grid.step(dx, dy);
                    OwnGrid::map(g, |c| Coord::new(c.x + d.x, c.y + d.y)).map(Some)
                }
                (None, Some(center)) => {
                    let (from, to, sin, cos) = *moves.entry(vertex_key(*center)).or_insert_with(|| {
                        let (from, to, turn) = ground_move(*center, dx, dy);
                        let (sin, cos) = turn.sin_cos();
                        (from, to, sin, cos)
                    });
                    polar_transform(g, (&from, &to), Some(&mut placed), |p| Coord::new(p.x * cos + p.y * sin, p.y * cos - p.x * sin))
                        .map(Some)
                }
                (None, None) => Ok(shifted.remove(&key)),
            })?;
            center_notice(s, coarse);
            Ok(done)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_editable_selection)
        .params(r#"{"dx": distance east, "dy": distance north, "units"?: "Meters" (default)|"Feet"|"Kilometers"|"Miles"}"#),
        C::new("edit.rotate", "Rotate", "Edit › Features › Modify", |s, p| {
            let deg = f(p, "angle").ok_or("angle is required")?;
            let mut steps = CenterSteps::new();
            let own = own_grids(s);
            let done = move_features(s, &own, |key, g| {
                // Any point, a feature's or a text graphic's, turns on itself: left out, so a
                // selection of points alone fails rather than recording an edit that changes
                // nothing (and an undo step).
                if matches!(g, Geometry::Point(_)) {
                    return Ok(None);
                }
                if let Some(grid) = own.get(&key.0) {
                    return grid.rotate(g, deg).map(Some);
                }
                let (sin, cos) = (-deg.to_radians()).sin_cos();
                about_center(
                    g,
                    |c, m| {
                        let (x, y) = (m.x - c.x, m.y - c.y);
                        Coord::new(c.x + x * cos - y * sin, c.y + x * sin + y * cos)
                    },
                    |p| Coord::new(p.x * cos - p.y * sin, p.x * sin + p.y * cos),
                    &mut steps,
                )
            })?;
            center_notice(s, steps.coarse);
            Ok(done)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_editable_selection)
        .params(r#"{"angle": degrees clockwise}"#),
        C::new("edit.scale", "Scale", "Edit › Features › Modify", |s, p| {
            let k = f(p, "factor").filter(|k| *k > 0.0 && *k < 1e6).ok_or("factor must be a positive number")?;
            let mut steps = CenterSteps::new();
            let own = own_grids(s);
            let done = move_features(s, &own, |key, g| {
                // Any point, a feature's or a text graphic's, scales on itself: left out, as above.
                if matches!(g, Geometry::Point(_)) {
                    return Ok(None);
                }
                if own.contains_key(&key.0) {
                    return OwnGrid::scale(g, k).map(Some);
                }
                let merc = |c: Coord, m: Coord| Coord::new(c.x + (m.x - c.x) * k, c.y + (m.y - c.y) * k);
                about_center(g, merc, |p| Coord::new(p.x * k, p.y * k), &mut steps)
            })?;
            center_notice(s, steps.coarse);
            Ok(done)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_editable_selection)
        .params(r#"{"factor": number}"#),
        C::new("edit.flip", "Flip Line", "Edit › Features › Modify", |s, _| flip(s)).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_editable_selection),
        C::new("edit.setGeometry", "Set Geometry", "Edit › Features › Modify", set_geometry).inputs(super::Inputs::single_layer).roles(&[]).effects(crate::policy::Effects::NONE)
            .when(need_editable)
            .params(r#"{"layer"?, "row": number, "geometry": GeoJSON geometry (the third number of a position is its height)}"#),
        C::new("edit.vertex", "Edit Vertex", "Edit › Features › Modify", edit_vertex).inputs(super::Inputs::single_layer).roles(&[]).effects(crate::policy::Effects::NONE).when(need_editable).params(
            r#"{"layer"?, "row": number, "action": "move"|"insert"|"delete", "part"?: number, "ring"?: number, "index": number (insert: the vertex the new one follows), "lon"?, "lat"?, "x"?, "y"? (in place of lon/lat: in the layer's own coordinates, written as they are)}"#,
        ),
        C::new("edit.merge", "Merge", "Edit › Features › Modify", merge).roles(&[]).effects(crate::policy::Effects::NONE).when(need_editable_selection),
        C::new("edit.moveSharedVertex", "Move Shared Vertex", "Edit › Features › Modify", shared_vertex::run).inputs(super::Inputs::single_layer).roles(&[]).effects(crate::policy::Effects::NONE).when(need_editable).params(
            r#"{"layer"?, "row": number, "part"?: number, "ring"?: number, "index": number, "lon"?: degrees, "lat"?: degrees, "x"?, "y"? (in place of lon/lat: in the layer's own coordinates)}"#,
        ),
        C::new("edit.explode", "Explode", "Edit › Features › Modify", explode).roles(&[]).effects(crate::policy::Effects::NONE).when(need_editable_selection),
        C::new("edit.split", "Split", "Edit › Features › Modify", split).roles(&[]).effects(crate::policy::Effects::NONE).when(need_editable_selection).params(r#"{"lon", "lat"}"#),
        C::new("edit.cutPolygon", "Cut Polygon", "Edit › Features › Modify", sketch::cut_polygon).roles(&[]).effects(crate::policy::Effects::NONE)
            .when(need_editable_selection)
            .params(r#"{"line": GeoJSON LineString (lon/lat) drawn across the selected polygons}"#),
        C::new("edit.reshape", "Reshape", "Edit › Features › Modify", sketch::reshape).roles(&[]).effects(crate::policy::Effects::NONE)
            .when(need_editable_selection)
            .params(r#"{"line": GeoJSON LineString (lon/lat) drawn across the selected line or polygon's boundary}"#),
        C::new("edit.trace", "Trace Edge Path", "Edit › Features", sketch::trace).roles(&[]).effects(crate::policy::Effects::NONE).view().params(
            r#"{"from": [lon, lat], "to": [lon, lat], "layer"?, "row"?: number (else the nearest edge within the tolerance), "tolerancePx"?: number (default: the snapping tolerance); returns fromOffM and toOffM: Web Mercator metres, or metres of the grid of a layer held in a projected system}"#,
        ),
        C::new("edit.traverse", "Traverse", "Edit › Features › Modify", traverse).inputs(new_feature_inputs).roles(&[]).effects(crate::policy::Effects::NONE).when(need_editable)
            .scoped_read(crate::ScopedRead::Surface)
            .read_ahead("Read Surface Elevation", true, super::reads::surface_ahead)
            .params(
            r#"{"layer"?, "start": [lon, lat], "units"?: "Meters" (default)|"Feet"|"Kilometers"|"Miles", "legs": [{"distance": number, "bearing": degrees from north}]} (closed in a polygon layer, open in a line layer)"#,
        ),
        C::new("edit.tools", "Editor Tools", "Edit › Tools", |s, _| {
            let tools: Vec<Json> = s.registry.commands.iter().filter(|c| c.location.starts_with("Edit › Features")).map(|c| json!({"id": c.id, "label": c.label, "params": c.params})).collect();
            Ok(Json::Array(tools))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .view(),
        // Elevation and corrections.
        C::new("edit.elevation", "Elevation", "Edit › Elevation", |s, p| {
            let mode = ps(p, "mode").ok_or("mode is required")?;
            let e = match mode {
                "none" => Elevation::None,
                "constant" => {
                    let z = f(p, "z").ok_or("z is required for a constant elevation")? * distance_unit_metres(p)?;
                    if !z.is_finite() {
                        return Err("elevation is too large".into());
                    }
                    Elevation::Constant(z.clamp(-12_000.0, 100_000.0))
                },
                "surface" => {
                    let n = surface_name(p)?;
                    let l = surface_layer(s,n).ok_or_else(|| format!("no raster layer '{n}'"))?;
                    Elevation::Surface(l.name.clone())
                }
                m => return Err(format!("unknown elevation mode '{m}'")),
            };
            s.map_mut().editing.settings.elevation = e;
            Ok(Json::Null)
        }).inputs(elevation_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"mode": "none"|"constant"|"surface", "z"?: number, "units"?: "Meters" (default)|"Feet"|"Kilometers"|"Miles", "surface"?: raster layer}"#),
        C::new("edit.groundToGrid", "Ground To Grid", "Edit › Corrections", |s, p| {
            let on = b(p, "on").unwrap_or(true);
            let k = f(p, "scale").unwrap_or(1.0);
            let r = f(p, "rotation").unwrap_or(0.0);
            if on && !(k > 0.5 && k < 2.0) {
                return Err("the scale factor is a number near 1 (0.5 to 2)".into());
            }
            s.map_mut().editing.settings.ground_to_grid = on.then_some((k, r.clamp(-360.0, 360.0)));
            Ok(json!({"on": on}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"on"?: bool, "scale"?: factor, "rotation"?: degrees}"#),
        // Topology.
        C::new("topology.rules", "Topology Options", "Edit › Manage Edits", topology_rules).inputs(topology_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
            .params(
            r#"{"add"?: {"rule": "mustNotOverlap"|"mustNotHaveGaps"|"mustNotSelfIntersect"|"mustNotHaveDangles"|"mustBeCoveredBy", "layer": layer, "by"?: polygon layer}, "remove"?: index, "clear"?: bool}"#,
        ),
        C::new("topology.validate", "Error Inspector", "Edit › Manage Edits", topology_validate).inputs(validation_inputs).roles(&[]).effects(crate::policy::Effects::NONE).view()
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
            .scoped_read(crate::ScopedRead::Native)
            .read_ahead("Error Inspector", true, |s, p, _| Ok(topology_ahead(s, p).into()))
            .params(r#"{"toleranceM"?: metres (dangles)}"#),
    ]
}

/// Distance inputs use the Buffer tool's unit names; existing editing scripts default to metres.
fn distance_unit_metres(p: &Json) -> Result<f64, String> {
    let units = match p.get("units") {
        None | Some(Json::Null) => "Meters",
        Some(Json::String(v)) => v.trim(),
        _ => return Err("units must be Meters, Feet, Kilometers or Miles".into()),
    };
    let unit = if units.is_empty() { "Meters" } else { units };
    rustgis_geom::distance_unit_metres(&unit.to_ascii_lowercase()).ok_or_else(|| "units must be Meters, Feet, Kilometers or Miles".into())
}

/// The grid of a layer held in a projected system, which Move, Rotate, Scale and Traverse work in
/// (#2032 C2f-6), as the analysis tools do ([`rustgis_analysis::works_in`]): distances flat in its
/// unit, directions from its grid north, by the order and direction of its axes. A layer in
/// longitude/latitude, Web Mercator, another world projection or a geographic system has none,
/// and is edited in Web Mercator or on the ground, as before.
#[derive(Clone, Copy)]
pub(super) struct OwnGrid {
    /// The system.
    pub(super) crs: rustgis_data::raster::Crs,
    /// Metres per unit of its coordinates.
    pub(super) unit_m: f64,
    /// The (east, north) of a step of one along x, then along y.
    axes: [(f64, f64); 2],
}

impl OwnGrid {
    /// The grid layer `l` is edited in, if any.
    pub(super) fn of(l: &rustgis_map::Layer) -> Option<Self> {
        let crs = l.dataset.coord_crs();
        // Graphics are edited as before: their shapes share no places with features.
        if l.is_raster() || l.graphics || !rustgis_analysis::works_in(crs) {
            return None;
        }
        let (unit_m, axes) = crs.unit_and_axes();
        let [(xe, xn), (ye, yn)] = axes;
        // Axes along one line give no plane to step in.
        ((xe * yn - ye * xn).abs() > 1e-9).then_some(Self { crs, unit_m, axes })
    }

    /// A step `(e, n)` east and north of the grid, in its units, as a step of its coordinates.
    fn coords_of(self, e: f64, n: f64) -> Coord {
        let [(xe, xn), (ye, yn)] = self.axes;
        let det = xe * yn - ye * xn;
        Coord::new((e * yn - n * ye) / det, (xe * n - xn * e) / det)
    }

    /// A step of its coordinates as (east, north) of the grid, in its units.
    fn east_north(self, d: Coord) -> (f64, f64) {
        let [(xe, xn), (ye, yn)] = self.axes;
        (d.x * xe + d.y * ye, d.x * xn + d.y * yn)
    }

    /// A step of `dx` and `dy` metres east and north of the grid, in its coordinates.
    fn step(self, dx: f64, dy: f64) -> Coord {
        self.coords_of(dx / self.unit_m, dy / self.unit_m)
    }

    /// `g` with each vertex `f` gives for it (one missing a coordinate, or with an infinite one,
    /// stays as it was, as in longitude/latitude); refused when a vertex would get none.
    fn map(g: &Geometry, f: impl Fn(Coord) -> Coord) -> Result<Geometry, String> {
        let lost = std::cell::Cell::new(false);
        let done = g.map_coords(&|c: Coord| {
            if !c.is_finite() {
                return c;
            }
            let p = f(c);
            lost.set(lost.get() || !p.is_finite());
            p
        });
        if lost.get() {
            return Err("that would carry a vertex past any coordinate its layer's system can hold".into());
        }
        Ok(done)
    }

    /// `g` turned clockwise by `deg` (grid north up) about the middle of its extent.
    fn rotate(self, g: &Geometry, deg: f64) -> Result<Geometry, String> {
        let (sin, cos) = (-deg.to_radians()).sin_cos();
        let c = g.extent().center();
        Self::map(g, |p| {
            let (e, n) = self.east_north(Coord::new(p.x - c.x, p.y - c.y));
            let d = self.coords_of(e * cos - n * sin, e * sin + n * cos);
            Coord::new(c.x + d.x, c.y + d.y)
        })
    }

    /// `g` scaled by `k` about the middle of its extent.
    fn scale(g: &Geometry, k: f64) -> Result<Geometry, String> {
        let c = g.extent().center();
        Self::map(g, |p| Coord::new(c.x + (p.x - c.x) * k, c.y + (p.y - c.y) * k))
    }
}

/// The grid each layer with a selection is edited in ([`OwnGrid`]), by layer id.
fn own_grids(s: &Session) -> HashMap<u32, OwnGrid> {
    s.map().layers.iter().filter(|l| !l.selection.is_empty()).filter_map(|l| Some((l.id, OwnGrid::of(l)?))).collect()
}

/// The grid a Move takes for its selection: [`own_grids`] while every layer with a selection is
/// held in one projected system; none when they are in more than one (or some in one and some
/// not), since a feature of one may share a place with a feature of another that a step on
/// another grid, or in Web Mercator, would tear from it. That selection moves in Web Mercator or
/// on the ground, as before, and says so (a move of no distance, refused, says nothing). Graphics
/// layers, whose shapes share no places with features, don't count.
fn one_grid(s: &mut Session, still: bool) -> HashMap<u32, OwnGrid> {
    let own = own_grids(s);
    let selected: Vec<&rustgis_map::Layer> =
        s.map().layers.iter().filter(|l| !l.is_raster() && !l.graphics && !l.selection.is_empty()).collect();
    let first = own.values().next().map(|g| g.crs);
    let one = selected.iter().all(|l| own.get(&l.id).is_some_and(|g| Some(g.crs) == first));
    if own.is_empty() || one {
        return own;
    }
    if still {
        return HashMap::new();
    }
    let names = selected.iter().filter(|l| own.contains_key(&l.id)).map(|l| format!("'{}'", l.name)).collect::<Vec<_>>().join(", ");
    s.warn(format!(
        "the selection spans layers in more than one coordinate system, so {names} moved the same way as \
         the rest, in Web Mercator (or on the ground), not along its own grid, to keep places the layers share together: select one system's layers to move along its grid"
    ));
    HashMap::new()
}

/// A point moved by metres east and north (Web Mercator stretched to the point's latitude).
fn shift(c: Coord, dx: f64, dy: f64) -> Coord {
    let k = 1.0 / c.y.to_radians().cos().max(0.01);
    let m = lonlat_to_merc(c);
    merc_to_lonlat(Coord::new(m.x + dx * k, m.y + dy * k))
}

/// A move on the ground by `dx` and `dy` meters east and north of `center`, as a turn of the world
/// (#1033): the center goes along the geodesic leaving it that way, and every point keeps its
/// distance and direction from it, the direction turned as much as the geodesic's own direction
/// turns on the way. The azimuthal equidistant planes at the center and at the moved center, and
/// that turn (radians, clockwise).
fn ground_move(center: Coord, dx: f64, dy: f64) -> (Aeqd, Aeqd, f64) {
    let from = Aeqd::new(center);
    if dx == 0.0 && dy == 0.0 {
        return (from, from, 0.0);
    }
    let (to, arriving) = from.inverse_heading(Coord::new(dx, dy));
    let turn = arriving.to_radians() - dx.atan2(dy);
    // Within half a turn either way (GeographicLib may give −180° where atan2 gives 180°).
    (from, Aeqd::new(to), turn - std::f64::consts::TAU * (turn / std::f64::consts::TAU).round())
}

/// A ground distance and direction corrected to the grid: scaled and rotated.
fn ground_to_grid(dx: f64, dy: f64, k: f64, rot_deg: f64) -> (f64, f64) {
    let (sin, cos) = (-rot_deg.to_radians()).sin_cos();
    ((dx * cos - dy * sin) * k, (dx * sin + dy * cos) * k)
}

/// Whether every vertex of `g` lies within Web Mercator's square, ±85.05° (every finite one: a
/// coordinate missing stays missing either way). A feature that does, and whose Web Mercator result
/// does, is edited in Web Mercator as it always has been (#1033).
fn within_square(g: &Geometry) -> bool {
    let mut within = true;
    g.for_each_coord(|c| within &= !c.y.is_finite() || c.y.abs() <= MAX_LAT);
    within
}

/// The whole turns of 360° that bring longitude `x` nearest `was`: an exact multiple of 360, so
/// adding it once to the same longitude always gives the same result (shared vertices stay equal).
fn turns(x: f64, was: f64) -> f64 {
    360.0 * ((was - x) / 360.0).round()
}

/// A vertex as a key, in billionths of a degree (a tenth of a millimeter), the same for one place
/// however it's written: 180° or −180°, 190.1° or −169.9°, a pole at any longitude and to within
/// [`POLE_TOLERANCE`].
fn vertex_key(c: Coord) -> (i64, i64) {
    /// Billionths of a degree in a turn.
    const TURN: i64 = 360_000_000_000;
    if c.y.abs() >= 90.0 - POLE_TOLERANCE {
        return (0, (90f64.copysign(c.y) * 1e9) as i64);
    }
    // Within a turn first, so a hostile longitude can't overflow the key (exactly east of 0°; west
    // of it, adding the turn rounds, perhaps up to 360°), then rounded, and the last turn taken
    // off exactly.
    (((c.x.rem_euclid(360.0) * 1e9).round() as i64).rem_euclid(TURN), (c.y * 1e9).round() as i64)
}

/// Refuses a line or polygon that moving its vertices one by one on the ground would break
/// (#1033): one reaching a pole (as rings cut at ±180° and closed along it do), or with an edge
/// spanning 180° of longitude or more (which way around it goes is then unclear once moved).
/// Points move anywhere.
fn ground_movable(g: &Geometry) -> Result<(), String> {
    let mut beyond = false;
    g.for_each_coord(|c| beyond |= c.is_finite() && c.y.abs() > 90.0);
    if beyond {
        return Err("a latitude past ±90° is no place, so it cannot be moved, rotated or scaled".into());
    }
    if matches!(g, Geometry::Point(_) | Geometry::MultiPoint(_)) {
        return Ok(());
    }
    // A vertex missing a coordinate (or with an infinite one) is no place, and stays as it was:
    // it reaches no pole and makes no edge wide.
    let (mut pole, mut wide) = (false, false);
    g.for_each_coord(|c| pole |= c.is_finite() && c.y.abs() >= 90.0 - POLE_TOLERANCE);
    if pole {
        return Err("a line or polygon that reaches a pole can't be moved, rotated or scaled yet".into());
    }
    g.for_each_edge(|_, a, b| wide |= a.is_finite() && b.is_finite() && (b.x - a.x).abs() >= 180.0);
    if wide {
        return Err("features beyond 85.05° are moved, rotated and scaled on the ground, which can't yet take a line or polygon \
                    with an edge spanning 180° of longitude or more"
            .into());
    }
    Ok(())
}

/// The longest stretch of an edge, in degrees of longitude or latitude, that [`plane_at`] weighs
/// at once.
const CENTER_STEP_DEG: f64 = 0.5;
/// The most stretches it cuts one edge into (an edge 180° long takes 360).
const CENTER_STEPS_MAX: f64 = 1024.0;
/// The most stretches it cuts all the edges of one command's features into; past them, an edge is
/// weighed in one.
const CENTER_STEPS_TOTAL: usize = 1_000_000;

/// What a command's ground centers may still spend: the stretches left of [`CENTER_STEPS_TOTAL`],
/// and how many edges were weighed in one for want of them (said by [`center_notice`]).
struct CenterSteps {
    left: usize,
    coarse: usize,
}

impl CenterSteps {
    fn new() -> Self {
        Self { left: CENTER_STEPS_TOTAL, coarse: 0 }
    }
}

/// Says how many edges a command's ground centers weighed in one, past its limit of stretches.
fn center_notice(s: &mut Session, coarse: usize) {
    if coarse > 0 {
        s.warn(format!(
            "{coarse} edge(s) of features beyond 85.05° were weighed in one to find their center, past one command's limit of a million stretches: those centers are worked out more coarsely"
        ));
    }
}
/// The farthest (meters) a polar edit may carry a vertex from the center it's moved, turned or
/// scaled about: a quarter of the way around the world, well short of the center's antipode, where
/// the azimuthal equidistant plane tears.
const GROUND_REACH_M: f64 = 10_000_000.0;

/// The center on the sphere of `geoms`, which edits beyond Web Mercator's square move, turn and
/// scale about. It's the center of their lines and rings, each edge (as the analysis plane draws
/// it) weighed by length on the sphere in stretches of at most half a degree, so a vertex added
/// along an edge hardly moves it; with no edges of any length, of their vertices (their points).
/// The stretches come out of the command's `steps` ([`CENTER_STEPS_TOTAL`]); once they run out, an
/// edge is weighed in one, and counted in `steps.coarse`. A center at a pole takes its directions
/// from the prime meridian, however the features' longitudes are written. `None` when they balance
/// out (or have no finite coordinate).
fn plane_at<'a>(geoms: impl IntoIterator<Item = &'a Geometry>, steps: &mut CenterSteps) -> Option<Coord> {
    let (mut edges, mut vertices) = (SphericalMean::default(), SphericalMean::default());
    for g in geoms {
        g.for_each_coord(|c| vertices.add(c));
        if matches!(g, Geometry::Point(_) | Geometry::MultiPoint(_)) {
            continue;
        }
        g.for_each_edge(|_, a, b| {
            // An edge to a vertex missing a coordinate, or with an infinite one, weighs nothing
            // (an infinite latitude would otherwise reach a pole in the plane).
            if !(a.is_finite() && b.is_finite()) {
                return;
            }
            let span = (b.x - a.x).abs().max((b.y - a.y).abs()) / CENTER_STEP_DEG;
            let n = if span > 1.0 { span.ceil().min(CENTER_STEPS_MAX) } else { 1.0 };
            let n = if n as usize <= steps.left {
                n
            } else {
                steps.coarse += usize::from(n > 1.0);
                1.0
            };
            steps.left = steps.left.saturating_sub(n as usize);
            let (pa, pb) = (lonlat_to_plane(a), lonlat_to_plane(b));
            let at = |t: f64| plane_to_lonlat(Coord::new(pa.x + (pb.x - pa.x) * t, pa.y + (pb.y - pa.y) * t));
            let mut last = a;
            for k in 1..=n as usize {
                let q = if k as f64 >= n { b } else { at(k as f64 / n) };
                #[expect(
                    clippy::disallowed_methods,
                    reason = "weighs a centre by its pieces' lengths, not a measurement; polar edits wait on #2032 step C2f-6"
                )]
                edges.add_weighted(at((k as f64 - 0.5) / n), haversine_m(last, q));
                last = q;
            }
        });
    }
    // A feature whose edges all have no length (one point, repeated) is centered on its vertices.
    let c = edges.center().or_else(|| vertices.center())?;
    Some(if c.y.abs() >= 90.0 - POLE_TOLERANCE { Coord::new(0.0, 90f64.copysign(c.y)) } else { c })
}

/// `g` turned or scaled about its center: in Web Mercator, as always, by `merc` (taking the
/// center of `g`'s extent and a point, both in Web Mercator) while `g` and its result stay within
/// the square; otherwise on the ground (#1033), by `ground` (taking a point's meters east and north
/// of the feature's center, [`plane_at`], found within the command's `steps`).
fn about_center(
    g: &Geometry,
    merc: impl Fn(Coord, Coord) -> Coord,
    ground: impl Fn(Coord) -> Coord,
    steps: &mut CenterSteps,
) -> Result<Option<Geometry>, String> {
    if within_square(g) {
        // About the extent of the vertices that have both coordinates; one missing a coordinate
        // stays as it was, as on the ground.
        let c = lonlat_to_merc(g.extent().center());
        let done = g.map_coords(&|p: Coord| if p.is_finite() { merc_to_lonlat(merc(c, lonlat_to_merc(p))) } else { p });
        if within_square(&done) {
            return Ok(Some(done));
        }
    }
    ground_movable(g)?;
    let plane = Aeqd::new(plane_at(std::iter::once(g), steps).ok_or("the feature has no center to turn or scale it about")?);
    polar_transform(g, (&plane, &plane), None, ground).map(Some)
}

/// For a move, the center each selected feature moves about on the ground (#1033), by its place
/// in the selection (layer, row). Selected features that share a vertex move together: a group
/// whose features all `stay` within Web Mercator's square moves there, as always, and isn't in the
/// map; any other moves rigidly about its own center ([`plane_at`]), so shared vertices stay
/// shared, and groups apart move apart (a feature far from a pole isn't pulled along by one near
/// it, and features near both poles each have a center). A move on the ground goes at most
/// [`GROUND_REACH_M`] (`reach_m` is how far this one goes), and only features it can carry
/// ([`ground_movable`]). With the map, how many vertices move on the ground.
fn move_planes(
    s: &Session,
    own: &HashMap<u32, OwnGrid>,
    stays: impl Fn((u32, usize)) -> bool,
    reach_m: f64,
) -> Result<(HashMap<(u32, usize), Coord>, usize, usize), String> {
    // A feature with a place that can't be given in longitude/latitude isn't moved ([`modify_in`]
    // counts it), nor one of a layer moved along its own grid (`own`).
    let layers = s.map().layers.iter().filter(|l| !l.is_raster() && !l.selection.is_empty() && !own.contains_key(&l.id));
    let mut conversions = Vec::new();
    for l in layers {
        conversions.push((l, l.dataset.shown_conversion()?));
    }
    // Most moves stay within the square: then no feature needs grouping, and no geometry is built.
    // A row with no geometry, or with no place there, doesn't `stay`: it is left out below.
    if conversions.iter().all(|(l, _)| l.selection.iter().all(|r| stays((l.id, *r)))) {
        return Ok((HashMap::new(), 0, 0));
    }
    // In longitude/latitude, from each layer's own coordinates.
    let mut selected: Vec<((u32, usize), std::borrow::Cow<'_, Geometry>)> = Vec::new();
    for (l, to) in &conversions {
        for r in &l.selection {
            let Some(g) = l.dataset.features.geometry(*r) else { continue };
            if let Some(g) = rustgis_data::Dataset::converted_row_to_lonlat(to, g) {
                selected.push(((l.id, *r), g));
            }
        }
    }
    // The same holds when every feature that has a place there stays.
    let stay: Vec<bool> = selected.iter().map(|(key, _)| stays(*key)).collect();
    if stay.iter().all(|s| *s) {
        return Ok((HashMap::new(), 0, 0));
    }
    if reach_m > GROUND_REACH_M {
        return Err("a move on the ground (beyond or across 85.05°) can go at most 10,000 km at once".into());
    }
    // A feature leaving the square that can't move on the ground is refused before the selection
    // is grouped (those joined to it are checked once grouped).
    for ((_, g), stays) in selected.iter().zip(&stay) {
        if !stays {
            ground_movable(g)?;
        }
    }
    // Each feature's group: the lowest feature it's joined to through shared vertices, found by
    // following `group` up (union-find, pointing each feature on the way at the one above its own).
    let mut group: Vec<usize> = (0..selected.len()).collect();
    let find = |group: &mut [usize], mut i: usize| {
        while let Some(&up) = group.get(i) {
            if up == i {
                break;
            }
            let above = group.get(up).copied().unwrap_or(up);
            if let Some(g) = group.get_mut(i) {
                *g = above;
            }
            i = up;
        }
        i
    };
    let mut owner: HashMap<(i64, i64), usize> = HashMap::new();
    let vertices = selected.iter().map(|(_, g)| g.coord_count()).sum();
    owner.try_reserve(vertices).map_err(|_| "not enough memory to find which selected features share vertices")?;
    for (i, (_, g)) in selected.iter().enumerate() {
        let mut shared = Vec::new();
        g.for_each_coord(|c| {
            if c.is_finite() {
                match owner.entry(vertex_key(c)) {
                    std::collections::hash_map::Entry::Occupied(o) => shared.push(*o.get()),
                    std::collections::hash_map::Entry::Vacant(v) => {
                        v.insert(i);
                    }
                }
            }
        });
        for o in shared {
            let (a, b) = (find(&mut group, o), find(&mut group, i));
            if let Some(g) = group.get_mut(a.max(b)) {
                *g = a.min(b);
            }
        }
    }
    // In selection order, so the budget is spent the same way every time.
    let mut members: std::collections::BTreeMap<usize, Vec<usize>> = std::collections::BTreeMap::new();
    for i in 0..selected.len() {
        members.entry(find(&mut group, i)).or_default().push(i);
    }
    let (mut planes, mut ground, mut steps) = (HashMap::new(), 0usize, CenterSteps::new());
    for ids in members.values() {
        let geoms = || ids.iter().filter_map(|i| selected.get(*i).map(|(_, g)| &**g));
        if ids.iter().all(|i| stay.get(*i).copied().unwrap_or(true)) {
            continue;
        }
        for i in ids {
            let Some((_, g)) = selected.get(*i) else { continue };
            // Those leaving the square were checked above.
            if stay.get(*i).copied().unwrap_or(true) {
                ground_movable(g)?;
            }
            ground += g.coord_count();
        }
        let plane = plane_at(geoms(), &mut steps).ok_or("the selected features have no center to move them about")?;
        planes.extend(ids.iter().filter_map(|i| selected.get(*i).map(|(key, _)| (*key, plane))));
    }
    Ok((planes, ground, steps.coarse))
}

/// How near a pole (meters) a moved line or ring may come: nearer, it's taken to reach it.
const POLE_CLEARANCE_M: f64 = 0.02;

/// What [`polar_transform`] moves at once: a feature's point, a line's part, or a polygon's ring.
#[derive(Clone, Copy, PartialEq)]
enum PathKind {
    Point,
    Line,
    Ring,
}

/// `g` moved, turned or scaled on the ground (#1033): `f` takes each vertex's meters east and north
/// of the center in `from`, an azimuthal equidistant plane, and the result is placed back from
/// `to` (the same plane, or for a move one at the moved center). Vertices are moved one by one,
/// which a line or ring can't survive where it reaches or goes around a pole: callers refuse first
/// what [`ground_movable`] refuses, and here one that would be carried onto or around a pole is
/// refused, as is any feature carried farther than [`GROUND_REACH_M`] from the center. Longitudes
/// run on across ±180° as the vertices do, each point, and each part's and shell's first vertex,
/// in the range nearest where it was (so a feature is written as before, not a turn away), and a
/// polygon's holes in its shell's; but a vertex `placed` already (shared with a feature moved
/// before) lands exactly where it did, and a line or ring follows the first it has by whole turns
/// (another it shares, written a turn apart in the two features, stays a turn apart, as written).
/// A vertex missing a coordinate can't be placed on the ground: it stays as it was. Edges stay
/// straight in longitude/latitude between the moved vertices.
fn polar_transform(
    g: &Geometry,
    (from, to): (&Aeqd, &Aeqd),
    mut placed: Option<&mut HashMap<(i64, i64), Coord>>,
    f: impl Fn(Coord) -> Coord,
) -> Result<Geometry, String> {
    use rustgis_data::geometry::{ring_contains, seg_dist2};
    let poles = [to.forward(Coord::new(0.0, 90.0)), to.forward(Coord::new(0.0, -90.0))];
    // A path moved, back in longitude/latitude, its first vertex in the range nearest the
    // longitude `anchor` (a hole's), or else where it was.
    let mut path = |pts: &[Coord], kind: PathKind, anchor: Option<f64>| -> Result<Vec<Coord>, String> {
        let mut out = Vec::with_capacity(pts.len());
        for c in pts {
            // A vertex missing a coordinate, or with an infinite one, is no place: it isn't
            // measured here, and stays as it was below.
            let p = if c.is_finite() { f(from.forward(*c)) } else { Coord::new(f64::NAN, f64::NAN) };
            if p.x.hypot(p.y) > GROUND_REACH_M {
                return Err("features beyond 85.05° are edited on the ground about their center, and that would carry one more \
                            than 10,000 km from it"
                    .into());
            }
            out.push(p);
        }
        let near = |pole: Coord| seg_dist2(&out, pole) <= POLE_CLEARANCE_M * POLE_CLEARANCE_M;
        if kind != PathKind::Point && poles.iter().any(|pole| near(*pole) || (kind == PathKind::Ring && ring_contains(&out, *pole))) {
            return Err("that would carry a line or polygon onto or around a pole, which it can't cross yet".into());
        }
        for (v, was) in out.iter_mut().zip(pts) {
            *v = if was.is_finite() { to.inverse(*v) } else { *was };
        }
        // Each vertex's whole turns: a point's nearest where it was; a line's or ring's carried on
        // from the vertex before (the last placed: one missing a coordinate is left out), not
        // wrapped at ±180°, from its first vertex's.
        let mut whole: Vec<f64> = Vec::with_capacity(out.len());
        let mut before: Option<f64> = None;
        for (c, was) in out.iter().zip(pts) {
            let near = if kind == PathKind::Point { was.x } else { before.or(anchor).unwrap_or(was.x) };
            let t = if was.is_finite() { turns(c.x, near) } else { 0.0 };
            if was.is_finite() {
                before = Some(c.x + t);
            }
            whole.push(t);
        }
        if let Some(placed) = placed.as_deref_mut() {
            // A line or ring follows its first vertex placed before by whole turns.
            let aligned = if kind == PathKind::Point {
                0.0
            } else {
                pts.iter()
                    .zip(&out)
                    .zip(&whole)
                    .find_map(|((c, p), t)| placed.get(&vertex_key(*c)).filter(|_| c.is_finite()).map(|was| turns(p.x + t, was.x)))
                    .unwrap_or(0.0)
            };
            for ((p, t), at) in out.iter_mut().zip(whole).zip(pts) {
                if !at.is_finite() {
                    continue;
                }
                p.x += t + aligned;
                // A vertex placed before lands exactly there (written perhaps as 180° there and
                // −180° here), when it's the same place to within rounding, or for a point whole
                // turns away.
                let was = *placed.entry(vertex_key(*at)).or_insert(*p);
                let off = if kind == PathKind::Point { turns(p.x, was.x) } else { 0.0 };
                if (was.x - p.x - off).abs() < 1e-9 && (was.y - p.y).abs() < 1e-9 {
                    *p = was;
                }
            }
        } else {
            out.iter_mut().zip(whole).for_each(|(c, t)| c.x += t);
        }
        // Written straight in longitude/latitude, a line or ring must still be what was moved: no
        // edge spanning 180° or more (it would run around the other side of a pole), and a closed
        // ring closed. An edge to a vertex missing a coordinate, or with an infinite one, left as
        // it was, is no edge here.
        let wide = out.windows(2).any(|w| matches!(w, [a, b] if a.is_finite() && b.is_finite() && (b.x - a.x).abs() >= 180.0));
        let opened = kind == PathKind::Ring && pts.first() == pts.last() && out.first() != out.last();
        if kind != PathKind::Point && (wide || opened) {
            return Err("that would carry a line or polygon onto or around a pole, which it can't cross yet".into());
        }
        Ok(out)
    };
    Ok(match g {
        Geometry::Point(c) => Geometry::Point(path(std::slice::from_ref(c), PathKind::Point, None)?.first().copied().unwrap_or(*c)),
        Geometry::MultiPoint(v) => Geometry::MultiPoint(path(v, PathKind::Point, None)?),
        Geometry::Line(parts) => Geometry::Line(parts.iter().map(|p| path(p, PathKind::Line, None)).collect::<Result<_, _>>()?),
        Geometry::Polygon(polys) => {
            let mut moved = Vec::with_capacity(polys.len());
            for rings in polys {
                // Its holes go in its shell's range, nearest the middle of the shell's longitudes,
                // however far the shell runs on or follows a shared vertex.
                let (mut out, mut anchor): (Vec<Vec<Coord>>, Option<f64>) = (Vec::with_capacity(rings.len()), None);
                for ring in rings {
                    let ring = path(ring, PathKind::Ring, anchor)?;
                    if out.is_empty() {
                        let (lo, hi) = ring
                            .iter()
                            .filter(|c| c.x.is_finite())
                            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), c| (lo.min(c.x), hi.max(c.x)));
                        if lo <= hi {
                            anchor = Some((lo + hi) / 2.0);
                        }
                    }
                    out.push(ring);
                }
                moved.push(out);
            }
            Geometry::Polygon(moved)
        }
    })
}

/// [`modify_in`] for a move, turn or scale, which leaves a vertex missing a coordinate (or with an
/// infinite one) where it was: says how many of the features it changed have one. A layer in
/// `own` gives its geometry in its own coordinates, to be changed in its grid. Labels moved along lines
/// stay on the side they were as the line runs: half a turn may leave a line on itself, run the other way.
fn move_features(
    s: &mut Session,
    own: &HashMap<u32, OwnGrid>,
    mut change: impl FnMut((u32, usize), &Geometry) -> Result<Option<Geometry>, String>,
) -> CmdResult {
    s.keep_slid_labels();
    let mut missing = 0usize;
    let space = |id: u32| if own.contains_key(&id) { Space::Own } else { Space::LonLat };
    let done = modify_in(s, space, |key, g| {
        let moved = change(key, g)?;
        if moved.is_some() {
            let mut has = false;
            g.for_each_coord(|c| has |= !c.is_finite());
            missing += usize::from(has);
        }
        Ok(moved)
    });
    // (A plugin's step that fails keeps the layers it had turned.)
    s.remember_slid_labels();
    let done = done?;
    if missing > 0 {
        s.warn(format!("{missing} feature(s) have a vertex missing a coordinate or with an infinite one, which was left where it was"));
    }
    Ok(done)
}

/// Where [`modify_in`] gives each geometry to a change.
#[derive(Clone, Copy, PartialEq)]
enum Space {
    /// In longitude/latitude, written back in the layer's own coordinates, keeping what the
    /// change left as stored.
    LonLat,
    /// In the layer's own coordinates, as stored: for a change that only reorders vertices (a
    /// flip), or one made in the layer's own grid ([`OwnGrid`]), so a feature with a place that
    /// can't be given in longitude/latitude changes too.
    Own,
}

/// Applies a geometry change to every selected feature of every layer (in the selection's layers),
/// each layer's geometry given in the [`Space`] `space` gives for its id. In longitude/latitude
/// ([`Space::LonLat`]), a feature with a place that can't be given there is left as it is, and
/// said with a count per layer; when every changeable feature is such a feature, the edit is
/// refused saying why.
fn modify_in(
    s: &mut Session,
    space: impl Fn(u32) -> Space,
    change: impl FnMut((u32, usize), &Geometry) -> Result<Option<Geometry>, String>,
) -> CmdResult {
    // Said however the edit ends: a standalone rollback withdraws it, while a non-atomic plugin
    // step that fails on a later layer keeps earlier layers' writes and their notice.
    let mut drops = rustgis_data::ZmDrops::default();
    let done = modify_in_counting(s, space, change, &mut drops);
    super::edit::say_zm_drops(s, &drops, "Modify");
    done
}

/// [`modify_in`], counting into `drops` any rows whose heights and measures it dropped.
fn modify_in_counting(
    s: &mut Session,
    space: impl Fn(u32) -> Space,
    mut change: impl FnMut((u32, usize), &Geometry) -> Result<Option<Geometry>, String>,
    drops: &mut rustgis_data::ZmDrops,
) -> CmdResult {
    let mut n = 0;
    let mut unplaced: Vec<(String, usize)> = Vec::new();
    let ids: Vec<u32> = s.map().layers.iter().filter(|l| !l.selection.is_empty() && !l.is_raster()).map(|l| l.id).collect();
    for id in ids {
        let mut changes = Vec::new();
        let l = s.map().layer(id).ok_or("no such layer")?;
        let selection = l.selection.clone();
        let to = match space(id) {
            Space::LonLat => Some(l.dataset.shown_conversion()?),
            Space::Own => None,
        };
        let mut left = 0usize;
        for r in selection {
            // Read first, writing only a row that changes: the first write copies the layer's rows
            // when Undo shares them, and frees history set aside for that copy (#2431).
            let l = s.map().layer(id).ok_or("no such layer")?;
            let Some(own) = l.dataset.features.geometry(r) else { continue };
            let g = match &to {
                Some(to) => {
                    let Some(lonlat) = rustgis_data::Dataset::converted_to_lonlat(to, &own) else {
                        left += 1;
                        continue;
                    };
                    let Some(g) = change((id, r), &lonlat)? else { continue };
                    super::edit::validate(&g)?;
                    // A change of the whole shape (a move, a rotation) has no place of its own to
                    // snap: only the feature's own places are held, with no search of other
                    // features.
                    let mut held = rustgis_data::HeldPlaces::default();
                    l.dataset.hold_places(&own, None, &mut held);
                    l.dataset.edit_from_lonlat(g, &held)?
                }
                None => {
                    let Some(g) = change((id, r), &own)? else { continue };
                    super::edit::validate(&g)?;
                    g
                }
            };
            let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
            let Some(before) = l.dataset.features.row(r).map(RowRef::to_feature) else { continue };
            // The row's own vertices, moved: each keeps its height and measure.
            l.dataset.features.move_geometry(r, g, drops);
            changes.push(Change { before: Some(before), row: Some(r) });
            n += 1;
        }
        if left > 0 {
            unplaced.push((s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default(), left));
        }
        s.map_mut().layer_mut(id).ok_or("no such layer")?.touch_geometry();
        apply(s, id, changes)?;
    }
    if n == 0 && !unplaced.is_empty() {
        return Err(format!("{}, so nothing selected can be changed this way", unplaced_said(&unplaced)));
    }
    if n == 0 {
        return Err("nothing selected can be changed this way".into());
    }
    if !unplaced.is_empty() {
        s.warn(format!("{}, so they were left as they were", unplaced_said(&unplaced)));
    }
    Ok(json!({"modified": n}))
}

/// Flip Line: each selected line with its parts and their vertices in the opposite order, in
/// the layer's own coordinates as stored, as only the order changes. Every vertex takes its
/// height and measure with it ([`GeometryZ::reversed`]). A label moved along its line stays there.
fn flip(s: &mut Session) -> CmdResult {
    let mut n = 0;
    let mut drops = rustgis_data::ZmDrops::default();
    let ids: Vec<u32> = s.map().layers.iter().filter(|l| !l.selection.is_empty() && !l.is_raster()).map(|l| l.id).collect();
    for id in ids {
        let mut changes = Vec::new();
        let selection = s.map().layer(id).ok_or("no such layer")?.selection.clone();
        // Check every selected line before writing any, holding only row indices: reversing keeps
        // emptiness and vertex counts, so a refusal leaves the layer as it was without keeping a
        // second copy of the selected geometry.
        let l = s.map().layer(id).ok_or("no such layer")?;
        let mut rows = Vec::new();
        for r in selection {
            let Some(row) = l.dataset.features.row(r) else { continue };
            let Some(held) = row.geometry() else { continue };
            let g @ Geometry::Line(_) = &*held else { continue };
            super::edit::validate(g)?;
            rows.push(r);
        }
        if rows.is_empty() {
            continue;
        }
        let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
        for r in rows {
            let Some(row) = l.dataset.features.row(r) else { continue };
            let Some(flipped) = row.shape().and_then(|shape| GeometryZ::of(&shape).reversed()) else { continue };
            let flipped = flipped.into_shape().map_err(|e| e.to_string())?;
            let before = row.to_feature();
            l.dataset.features.set_shape(r, Some(flipped), &mut drops);
            changes.push(Change { before: Some(before), row: Some(r) });
            n += 1;
        }
        s.map_mut().layer_mut(id).ok_or("no such layer")?.touch_geometry();
        apply(s, id, changes)?;
    }
    if n == 0 {
        return Err("nothing selected can be changed this way".into());
    }
    super::edit::say_zm_drops(s, &drops, "Flip Line");
    Ok(json!({"modified": n}))
}

/// "n feature(s) of 'a' (k), 'b' (m) have a place that can't be given in longitude/latitude":
/// the features an edit in longitude/latitude leaves out, by layer.
pub(crate) fn unplaced_said(by_layer: &[(String, usize)]) -> String {
    let n: usize = by_layer.iter().map(|(_, k)| k).sum();
    let layers = by_layer.iter().map(|(name, k)| format!("'{name}' ({k})")).collect::<Vec<_>>().join(", ");
    format!("{n} feature(s) of {layers} have a place that can't be given in longitude/latitude")
}

fn set_geometry(s: &mut Session, p: &Json) -> CmdResult {
    let id = s.layer_id(p)?;
    let row = p.get("row").and_then(Json::as_u64).ok_or("row is required")? as usize;
    let shape = super::edit::shape_param(p)?;
    replace_with_shape(s, id, row, shape, p.get("geometry"))?;
    Ok(Json::Null)
}

/// Moves, inserts or deletes one vertex of a feature: one edit, through the same checks and undo
/// as `edit.setGeometry`.
fn edit_vertex(s: &mut Session, p: &Json) -> CmdResult {
    let id = s.layer_id(p)?;
    let row = p.get("row").and_then(Json::as_u64).ok_or("row is required")? as usize;
    // Absent is 0 (part and ring); anything else must be a whole number, never quietly 0.
    let num = |k: &str| -> Result<Option<usize>, String> {
        match p.get(k) {
            None | Some(Json::Null) => Ok(None),
            Some(v) => v.as_u64().map(|n| Some(n as usize)).ok_or_else(|| format!("{k} must be a whole number")),
        }
    };
    let v = rustgis_data::VertexId::new(num("part")?.unwrap_or(0), num("ring")?.unwrap_or(0), num("index")?.ok_or("index is required")?);
    let action = ps(p, "action").ok_or("action is required")?;
    if !matches!(action, "move" | "insert" | "delete") {
        return Err(format!("unknown action '{action}'"));
    }
    // A deleted vertex needs no place.
    let own_at = own_place(p)?;
    let l = s.map().layer(id).ok_or("no such row")?;
    let feature = l.dataset.features.row(row).ok_or("no such row")?;
    let own = feature.geometry().ok_or("the feature has no shape")?;
    // Each vertex with its height and measure, so the edit takes them along (#726).
    let stored = GeometryZ::of(&feature.shape().ok_or("the feature has no shape")?);
    // Deleting a vertex, or placing one in the layer's own coordinates, edits the feature as it
    // is stored: no other vertex moves, and a feature with no place in longitude/latitude can be
    // edited too (#2032 C2f-7).
    if action == "delete" || own_at.is_some() {
        let (g, v, given) = vertex_edit(stored, action, v, || own_at.ok_or_else(|| "x and y are both required".to_string()))?;
        replace_shape_own_given(s, id, row, shape_of(g)?, Given { inserted: given, ..Given::default() })?;
        return Ok(json!({"part": v.part, "ring": v.ring, "index": v.index}));
    }
    // In longitude/latitude, from the layer's own coordinates (`replace_shape` writes it back).
    let lonlat = l.dataset.feature_to_lonlat(feature.id(), &own).ok().and_then(|g| stored.clone().placed(&g));
    let Some(g) = lonlat else {
        // A feature with a place that has no longitude/latitude: edited as stored, the place given
        // in longitude/latitude written in the layer's coordinates (a place snapped to as stored).
        let (g, v, given) = vertex_edit(stored, action, v, || lonlat_in_own(s, id, lonlat_place(p)?))?;
        replace_shape_own_given(s, id, row, shape_of(g)?, Given { inserted: given, ..Given::default() })?;
        return Ok(json!({"part": v.part, "ring": v.ring, "index": v.index}));
    };
    let (g, v, given) = vertex_edit(g, action, v, || lonlat_place(p))?;
    replace_shape(s, id, row, g, given)?;
    Ok(json!({"part": v.part, "ring": v.ring, "index": v.index}))
}

/// The shape a row stores of an edited geometry.
fn shape_of(g: GeometryZ) -> Result<rustgis_data::Shape, String> {
    g.into_shape().map_err(|e| e.to_string())
}

/// What an inserted vertex's height or measure is, when the edit worked it out or left it
/// without one: said once the edit is made, and taken back with it.
const INTERPOLATED_HEIGHT: &str =
    "The inserted vertex's Z or M value (height or measure) was interpolated along its edge, between the values at the edge's ends";
const MISSING_HEIGHT: &str =
    "The inserted vertex has no Z or M value (height or measure): an end of its edge has none, or it lies past the line's end";

fn say_inserted(s: &mut Session, given: Option<rustgis_data::Inserted>) {
    use crate::notice_text::NoticeText;
    let Some(given) = given else { return };
    let text = match (given.interpolated, given.missing) {
        (true, true) => NoticeText::format(
            "{interpolated}. {missing}",
            [("interpolated", NoticeText::term(INTERPOLATED_HEIGHT)), ("missing", NoticeText::term(MISSING_HEIGHT))],
        ),
        (true, false) => NoticeText::term(INTERPOLATED_HEIGHT),
        (false, true) => NoticeText::term(MISSING_HEIGHT),
        (false, false) => return,
    };
    s.notify_loss(rustgis_data::loss::LossCode::ApproximatedZm, text);
}

/// A place in longitude/latitude in the coordinates of layer `id`, as [`replace_geometry`] writes
/// an edit's places: a stored place of a layer in its system that it reads as ([`held_places`]),
/// as stored; any other converted as the layer is drawn.
fn lonlat_in_own(s: &Session, id: u32, at: Coord) -> Result<Coord, String> {
    let point = Geometry::Point(at);
    let held = held_places(s, id, &[], &[&point]);
    match s.map().layer(id).ok_or("no such layer")?.dataset.edit_from_lonlat(point, &held)? {
        Geometry::Point(c) => Ok(c),
        _ => Err("the place can't be given in the layer's coordinates".into()),
    }
}

/// A vertex's place given in the layer's own coordinates (`x`, `y`: as the vertex editor gives it
/// on a map in the layer's system, #2032 C2f-7), or `None` when it is given in longitude/latitude
/// ([`lonlat_place`]) or not at all. Both kinds at once, or half of one, are refused.
pub(super) fn own_place(p: &Json) -> Result<Option<Coord>, String> {
    let given = |k: &str| p.get(k).is_some_and(|v| !v.is_null());
    if !given("x") && !given("y") {
        // Half a pair is refused here too, even where no place is needed (a deleted vertex).
        if given("lon") != given("lat") {
            return Err("lon and lat are both required".into());
        }
        return Ok(None);
    }
    if given("lon") || given("lat") {
        return Err("give lon and lat or x and y, not both".into());
    }
    let (x, y) = (f(p, "x").ok_or("x and y are both required")?, f(p, "y").ok_or("x and y are both required")?);
    if !(x.is_finite() && y.is_finite()) {
        return Err("x and y must be numbers".into());
    }
    Ok(Some(Coord::new(x, y)))
}

/// A vertex's place given in longitude/latitude (`lon`, `lat`).
pub(super) fn lonlat_place(p: &Json) -> Result<Coord, String> {
    let (lon, lat) = (f(p, "lon").ok_or("lon is required")?, f(p, "lat").ok_or("lat is required")?);
    if !(lon.is_finite() && lat.is_finite()) || lon.abs() > 360.0 || lat.abs() > 90.0 {
        return Err("lon and lat are degrees".into());
    }
    Ok(Coord::new(lon, lat))
}

/// [`edit_vertex`]'s `action` on vertex `v` of `g`, placing a moved or inserted vertex `at`, with
/// the vertex edited after it (an inserted one follows `v`).
fn vertex_edit(
    g: GeometryZ,
    action: &str,
    v: rustgis_data::VertexId,
    at: impl FnOnce() -> Result<Coord, String>,
) -> Result<(GeometryZ, rustgis_data::VertexId, Option<rustgis_data::Inserted>), String> {
    match action {
        "move" => Ok((g.move_vertex(v, at()?).ok_or("no such vertex")?, v, None)),
        "insert" => {
            let (g, given) = g.insert_vertex(v, at()?).ok_or("vertices can only be inserted in lines and polygons")?;
            Ok((g, rustgis_data::VertexId::new(v.part, v.ring, v.index + 1), Some(given)))
        }
        "delete" => Ok((g.delete_vertex(v)?, v, None)),
        a => Err(format!("unknown action '{a}'")),
    }
}

/// The places an edit of layer `id`, given in longitude/latitude (`edited`), keeps as stored when
/// written back ([`rustgis_data::Dataset::edit_from_lonlat`]): those of the features it changes
/// (`originals`, in the layer's own coordinates), and a stored place of a feature in a layer of the
/// same system that one of its other places reads exactly as (a vertex snapped to, a feature
/// pasted where it was copied from). Each other place is converted on its own to find what is
/// stored near it, so no stored place is missed however large the edit, and only stored places
/// one of them reads as are held. The features near them are found through each layer's grid of
/// boxes ([`rustgis_map::Layer::rows_touching`]), made once until that layer's rows change: the
/// first search after an edit walks the edited layer's rows again to make its grid (as the search
/// before the grid did each time), the other layers of its system keep theirs.
/// Empty while the layer is in longitude/latitude: its edits are written as they are.
pub(crate) fn held_places(s: &Session, id: u32, originals: &[&Geometry], edited: &[&Geometry]) -> rustgis_data::HeldPlaces {
    held_places_of(s, id, originals.iter().copied(), edited)
}

/// [`held_places`] of `originals` given one at a time, each let go once its places are held.
pub(crate) fn held_places_of<G: std::borrow::Borrow<Geometry>>(
    s: &Session,
    id: u32,
    originals: impl IntoIterator<Item = G>,
    edited: &[&Geometry],
) -> rustgis_data::HeldPlaces {
    let mut held = rustgis_data::HeldPlaces::default();
    let Some(l) = s.map().layer(id).filter(|l| !l.dataset.edits_in_lonlat()) else { return held };
    for g in originals {
        l.dataset.hold_places(g.borrow(), None, &mut held);
    }
    // Only what an edited place still lacks is held from here on.
    held.want_only(edited);
    let system = l.dataset.coord_crs();
    // Through the map's system when the layer is shown through it: the route its stored places
    // are read by, so a place snapped to one lands within the box looked in.
    let Ok(to_own) = l.dataset.shown_from_lonlat() else { return held };
    // The places not held yet, each in the layer's coordinates, and the box they are in there,
    // padded by what a round trip moves a place: a stored place reading as one lies within it.
    let mut within = rustgis_geom::Extent::EMPTY;
    for g in edited {
        g.for_each_coord(|c| {
            if c.is_finite()
                && held.get(c).is_none()
                && let Some(own) = to_own.point(c)
            {
                let r = round_trip_reach(own);
                within = within.union(&rustgis_geom::Extent { min_x: own.x - r, min_y: own.y - r, max_x: own.x + r, max_y: own.y + r });
            }
        });
    }
    if within.is_empty() {
        return held;
    }
    for m in s.map().layers.iter().filter(|m| !m.is_raster() && m.dataset.coord_crs() == system) {
        for row in m.rows_touching(&within) {
            if let Some(g) = m.dataset.features.geometry(row)
                && g.extent().intersects(&within)
            {
                m.dataset.hold_places(&g, Some(&within), &mut held);
            }
        }
    }
    held
}

/// A line drawn on the map, in longitude/latitude, in the coordinates of layer `id`, held in a
/// projected system, for an edit worked out there (#2032 C2f-7): a point snapped to a stored place
/// of a layer in that system is that place, as stored ([`held_places`]); any other is converted
/// as the layer is drawn ([`rustgis_data::Dataset::shown_from_lonlat`]).
pub(super) fn line_in_own(s: &Session, id: u32, line: &[Coord]) -> Result<Vec<Coord>, String> {
    let held = held_places(s, id, &[], &[&Geometry::Line(vec![line.to_vec()])]);
    // Through the map's system when the layer is shown through it, as its features are drawn.
    let to = s.map().layer(id).ok_or("no such layer")?.dataset.shown_from_lonlat()?;
    line.iter()
        .map(|c| {
            held.get(*c)
                .or_else(|| to.point(*c))
                .ok_or_else(|| "a point of the line is no place in the layer's coordinate system".to_string())
        })
        .collect()
}

/// How far a round trip through longitude/latitude may move place `c`, in its own units, with
/// room to spare: a millionth of its size.
fn round_trip_reach(c: Coord) -> f64 {
    1e-6 * c.x.abs().max(c.y.abs()).max(1.0)
}

/// Replaces a feature's shape with one of the layer's kind, as one edit: `g` in longitude/latitude,
/// written in the layer's own coordinates.
pub(crate) fn replace_geometry(s: &mut Session, id: u32, row: usize, g: Geometry) -> Result<(), String> {
    replace_with_shape(s, id, row, rustgis_data::Shape::flat(g), None)
}

/// [`replace_geometry`] with the heights of the shape's vertices when it has them. `source` is the
/// GeoJSON the shape was read from, for what reading it left out.
fn replace_with_shape(s: &mut Session, id: u32, row: usize, shape: rustgis_data::Shape, source: Option<&Json>) -> Result<(), String> {
    super::edit::validate(shape.geometry())?;
    // What the edit left of the feature, or snapped to, stays as stored.
    let original = s.map().layer(id).and_then(|l| l.dataset.features.geometry(row));
    let held = held_places(s, id, &original.as_deref().into_iter().collect::<Vec<_>>(), &[shape.geometry()]);
    let mut drops = rustgis_data::ZmDrops::default();
    let dataset = &s.map().layer(id).ok_or("no such layer")?.dataset;
    let shape = dataset.heights_from_lonlat().moved_by(shape, |g| dataset.edit_from_lonlat(g, &held), &mut drops)?;
    replace_restoring_values(s, id, row, shape, Given { converted: drops, source, ..Given::default() })
}

/// [`replace_geometry`] with `g` in the layer's own coordinates, written as it is: for a shape
/// built in its own grid (#2032 C2f-6).
pub(crate) fn replace_geometry_own(s: &mut Session, id: u32, row: usize, g: Geometry) -> Result<(), String> {
    replace_restoring_values(s, id, row, rustgis_data::Shape::flat(g), Given::default())
}

fn replace_restoring_values(s: &mut Session, id: u32, row: usize, shape: rustgis_data::Shape, given: Given<'_>) -> Result<(), String> {
    let prior = s.map().layer(id).and_then(|l| l.dataset.features.row(row)).ok_or("no such row")?;
    let (shape, notices) = rustgis_analysis::topology::replacement_values(shape, prior)?;
    replace_shape_own_given(s, id, row, shape, Given { retained: notices, ..given })
}

/// [`replace_geometry`] with an edit of the feature's own vertices, each with its height and
/// measure: written in the layer's own coordinates, the vertices keeping theirs.
fn replace_shape(s: &mut Session, id: u32, row: usize, g: GeometryZ, given: Option<rustgis_data::Inserted>) -> Result<(), String> {
    let lonlat = g.geometry();
    super::edit::validate(&lonlat)?;
    let original = s.map().layer(id).and_then(|l| l.dataset.features.geometry(row));
    let held = held_places(s, id, &original.as_deref().into_iter().collect::<Vec<_>>(), &[&lonlat]);
    let own = s.map().layer(id).ok_or("no such layer")?.dataset.edit_from_lonlat(lonlat, &held)?;
    // Written back vertex for vertex; were it not, the shape is in x and y, and the write says so.
    let (shape, given) = match g.placed(&own) {
        Some(g) => (shape_of(g)?, given),
        None => (rustgis_data::Shape::flat(own), None),
    };
    replace_shape_own_given(s, id, row, shape, Given { inserted: given, ..Given::default() })
}

/// What became of the shape given to [`replace_shape_own_given`] on its way there.
#[derive(Default)]
struct Given<'a> {
    /// An inserted vertex's height or measure, worked out or missing.
    inserted: Option<rustgis_data::Inserted>,
    /// Rows whose heights and measures converting the shape to the layer's coordinates dropped.
    converted: rustgis_data::ZmDrops,
    /// What values an explicit replacement found along the prior vertex path or left missing.
    retained: Vec<rustgis_data::loss::LossMessage>,
    /// The GeoJSON the shape was read from, for numbers past the height.
    source: Option<&'a Json>,
}

/// Writes the shape in the layer's coordinates and reports what happened to its ordinates.
/// A non-atomic plugin step that retains the write on failure keeps the notices.
fn replace_shape_own_given(s: &mut Session, id: u32, row: usize, shape: rustgis_data::Shape, given: Given) -> Result<(), String> {
    let g = shape.geometry();
    super::edit::validate(g)?;
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    if l.geometry_type() != GeometryType::None && l.geometry_type() != g.kind() {
        return Err(format!("a {} can't replace a {}", g.kind().label(), l.geometry_type().label()));
    }
    // The row checked before writing: the first write copies the layer's rows when Undo shares
    // them, and frees history set aside for that copy (#2431).
    let before = l.dataset.features.row(row).map(RowRef::to_feature).ok_or("no such row")?;
    let mut drops = rustgis_data::ZmDrops::default();
    l.dataset.features.set_shape(row, Some(shape), &mut drops);
    l.touch_geometry();
    // Said before `apply`: a standalone rollback withdraws them, while a non-atomic plugin step
    // that keeps the write on failure keeps the notices.
    if !given.retained.iter().any(|notice| notice.code == rustgis_data::loss::LossCode::DroppedZm) {
        super::edit::say_zm_drops(s, &drops, "Edit");
    }
    say_inserted(s, given.inserted);
    for notice in given.retained {
        s.say(rustgis_data::loss::Note::loss(notice.code, notice.text));
    }
    let applied = apply(s, id, vec![Change { before: Some(before), row: Some(row) }]);
    // Said after `apply`, whatever it answered: a retained write keeps them, and notices from the
    // layer's rules can't push them out of the list.
    super::edit::say_zm_drops(s, &given.converted, "Set Geometry");
    super::edit::say_extra_numbers(s, given.source);
    applied
}

/// The one layer holding the selection.
fn selection_layer(s: &Session) -> Result<u32, String> {
    let ls: Vec<u32> = s.map().layers.iter().filter(|l| !l.selection.is_empty()).map(|l| l.id).collect();
    match ls.as_slice() {
        [id] => Ok(*id),
        [] => Err(rustgis_data::error::ErrorCode::NothingSelected.message(super::NOTHING_SELECTED)),
        _ => Err("select features in one layer only".into()),
    }
}

/// Refuses to put the shapes of the features at `rows` of `l`, or pieces of them, in other rows (`doing`)
/// when its GeoPackage holds more of one than the layer does: with its own row deleted, by this edit or a
/// later one, the next save would delete the only whole copy.
pub(super) fn refuse_losing_stored(l: &rustgis_map::Layer, rows: impl Iterator<Item = usize>, doing: &str) -> Result<(), String> {
    let Some(edit) = &l.gpkg else { return Ok(()) };
    let ids = rows.filter_map(|r| l.dataset.features.row(r)).map(|f| f.id());
    let more: Vec<_> = ids.filter(|&id| edit.may_hold_more(id)).collect();
    let Some(first) = more.first().map(|id| id.cast_signed()) else { return Ok(()) };
    if edit.not_whole.is_none() {
        return Err(format!(
            "this project doesn't say for which features the GeoPackage holds curves, or parts that weren't loaded, which {doing} \
             would lose. In the desktop app, save the edits, use Discard Edits to load the table again, then retry"
        ));
    }
    let (others, them) = if more.len() > 1 { (format!(" and {} more", more.len() - 1), "them") } else { (String::new(), "it") };
    Err(format!(
        "the GeoPackage holds curves, or parts that weren't loaded, for feature {first}{others}, which {doing} would lose. \
         Leave {them} out of the selection, or export the layer to a new table or file"
    ))
}

/// Runs on the UI thread: it replaces the rows selected when it is run, which could be edited, or the
/// selection changed, while it worked elsewhere. Its union is one step of the overlay engine, with no Cancel check inside it.
fn merge(s: &mut Session, _: &Json) -> CmdResult {
    let id = selection_layer(s)?;
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    let mut sel = l.selection.clone();
    sel.sort_unstable();
    sel.dedup();
    if sel.len() < 2 {
        return Err("select two or more features to merge".into());
    }
    refuse_losing_stored(l, sel.iter().copied(), "merging")?;
    // Held in a projected system, merged in its own coordinates, as they are: the shapes are
    // unioned where their segments run straight there (#2032 C2f-7), and nothing is converted.
    // Otherwise merged in longitude/latitude, from the layer's own coordinates, and written back
    // in them, the places it keeps as stored; a feature with a place that can't be given there
    // refuses the merge, naming it: the merged shape would lose that place.
    let own = OwnGrid::of(l).is_some();
    // The rows, each geometry read where it is used rather than held built beside the copies.
    let with_ids: Vec<(u64, rustgis_data::RowRef<'_>)> =
        sel.iter().filter_map(|r| l.dataset.features.row(*r)).filter(|f| f.has_geometry()).map(|f| (f.id(), f)).collect();
    let geoms: Vec<Geometry> = if own {
        with_ids.iter().filter_map(|(_, f)| f.geometry().map(std::borrow::Cow::into_owned)).collect()
    } else {
        with_ids
            .iter()
            .filter_map(|(fid, f)| {
                let g = f.geometry()?;
                Some(l.dataset.feature_to_lonlat(*fid, &g).map(std::borrow::Cow::into_owned))
            })
            .collect::<Result<_, _>>()?
    };
    let kind = |g: &Geometry| match g {
        Geometry::Point(_) | Geometry::MultiPoint(_) => 0,
        Geometry::Line(_) => 1,
        Geometry::Polygon(_) => 2,
    };
    if geoms.len() != sel.len() || geoms.windows(2).any(|w| w.first().map(kind) != w.get(1).map(kind)) {
        return Err("merge features of one kind (all points, all lines or all polygons), each with a shape".into());
    }
    let (merged, thin, polygon_values, notices) = {
        let _plane = own.then(|| rustgis_analysis::convert::install(rustgis_analysis::convert::run_plane_for(l.dataset.coord_crs())));
        let (union, thin) =
            rustgis_analysis::topology::merge(&geoms).map_err(|(why, which)| match which.and_then(|i| with_ids.get(i)) {
                Some((fid, _)) => format!("these features can't be merged because of feature {fid}: {why}"),
                None => format!("these features can't be merged: {why}"),
            })?;
        let (values, notices) =
            if matches!(union, Geometry::Polygon(_)) && sel.iter().any(|&r| l.dataset.features.row(r).is_some_and(|f| f.has_zm())) {
                let sources = geoms.iter().zip(sel.iter().map(|&r| l.dataset.features.zm(r)));
                rustgis_analysis::topology::merged_polygon_values(&union, sources)?
            } else {
                (None, Vec::new())
            };
        (union, thin, values, notices)
    };
    drop(geoms);
    let merged = if own {
        merged
    } else {
        let mut held = rustgis_data::HeldPlaces::default();
        for g in with_ids.iter().filter_map(|(_, f)| f.geometry()) {
            l.dataset.hold_places(&g, None, &mut held);
        }
        l.dataset.edit_from_lonlat(merged, &held)?
    };
    let keep = sel.first().copied().ok_or_else(|| rustgis_data::error::ErrorCode::NothingSelected.message(super::NOTHING_SELECTED))?;
    // Lines and points retain their input order and layout. The union's values already follow
    // the output layout before coordinates were converted back.
    let same_parts = match &merged {
        // The features' parts and vertices read from the rows, not built again.
        Geometry::Line(parts) => {
            let mut want = with_ids.iter().filter_map(|(_, f)| f.line_parts()).flatten();
            parts.iter().all(|p| want.next().is_some_and(|w| w.len() == p.len())) && want.next().is_none()
        }
        Geometry::MultiPoint(points) => with_ids.iter().map(|(_, f)| f.coord_count()).sum::<usize>() == points.len(),
        _ => false,
    };
    let zm = if same_parts {
        rustgis_analysis::topology::joined_part_values(sel.iter().filter_map(|&r| l.dataset.features.row(r)))?
    } else {
        polygon_values
    };
    let merged = match zm {
        Some(zm) => rustgis_data::Shape::try_with_zm(merged, zm)
            .map_err(|_| "not enough memory to merge the selected features")?
            .ok_or("merged heights and measures don't match its vertices")?,
        None => rustgis_data::Shape::flat(merged),
    };
    // The others in one pass over the layer; the changes in reverse row order, as removing each
    // in turn.
    let others: Vec<usize> = sel.iter().skip(1).rev().copied().collect();
    let mut changes: Vec<Change> =
        l.dataset.features.remove_rows(&others).into_iter().map(|before| Change { before: Some(before), row: None }).collect();
    let before = l.dataset.features.row(keep).map(RowRef::to_feature).ok_or("no such row")?;
    // The heights and measures the merged shape hasn't are said as dropped: the removed rows' here,
    // the kept one's by its write.
    let mut drops = rustgis_data::ZmDrops::default();
    let (z, m) = (merged.zm().is_some_and(|zm| zm.z().is_some()), merged.zm().is_some_and(|zm| zm.m().is_some()));
    for had in changes.iter().filter_map(|c| c.before.as_ref().and_then(Feature::zm)) {
        if had.lost_kinds(z, m) {
            drops.add_row();
        }
    }
    l.dataset.features.set_shape(keep, Some(merged), &mut drops);
    changes.push(Change { before: Some(before), row: Some(keep) });
    l.selection = vec![keep];
    l.touch_geometry();
    // Once: what the union's lookup says it couldn't keep covers these rows.
    if !notices.iter().any(|notice| notice.code == rustgis_data::loss::LossCode::DroppedZm) {
        super::edit::say_zm_drops(s, &drops, "Merge");
    }
    for notice in notices {
        s.say(rustgis_data::loss::Note::loss(notice.code, notice.text));
    }
    apply(s, id, changes)?;
    if thin > 0 {
        s.say(rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedGeometry,
            format!("Merge: {thin} polygon(s) of the features are thinner than the grid the shapes were merged on, so they, or part of them, aren't in the merged shape"),
        ));
    }
    Ok(json!({"merged": sel.len()}))
}

fn explode(s: &mut Session, _: &Json) -> CmdResult {
    let id = selection_layer(s)?;
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    let mut drops = rustgis_data::ZmDrops::default();
    let mut changes = Vec::new();
    let mut new_rows = Vec::new();
    let mut sel = l.selection.clone();
    sel.sort_unstable();
    sel.dedup();
    sel.retain(|&r| match l.dataset.features.geometry(r).as_deref() {
        Some(Geometry::MultiPoint(v)) => v.len() > 1,
        Some(Geometry::Line(p)) => p.len() > 1,
        Some(Geometry::Polygon(p)) => p.len() > 1,
        _ => false,
    });
    refuse_losing_stored(l, sel.iter().copied(), "exploding")?;
    // The first part of each feature goes in its row, the rows a piece of storage holds written
    // together (`set_shapes`), so the layer's vertices after each aren't moved along for every
    // feature; the other parts are added after the last row as they come. Only one piece's first
    // parts are held at a time.
    let mut next = 0;
    while let Some(&from) = sel.get(next) {
        let stored = l.dataset.features.rows_stored_with(from);
        let rows = sel.get(next..).unwrap_or_default().iter().take_while(|&&r| r < stored.end).count().max(1);
        let mut firsts = Vec::new();
        for &r in sel.get(next..next + rows).unwrap_or_default() {
            let Some(f) = l.dataset.features.row(r) else { continue };
            // Each part's vertices with their heights and measures (#726).
            let parts = f.shape().map(|shape| GeometryZ::of(&shape).into_parts()).unwrap_or_default();
            let parts = match parts.into_iter().map(shape_of).collect::<Result<Vec<_>, _>>() {
                Ok(parts) => parts,
                Err(e) => {
                    // As written so far when it stops: the features before this one exploded.
                    l.dataset.features.set_shapes(firsts, &mut drops);
                    return Err(e);
                }
            };
            let f = f.to_feature();
            let mut it = parts.into_iter();
            if let Some(first) = it.next() {
                firsts.push((r, Some(first)));
                changes.push(Change { before: Some(f.clone()), row: Some(r) });
            }
            for g in it {
                l.dataset.push_shape(Some(g), f.as_row().values().map(|v| v.to_value()).collect());
                let nr = l.dataset.features.len() - 1;
                new_rows.push(nr);
                changes.push(Change { before: None, row: Some(nr) });
            }
        }
        l.dataset.features.set_shapes(firsts, &mut drops);
        next += rows;
    }
    if changes.is_empty() {
        return Err("no selected feature has several parts".into());
    }
    l.selection.extend(new_rows);
    l.touch_geometry();
    let n = changes.len();
    super::edit::say_zm_drops(s, &drops, "Explode");
    apply(s, id, changes)?;
    Ok(json!({"features": n}))
}

/// Splits the selected lines at the point on them nearest to (lon, lat).
fn split(s: &mut Session, p: &Json) -> CmdResult {
    let at = Coord::new(f(p, "lon").ok_or("lon is required")?, f(p, "lat").ok_or("lat is required")?);
    if !(at.is_finite() && at.y.abs() <= 90.0) {
        return Err("lon and lat are degrees".into());
    }
    let id = selection_layer(s)?;
    if let Some(grid) = s.map().layer(id).and_then(OwnGrid::of) {
        return split_own(s, id, grid, at);
    }
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    // A vertex past ±90° is no place: the search would take it for the pole, so the lines are
    // refused up front, before any is split.
    // The lines are split in longitude/latitude, from the layer's own coordinates, and the pieces
    // written back in them.
    // Only lines are split, so only they are converted: another feature selected with them
    // doesn't refuse the split.
    // A line with a place that can't be given there isn't split; it is counted and said.
    let to = l.dataset.shown_conversion()?;
    let mut beyond_pole = false;
    for r in &l.selection {
        if let Some(g @ Geometry::Line(_)) = l.dataset.features.geometry(*r).as_deref()
            && let Some(lonlat) = rustgis_data::Dataset::converted_to_lonlat(&to, g)
            && let Geometry::Line(parts) = &*lonlat
        {
            beyond_pole |= parts.iter().flatten().any(|c| c.is_finite() && c.y.abs() > 90.0);
        }
    }
    if beyond_pole {
        return Err("a selected line has a latitude past ±90°, which is no place".into());
    }
    let mut drops = rustgis_data::ZmDrops::default();
    let mut cuts = Cuts::default();
    let mut steps = SplitSteps { left: SPLIT_STEPS_TOTAL, floor: f64::INFINITY };
    // Lines the search, past its steps, couldn't search in full where a nearer point might lie:
    // split at the nearest point it found, or left whole when that was an end.
    let (mut rough, mut whole) = (0, 0);
    let mut unmeasured = 0usize;
    let mut unplaced = 0usize;
    for r in split_rows(l) {
        let Some(f) = l.dataset.features.row(r) else { continue };
        let Some(shape) = f.geometry() else { continue };
        let own @ Geometry::Line(_) = &*shape else { continue };
        let Some(lonlat) = rustgis_data::Dataset::converted_to_lonlat(&to, own) else {
            unplaced += 1;
            continue;
        };
        let Geometry::Line(parts) = &*lonlat else { continue };
        steps.floor = f64::INFINITY;
        // The nearest segment of the nearest part, in the analysis plane (Web Mercator within
        // ±85.05°, not clamped beyond it, #1033). Where the point asked or the line reaches beyond
        // 85.05°, where the plane stretches east–west far more than north–south, each segment's
        // nearest point is found, and compared, on the ground.
        let m = lonlat_to_plane(at);
        // A vertex missing a coordinate, or with an infinite one, is no place: it decides nothing.
        let ground = at.y.abs() > MAX_LAT || parts.iter().flatten().any(|c| c.is_finite() && c.y.abs() > MAX_LAT);
        // On the ground, each vertex's distance, measured once (part after part, in one buffer),
        // where the plane has it (a latitude past ±90° at the pole). The line's nearest point is no
        // farther than the nearest end of a segment it can measure (both ends known), so a segment
        // that can't come nearer than that (or than a point already found) isn't searched.
        let mut dists: Vec<f64> = Vec::new();
        if ground {
            dists.try_reserve(parts.iter().map(Vec::len).sum()).map_err(|_| "not enough memory to split the selected lines")?;
            #[expect(
                clippy::disallowed_methods,
                reason = "finds the point of a line nearest the cut, a comparison, not a measurement; polar edits wait on #2032 step C2f-6"
            )]
            dists.extend(
                parts
                    .iter()
                    .flatten()
                    .map(|c| if c.is_finite() { haversine_m(at, Coord::new(c.x, c.y.clamp(-90.0, 90.0))) } else { f64::NAN }),
            );
        }
        let (mut nearest_vertex, mut base) = (f64::INFINITY, 0);
        for p in parts {
            for ends in dists.get(base..base + p.len()).unwrap_or_default().windows(2).filter(|e| e.iter().all(|d| d.is_finite())) {
                nearest_vertex = ends.iter().fold(nearest_vertex, |n, d| n.min(*d));
            }
            base += p.len();
        }
        let (mut best, mut base): (Option<(f64, usize, usize, Coord, f64)>, usize) = (None, 0);
        for (pi, part) in parts.iter().enumerate() {
            let part_dists = dists.get(base..base + part.len()).unwrap_or_default();
            base += part.len();
            for (si, w) in part.windows(2).enumerate() {
                let (Some(a), Some(b2)) = (w.first(), w.get(1)) else { continue };
                // A segment to a vertex that's no place (an infinite coordinate; a missing one
                // measures as NaN below) is passed over, not run to a pole.
                if !(a.is_finite() && b2.is_finite()) {
                    unmeasured += 1;
                    continue;
                }
                let (d, q, t) = if ground {
                    let ends = part_dists.get(si).zip(part_dists.get(si + 1)).map(|(da, db)| (*da, *db));
                    let bound = best.map_or(nearest_vertex, |b| b.0.min(nearest_vertex));
                    let Some(near) = ends.and_then(|ends| nearest_on_ground(at, (*a, *b2), ends, bound, &mut steps)) else { continue };
                    near
                } else {
                    let (a, b2) = (lonlat_to_plane(*a), lonlat_to_plane(*b2));
                    let (dx, dy) = (b2.x - a.x, b2.y - a.y);
                    let len2 = dx * dx + dy * dy;
                    let t = if len2 > 0.0 { (((m.x - a.x) * dx + (m.y - a.y) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
                    let q = Coord::new(a.x + t * dx, a.y + t * dy);
                    ((q.x - m.x).powi(2) + (q.y - m.y).powi(2), plane_to_lonlat(q), t)
                };
                // A segment missing a coordinate (its distance NaN) is passed over.
                if !d.is_finite() {
                    unmeasured += 1;
                } else if best.is_none_or(|b| d < b.0) {
                    best = Some((d, pi, si, q, t));
                }
            }
        }
        let Some((d, pi, si, q, t)) = best else { continue };
        let Some(part) = parts.get(pi) else { continue };
        // A part of a segment the search couldn't look at for want of steps might hold a point
        // nearer than the one found.
        let unsure = d > steps.floor;
        // At a vertex (to within a millimeter), the parts meet there, without it repeated.
        #[expect(
            clippy::disallowed_methods,
            reason = "finds the point of a line nearest the cut, a comparison, not a measurement; polar edits wait on #2032 step C2f-6"
        )]
        let vertex = [si, si + 1].into_iter().find(|i| part.get(*i).is_some_and(|v| rustgis_geom::haversine_m(*v, q) < 0.001));
        let q = vertex.and_then(|i| part.get(i)).copied().unwrap_or(q);
        // At (or within a centimetre of) the line's ends isn't a split.
        #[expect(
            clippy::disallowed_methods,
            reason = "finds the point of a line nearest the cut, a comparison, not a measurement; polar edits wait on #2032 step C2f-6"
        )]
        let near = |a: Option<&Coord>| a.is_some_and(|a| rustgis_geom::haversine_m(*a, q) < 0.01);
        if near(part.first()) || near(part.last()) {
            whole += usize::from(unsure);
            continue;
        }
        // Each vertex with its height and measure, so the pieces take them along (#726). (Were the
        // line not converted vertex for vertex, it is cut in x and y, and the write says so.)
        // Pass the search parameter `t` from the analysis plane so interpolation matches where the
        // cut was placed on the edge rather than recomputing the ratio in degrees.
        let line = f.shape().and_then(|shape| GeometryZ::of(&shape).placed(&lonlat));
        let line = line.unwrap_or_else(|| GeometryZ::of(&rustgis_data::Shape::flat(lonlat.clone().into_owned())));
        let Some((a, b, given)) = line.cut_line(rustgis_data::VertexId::new(pi, 0, si), q, Some(t), vertex) else { continue };
        // The line's places stay as stored in both pieces; only the place it is split at is new.
        let mut held = rustgis_data::HeldPlaces::default();
        l.dataset.hold_places(own, None, &mut held);
        let own = |piece: GeometryZ| -> Result<rustgis_data::Shape, String> {
            let own = l.dataset.edit_from_lonlat(piece.geometry(), &held)?;
            piece.placed(&own).map_or_else(|| Ok(rustgis_data::Shape::flat(own)), shape_of)
        };
        cuts.add(r, own(a)?, own(b)?, given);
        rough += usize::from(unsure);
    }
    let unsearched =
        |n: usize| format!("{n} line(s) near a pole couldn't be searched in full within one split's limit of a million distances");
    let unplaced_lines = (unplaced > 0).then(|| unplaced_said(&[(l.name.clone(), unplaced)]));
    if cuts.pieces.is_empty() {
        if let Some(said) = unplaced_lines {
            return Err(format!("{said}, so they can't be split; no other selected line was split away from its ends"));
        }
        if unmeasured > 0 {
            return Err(format!(
                "no line could be split away from its ends; {unmeasured} segment(s) could not be measured because of invalid coordinates"
            ));
        }
        if whole > 0 {
            return Err(format!("{}: the nearest point found was at an end; select fewer lines, or simplify them", unsearched(whole)));
        }
        return Err("select a line to split (away from its ends)".into());
    }
    let changes = cuts.write(l, &mut drops)?;
    super::edit::say_zm_drops(s, &drops, "Split");
    cuts.say(s);
    apply(s, id, changes)?;
    if let Some(said) = unplaced_lines {
        s.warn(format!("{said}, so they weren't split"));
    }
    if unmeasured > 0 {
        s.warn(format!("{unmeasured} segment(s) of the selected lines could not be measured because of invalid coordinates; the split search skipped them, so the point found may not be the nearest"));
    }
    if rough > 0 {
        s.warn(format!("{}: each was split at the nearest point found, which may not be the nearest", unsearched(rough)));
    }
    if whole > 0 {
        s.warn(format!("{} and were left whole: the nearest point found was at an end", unsearched(whole)));
    }
    Ok(json!({"split": true}))
}

/// The rows a split looks at, each once.
fn split_rows(l: &rustgis_map::Layer) -> Vec<usize> {
    let mut rows = l.selection.clone();
    rows.sort_unstable();
    rows.dedup();
    rows
}

/// The lines a split cuts, all worked out before the first is written, so an error on the way leaves
/// none cut; and how many got a vertex whose height or measure was worked out, or that has none.
#[derive(Default)]
struct Cuts {
    /// Each line's row and its two pieces.
    pieces: Vec<(usize, rustgis_data::Shape, rustgis_data::Shape)>,
    interpolated: usize,
    missing: usize,
}

const CUT_INTERPOLATED: &str =
    "Split: {n} line(s) were cut between two vertices, where the Z or M value (height or measure) was interpolated between theirs";
const CUT_MISSING: &str =
    "Split: {n} line(s) have no Z or M value (height or measure) where they were cut, as a vertex beside the cut has none";

impl Cuts {
    fn add(&mut self, row: usize, a: rustgis_data::Shape, b: rustgis_data::Shape, given: rustgis_data::Inserted) {
        self.pieces.push((row, a, b));
        self.interpolated += usize::from(given.interpolated);
        self.missing += usize::from(given.missing);
    }

    /// Writes the first piece of each line in its row, and the second as a row after the others with
    /// the same values, or refuses before the first ([`refuse_losing_stored`]).
    fn write(&mut self, l: &mut rustgis_map::Layer, drops: &mut rustgis_data::ZmDrops) -> Result<Vec<Change>, String> {
        refuse_losing_stored(l, self.pieces.iter().map(|piece| piece.0), "splitting")?;
        let mut changes = Vec::new();
        // The first pieces written together once the rows are taken (`set_shapes`), so the layer's
        // vertices after each line aren't moved along for every line cut.
        let mut firsts = Vec::with_capacity(self.pieces.len());
        for (r, a, b) in std::mem::take(&mut self.pieces) {
            let Some(before) = l.dataset.features.row(r).map(RowRef::to_feature) else { continue };
            let attrs = before.as_row().values().map(|v| v.to_value()).collect();
            firsts.push((r, Some(a)));
            l.dataset.push_shape(Some(b), attrs);
            changes.push(Change { before: Some(before), row: Some(r) });
            changes.push(Change { before: None, row: Some(l.dataset.features.len() - 1) });
        }
        l.dataset.features.set_shapes(firsts, drops);
        l.touch_geometry();
        Ok(changes)
    }

    /// Says both counts in one notice, which the edit's rollback takes back with it.
    fn say(&self, s: &mut Session) {
        use crate::notice_text::NoticeText;
        let counted = |text: &'static str, n: usize| NoticeText::format(text, [("n", n.to_string().into())]);
        let text = match (self.interpolated, self.missing) {
            (0, 0) => return,
            (n, 0) => counted(CUT_INTERPOLATED, n),
            (0, n) => counted(CUT_MISSING, n),
            (n, without) => NoticeText::format(
                "{interpolated}. {missing}",
                [("interpolated", counted(CUT_INTERPOLATED, n)), ("missing", counted(CUT_MISSING, without))],
            ),
        };
        s.notify_loss(rustgis_data::loss::LossCode::ApproximatedZm, text);
    }
}

/// [`split`] of the selected lines of layer `id`, held in `grid`'s projected system, in its own
/// coordinates (#2032 C2f-7): at the point nearest `at` (longitude/latitude) on its segments as
/// they run straight there, measured flat in its grid. Every place of the line stays as stored;
/// only the point it is split at is new.
fn split_own(s: &mut Session, id: u32, grid: OwnGrid, at: Coord) -> CmdResult {
    // Converted as the layer is drawn; the split point is projected onto a segment anyway, so
    // stored places aren't looked up for it.
    let to_own = s.map().layer(id).ok_or("no such layer")?.dataset.shown_from_lonlat()?;
    let at = to_own.point(at).ok_or("the point to split at is no place in the layer's coordinate system")?;
    // A millimetre and a centimetre of the grid, in its units.
    let (mm, cm) = (0.001 / grid.unit_m, 0.01 / grid.unit_m);
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    let mut drops = rustgis_data::ZmDrops::default();
    let mut cuts = Cuts::default();
    let mut unmeasured = 0usize;
    for r in split_rows(l) {
        let Some(shape) = l.dataset.features.geometry(r) else { continue };
        let Geometry::Line(parts) = &*shape else { continue };
        let parts = parts.clone();
        let mut best: Option<(f64, usize, usize, Coord, f64)> = None;
        for (pi, part) in parts.iter().enumerate() {
            for (si, w) in part.windows(2).enumerate() {
                let (a, b) = (w[0], w[1]);
                if !(a.is_finite() && b.is_finite()) {
                    unmeasured += 1;
                    continue;
                }
                let (dx, dy) = (b.x - a.x, b.y - a.y);
                let len2 = dx * dx + dy * dy;
                let t = if len2 > 0.0 { (((at.x - a.x) * dx + (at.y - a.y) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
                let q = Coord::new(a.x + t * dx, a.y + t * dy);
                let d = (q.x - at.x).hypot(q.y - at.y);
                // A segment too long to measure (its distance not a number) is passed over.
                if !d.is_finite() {
                    unmeasured += 1;
                } else if best.is_none_or(|b| d < b.0) {
                    best = Some((d, pi, si, q, t));
                }
            }
        }
        let Some((_, pi, si, q, t)) = best else { continue };
        let Some(part) = parts.get(pi) else { continue };
        let apart = |a: &Coord, b: Coord| (a.x - b.x).hypot(a.y - b.y);
        // At a vertex (to within a millimetre), the parts meet there, without it repeated.
        let vertex = [si, si + 1].into_iter().find(|i| part.get(*i).is_some_and(|v| apart(v, q) < mm));
        let q = vertex.and_then(|i| part.get(i)).copied().unwrap_or(q);
        // At (or within a centimetre of) the line's ends isn't a split.
        let near = |a: Option<&Coord>| a.is_some_and(|a| apart(a, q) < cm);
        if near(part.first()) || near(part.last()) {
            continue;
        }
        let Some(f) = l.dataset.features.row(r) else { continue };
        // Each vertex with its height and measure, so the pieces take them along (#726).
        let Some(shape) = f.shape() else { continue };
        let cut = GeometryZ::of(&shape).cut_line(rustgis_data::VertexId::new(pi, 0, si), q, Some(t), vertex);
        let Some((a, b, given)) = cut else { continue };
        cuts.add(r, shape_of(a)?, shape_of(b)?, given);
    }
    if cuts.pieces.is_empty() {
        if unmeasured > 0 {
            return Err(format!(
                "no line could be split away from its ends; {unmeasured} segment(s) could not be measured because of invalid coordinates"
            ));
        }
        return Err("select a line to split (away from its ends)".into());
    }
    let changes = cuts.write(l, &mut drops)?;
    super::edit::say_zm_drops(s, &drops, "Split");
    cuts.say(s);
    apply(s, id, changes)?;
    if unmeasured > 0 {
        s.warn(format!("{unmeasured} segment(s) of the selected lines could not be measured because of invalid coordinates; the split search skipped them, so the point found may not be the nearest"));
    }
    Ok(json!({"split": true}))
}

/// How many ground distances one split may work out along segments (a million, as its notices
/// say); past them, a segment counts as near as the nearest point found on it so far, its nearer
/// end at first.
const SPLIT_STEPS_TOTAL: usize = 1_000_000;

/// The ground distances a split may still work out ([`SPLIT_STEPS_TOTAL`] at first), and, for the
/// line being searched, the least distance a part of a segment it couldn't search for want of them
/// might lie at.
struct SplitSteps {
    left: usize,
    floor: f64,
}

/// The ground distance (meters) from `at` to the segment a–b, straight in the analysis plane, and
/// the point on it that distance away, or None when no point on it can be nearer than `bound` or
/// an end is missing a coordinate; `da` and `db` are its ends' distances. The segment is sampled
/// evenly in the plane, once for each 22.5° of longitude or latitude it spans (eight times at
/// least), without skipping turns; each sample no farther than its neighbors marks a basin (one each time
/// the segment passes `at`, as one going around a pole does), refined by golden-section search to
/// a millimeter, nearest first, while it could hold a point nearer than the nearest found, or than
/// `bound`. Each distance takes one of the command's `steps`; once they're spent, the nearest
/// found (the nearer end, at first) stands, and `steps` notes how near the rest might be.
#[expect(
    clippy::disallowed_methods,
    reason = "finds the point of a line nearest the cut, a comparison, not a measurement; polar edits wait on #2032 step C2f-6"
)]
fn nearest_on_ground(
    at: Coord,
    (a, b): (Coord, Coord),
    (da, db): (f64, f64),
    bound: f64,
    steps: &mut SplitSteps,
) -> Option<(f64, Coord, f64)> {
    const STEP_DEG: f64 = 22.5;
    const PIECES_MIN: usize = 8;
    const GOLDEN_STEPS: usize = 60;
    if !(da.is_finite() && db.is_finite()) {
        return None;
    }
    let (pa, pb) = (lonlat_to_plane(a), lonlat_to_plane(b));
    let point = |t: f64| plane_to_lonlat(Coord::new(pa.x + t * (pb.x - pa.x), pa.y + t * (pb.y - pa.y)));
    // A stretch of the plane covers at most cos φ as much ground, φ its latitude nearest the
    // equator, and no more than 85.05° from it (beyond, the plane is stretched north–south as much
    // as there, and east–west more), on a sphere smaller than Web Mercator's. By the triangle
    // inequality, no point of the segment is nearer than half its ends' distances less its length.
    let lat = if a.y * b.y <= 0.0 { 0.0 } else { a.y.abs().min(b.y.abs()).min(MAX_LAT) };
    let length = lat.to_radians().cos() * (pb.x - pa.x).hypot(pb.y - pa.y);
    if (da + db - length) / 2.0 > bound {
        return None;
    }
    let mut best = if db < da { (db, b, 1.0) } else { (da, a, 0.0) };
    let span = (b.x - a.x).abs().max((b.y - a.y).abs()) / STEP_DEG;
    let pieces = if span > PIECES_MIN as f64 { span.ceil() as usize } else { PIECES_MIN };
    if pieces > steps.left {
        steps.floor = steps.floor.min((da + db - length) / 2.0);
        return Some(best);
    }
    steps.left -= pieces;
    let samples: Vec<f64> = (0..=pieces)
        .map(|i| match i {
            0 => da,
            i if i == pieces => db,
            i => haversine_m(at, point(i as f64 / pieces as f64)),
        })
        .collect();
    // A basin's least distance is no less than its sample's less two samples' spacing of ground.
    let spacing = length / pieces as f64;
    let mut basins: Vec<(f64, usize)> = samples
        .iter()
        .enumerate()
        .filter(|&(i, d)| {
            let (before, after) = (i.checked_sub(1).and_then(|j| samples.get(j)), samples.get(i + 1));
            before.is_none_or(|n| d <= n) && after.is_none_or(|n| d <= n) && !(before == Some(d) && after == Some(d))
        })
        .map(|(i, d)| (*d, i))
        .collect();
    basins.sort_by(|x, y| x.0.total_cmp(&y.0));
    let golden = (5f64.sqrt() - 1.0) / 2.0;
    let dist = |t: f64| haversine_m(at, point(t));
    for (d, i) in basins {
        let t = i as f64 / pieces as f64;
        if d < best.0 {
            best = (d, point(t), t);
        }
        if d - 2.0 * spacing >= best.0.min(bound) {
            break;
        }
        if GOLDEN_STEPS + 3 > steps.left {
            // This basin and the farther ones left unsearched.
            steps.floor = steps.floor.min(d - 2.0 * spacing);
            break;
        }
        let (mut lo, mut hi) = ((t - 1.0 / pieces as f64).max(0.0), (t + 1.0 / pieces as f64).min(1.0));
        let (mut c, mut e) = (hi - golden * (hi - lo), lo + golden * (hi - lo));
        let (mut dc, mut de) = (dist(c), dist(e));
        let mut spent = 3;
        for _ in 0..GOLDEN_STEPS {
            if (hi - lo) * length < 1e-3 {
                break;
            }
            spent += 1;
            if dc < de {
                (hi, e, de) = (e, c, dc);
                c = hi - golden * (hi - lo);
                dc = dist(c);
            } else {
                (lo, c, dc) = (c, e, de);
                e = lo + golden * (hi - lo);
                de = dist(e);
            }
        }
        steps.left -= spent;
        let mid = (lo + hi) / 2.0;
        let q = point(mid);
        let d = haversine_m(at, q);
        if d < best.0 {
            best = (d, q, mid);
        }
    }
    Some(best)
}

/// Draws a line (or a closed polygon) from a start point by distances and bearings, corrected by
/// ground to grid when it's on.
fn traverse(s: &mut Session, p: &Json) -> CmdResult {
    let (id, g) = traverse_geometry(s, p)?;
    super::edit::add_feature_own(s, id, &json!({"layer":id}), g)
}

/// Constructs the stored traverse without changing the layer.
pub(super) fn traverse_geometry(s: &Session, p: &Json) -> Result<(u32, Geometry), String> {
    let start = p
        .get("start")
        .and_then(Json::as_array)
        .and_then(|a| Some(Coord::new(a.first()?.as_f64()?, a.get(1)?.as_f64()?)))
        .ok_or("start is [lon, lat]")?;
    if !start.is_finite() || start.y.abs() > 85.0 {
        return Err("start is [lon, lat]".into());
    }
    let legs = p.get("legs").and_then(Json::as_array).ok_or("legs is required")?;
    if legs.is_empty() || legs.len() > 10_000 {
        return Err("give 1 to 10,000 legs".into());
    }
    let unit = distance_unit_metres(p)?;
    let g2g = s.map().editing.settings.ground_to_grid;
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    let gt = l.geometry_type();
    // A layer held in a projected system is drawn on its own grid (#2032 C2f-6): the start in its
    // coordinates, each leg flat in its unit from its grid north.
    let grid = OwnGrid::of(l);
    // The start converted, or a stored place that reads exactly as it (a traverse begun at a
    // corner), as an added feature keeps it.
    let start_own = match grid {
        Some(_) => Some(match held_places(s, id, &[], &[&Geometry::Point(start)]).get(start) {
            Some(stored) => stored,
            None => rustgis_data::raster::Crs::LonLat
                .to(l.dataset.coord_crs())?
                .point(start)
                .ok_or_else(|| format!("the start can't be given in the system that '{}' is held in", l.name))?,
        }),
        None => None,
    };
    let mut pts = vec![start_own.unwrap_or(start)];
    for leg in legs {
        let d = leg
            .get("distance")
            .and_then(Json::as_f64)
            .map(|d| d * unit)
            .filter(|d| d.is_finite() && *d >= 0.0 && *d < 2e7)
            .ok_or("each leg has a finite, non-negative distance in the command's units (limit: less than 20,000 km)")?;
        let brg = leg.get("bearing").and_then(Json::as_f64).filter(|b| b.is_finite()).ok_or("each leg has a bearing in degrees")?;
        let (mut dx, mut dy) = (d * brg.to_radians().sin(), d * brg.to_radians().cos());
        if let Some((k, rot)) = g2g {
            (dx, dy) = ground_to_grid(dx, dy, k, rot);
        }
        let last = pts.last().copied().unwrap_or(start);
        pts.push(match grid {
            Some(grid) => {
                let d = grid.step(dx, dy);
                Coord::new(last.x + d.x, last.y + d.y)
            }
            None => shift(last, dx, dy),
        });
    }
    let g = match gt {
        GeometryType::Polygon => {
            pts.push(start_own.unwrap_or(start));
            Geometry::Polygon(vec![vec![pts]])
        }
        GeometryType::Polyline => Geometry::Line(vec![pts]),
        _ => return Err("traverses go into a line or polygon layer".into()),
    };
    let g = if start_own.is_some() { g } else { super::edit::stored_geometry(s, id, g)? };
    if !g.is_finite() {
        return Err("the traverse reaches a place that has no finite coordinates".into());
    }
    Ok((id, g))
}

/// The field design names `name` ([`super::edit::kept_field`]): design reads its field by name,
/// the first so named ignoring case, so a name with case twins is refused. Every design command
/// finds its fields through this (#1955).
fn design_field(ds: &rustgis_data::Dataset, name: &str, what: &'static str) -> Result<usize, String> {
    super::edit::kept_field(ds, name, what)?
        .ok_or_else(|| rustgis_data::error::ErrorCode::FieldNotFound.message(format!("no field named '{name}'")))
}

fn domain(s: &mut Session, p: &Json) -> CmdResult {
    let id = s.layer_id(p)?;
    let field = ps(p, "field").ok_or("field is required")?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    if b(p, "clear").unwrap_or(false) {
        // Clearing takes off whatever domain the name reads, twins or not.
        let fi = l
            .dataset
            .field_index(field)
            .ok_or_else(|| rustgis_data::error::ErrorCode::FieldNotFound.message(format!("no field named '{field}'")))?;
        let fname = l.dataset.fields.get(fi).map(|f| f.name.clone()).ok_or("no field")?;
        let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
        l.design.domains.retain(|d| !d.field.eq_ignore_ascii_case(&fname));
        return Ok(Json::Null);
    }
    let fi = design_field(&l.dataset, field, "a domain")?;
    let (fname, ty) = l.dataset.fields.get(fi).map(|f| (f.name.clone(), f.ty)).ok_or("no field")?;
    // A domain is one or the other: a range beside coded values would be left out (#5851).
    let given = |k: &str| p.get(k).is_some_and(|v| !v.is_null());
    if given("coded") && !p.get("coded").is_some_and(Json::is_array) {
        return Err("coded is a list of [code, description] pairs".into());
    }
    if given("coded") && (given("min") || given("max")) {
        return Err("give coded values, or min and max, not both".into());
    }
    let kind = if let Some(codes) = p.get("coded").and_then(Json::as_array) {
        // A code its field can't hold as given is refused, not cut to another or left out.
        // Nor is a list too long, an entry that isn't a pair, or a code that asks for null.
        super::at_most("coded", "a coded domain", codes, 10_000)?;
        let mut pairs: Vec<(Value, String)> = Vec::new();
        for c in codes {
            let given = c
                .as_array()
                .filter(|a| (1..=2).contains(&a.len()))
                .and_then(|a| a.first())
                .ok_or("coded is a list of [code, description] pairs")?;
            let code = super::edit::held_default(&fname, &Value::from_json(given), ty)?;
            if code.is_null() {
                return Err(format!("coded: a code for '{fname}' can't be empty or null"));
            }
            // No description (or null) is the code's own text; one of another kind is refused.
            let desc = match c.get(1) {
                None | Some(Json::Null) => code.to_string(),
                Some(d) => d.as_str().map(String::from).ok_or("coded: a description is text")?,
            };
            pairs.push((code, desc));
        }
        if pairs.is_empty() {
            return Err("coded is a list of [code, description] pairs".into());
        }
        DomainKind::Coded(pairs)
    } else {
        let (min, max) = (f(p, "min").ok_or("give coded values, or min and max")?, f(p, "max").ok_or("max is required")?);
        if !ty.is_numeric() {
            return Err(format!("{fname} isn't numeric, so it takes coded values"));
        }
        if min > max {
            return Err("min is above max".into());
        }
        DomainKind::Range { min, max }
    };
    let d = Domain { field: fname.clone(), kind };
    // Existing values must already fit.
    let bad = (0..l.dataset.features.len()).filter(|r| !d.allows(l.dataset.value(*r, fi))).count();
    if bad > 0 && !b(p, "force").unwrap_or(false) {
        return Err(format!("{bad} existing values don't fit the domain (pass force to set it anyway)"));
    }
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    l.design.domains.retain(|x| !x.field.eq_ignore_ascii_case(&fname));
    l.design.domains.push(d);
    // The values checked are the features read for the view of a layer read in place.
    super::select::say_streamed_checked(s, id, super::select::Checked::Domain);
    Ok(json!({"field": fname, "outside": bad}))
}

fn subtypes(s: &mut Session, p: &Json) -> CmdResult {
    let id = s.layer_id(p)?;
    if b(p, "clear").unwrap_or(false) {
        let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
        l.design.subtypes = None;
        return Ok(Json::Null);
    }
    let field = ps(p, "field").ok_or("field is required")?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    let fi = design_field(&l.dataset, field, "subtypes")?;
    let f = l.dataset.fields.get(fi).ok_or("no field")?;
    if f.ty != FieldType::Integer {
        return Err(format!("{} must be an integer field to hold subtype codes", f.name));
    }
    let fname = f.name.clone();
    let list = p.get("subtypes").and_then(Json::as_array).ok_or("subtypes is required")?;
    let mut subs = Vec::new();
    super::at_most("subtypes", "a field", list, 1000)?;
    for v in list {
        let code = v.get("code").and_then(Json::as_i64).ok_or("each subtype has an integer code")?;
        let name = super::within("name", "a subtype's name", v.get("name").and_then(Json::as_str).ok_or("each subtype has a name")?, 200)?;
        let mut defaults: Vec<(String, Value)> = v
            .get("defaults")
            .and_then(Json::as_object)
            .map(|o| o.iter().map(|(k, v)| (k.clone(), Value::from_json(v))).collect())
            .unwrap_or_default();
        for (field, value) in &mut defaults {
            // (A default for a field the layer doesn't have is kept, as before.)
            if let Some(ty) =
                super::edit::kept_field(&l.dataset, field, "a subtype default")?.and_then(|i| l.dataset.fields.get(i)).map(|f| f.ty)
            {
                *value = super::edit::held_default(field, value, ty)?;
            }
        }
        if subs.iter().any(|x: &Subtype| x.code == code) {
            return Err(format!("subtype code {code} is used twice"));
        }
        subs.push(Subtype { code, name, defaults });
    }
    if subs.is_empty() {
        return Err("give at least one subtype".into());
    }
    let symbolize = b(p, "symbolize").unwrap_or(true);
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    // Unique values by subtype code.
    let mut past = PastClasses::default();
    let mut no_fill_dropped = None;
    if symbolize {
        let base = l.renderer.base_symbol();
        // The classes come from every feature, so a definition query doesn't drop any; the
        // features past them are counted among those it lets through, which are drawn.
        let (mut r, rest) = rustgis_map::Renderer::unique_counted(&l.dataset, &[], &fname, rustgis_map::Ramp::default(), base)?;
        if l.no_fill == Some(rustgis_map::NoFill::Symbols) {
            r.map_symbols(super::layer::show_fill);
        }
        let rows = l.visible_rows();
        past = PastClasses { features: drawn_past(&l.dataset, &r, &fname, &rows), ..rest };
        l.renderer = r;
        // The new classes' fills are drawn, as with a new symbology (#1301).
        no_fill_dropped = super::layer::end_no_fill_for_new_renderer(l);
    }
    let n = subs.len();
    let name = l.name.clone();
    l.design.subtypes = Some(Subtypes { field: fname.clone(), subtypes: subs });
    super::layer::notify_no_fill_dropped(s, no_fill_dropped);
    if past.features > 0 {
        let (max, order) = (rustgis_map::symbology::MAX_UNIQUE, if past.by_number { "by number" } else { "in text order" });
        s.notify(
            format!(
                "{name}: {} features whose value is past the first {max} values of {fname} ({order}) are drawn as <all other values>",
                past.features
            ),
            false,
        );
    }
    Ok(json!({"subtypes": n}))
}

/// How many features `rows` keeps, with a geometry, have a value of `field` that is none of the
/// Unique Values `renderer`'s classes: those drawn as `<all other values>`.
fn drawn_past(ds: &rustgis_data::Dataset, renderer: &rustgis_map::Renderer, field: &str, rows: &[bool]) -> usize {
    let (rustgis_map::Renderer::Unique { classes, .. }, Some(fi)) = (renderer, ds.field_index(field)) else { return 0 };
    let classes: std::collections::HashSet<&str> = classes.iter().map(|(k, _)| k.as_str()).collect();
    ds.features
        .rows()
        .enumerate()
        .filter(|(r, f)| rows.get(*r).copied().unwrap_or(true) && f.has_geometry())
        // (Each value's text as `Dataset::unique_values` writes it, a missing one empty.)
        .filter(|(_, f)| !classes.contains(f.values().nth(fi).map(|v| v.to_string()).unwrap_or_default().as_str()))
        .count()
}

fn attribute_rule(s: &mut Session, p: &Json) -> CmdResult {
    let id = s.layer_id(p)?;
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or("name is required")?.to_string();
    if b(p, "remove").unwrap_or(false) {
        let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
        let before = l.design.rules.len();
        l.design.rules.retain(|r| !r.name.eq_ignore_ascii_case(&name));
        return if l.design.rules.len() == before { Err(format!("no rule '{name}'")) } else { Ok(Json::Null) };
    }
    let kind = match ps(p, "kind").ok_or("kind is required")? {
        "calculation" => RuleKind::Calculation,
        "constraint" => RuleKind::Constraint,
        k => return Err(format!("unknown rule kind '{k}'")),
    };
    let expression = ps(p, "expression").map(str::trim).filter(|e| !e.is_empty()).ok_or("expression is required")?.to_string();
    let l = s.map().layer(id).ok_or("no such layer")?;
    let field = match kind {
        RuleKind::Calculation => {
            let fl = ps(p, "field").ok_or("a calculation rule sets a field")?;
            let fi = design_field(&l.dataset, fl, "a calculation rule")?;
            super::edit::Calculation::parse(&expression, &l.dataset)?;
            l.dataset.fields.get(fi).map(|f| f.name.clone()).ok_or("no field")?
        }
        RuleKind::Constraint => {
            rustgis_data::query::parse_with_diagnostics(&expression, &l.dataset)?;
            String::new()
        }
    };
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    l.design.rules.retain(|r| !r.name.eq_ignore_ascii_case(&name));
    l.design.rules.push(AttributeRule { name: name.clone(), kind, field, expression });
    Ok(json!({"rule": name}))
}

fn contingent(s: &mut Session, p: &Json) -> CmdResult {
    let id = s.layer_id(p)?;
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or("name is required")?.to_string();
    if b(p, "remove").unwrap_or(false) {
        let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
        l.design.contingent.retain(|c| !c.name.eq_ignore_ascii_case(&name));
        return Ok(Json::Null);
    }
    let l = s.map().layer(id).ok_or("no such layer")?;
    let fields: Vec<(String, FieldType)> = p
        .get("fields")
        .and_then(Json::as_array)
        .ok_or("fields is required")?
        .iter()
        .map(|v| {
            let n = v.as_str().ok_or("fields are names")?;
            let fi = design_field(&l.dataset, n, "contingent values")?;
            l.dataset.fields.get(fi).map(|f| (f.name.clone(), f.ty)).ok_or_else(|| "no field".to_string())
        })
        .collect::<Result<_, String>>()?;
    if fields.len() < 2 {
        return Err("contingent values relate two or more fields".into());
    }
    let combos = p.get("combos").and_then(Json::as_array).ok_or("combos is required")?;
    // Refused rather than cut: a set missing combinations would reject valid edits.
    if combos.len() > MAX_COMBOS {
        return Err(format!(
            "contingent values hold at most {MAX_COMBOS} combinations, not {}; splitting them into sets isn't the same, as an edit must satisfy every set, but a rule a condition can state (such as a range of values) can be a constraint attribute rule (data.attributeRule)",
            combos.len()
        ));
    }
    let combos: Vec<Vec<Value>> = combos
        .iter()
        .map(|c| {
            let vals = c.as_array().filter(|a| a.len() == fields.len()).ok_or("each combination has one value per field")?;
            // A value its field can't hold as given is refused, not cut to another.
            vals.iter().zip(&fields).map(|(v, (name, ty))| super::edit::held_default(name, &Value::from_json(v), *ty)).collect()
        })
        .collect::<Result<_, String>>()?;
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    l.design.contingent.retain(|c| !c.name.eq_ignore_ascii_case(&name));
    l.design.contingent.push(ContingentSet { name: name.clone(), fields: fields.into_iter().map(|f| f.0).collect(), combos });
    Ok(json!({"name": name}))
}

/// Puts a layer back as it was at a time, by undoing later archived edits (newest first).
fn archive_restore(s: &mut Session, p: &Json) -> CmdResult {
    let t = f(p, "time").ok_or("time is required")?;
    let id = s.layer_id(p)?;
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    // The edits after `t`, newest first (only their earlier states are copied).
    let undo: Vec<(u64, Option<Feature>)> = {
        let archive = l.design.archive.as_ref().ok_or("archiving is off for this layer")?;
        // A full archive has dropped its oldest edits: it can't go back past them.
        if archive.len() >= MAX_ARCHIVE
            && let Some(first) = archive.first()
            && t < first.time
        {
            return Err("the archive keeps the most recent edits only, and doesn't reach back that far".into());
        }
        archive.iter().rev().take_while(|e| e.time > t).map(|e| (e.id, e.before.clone())).collect()
    };
    let mut touched: Vec<(u64, Option<Feature>)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    // Judged with the joined fields there: a display expression may read one beside the area.
    let display_area = has_area_display(l);
    // The archive holds the layer's own values (#4161): the joins are worked out again after.
    l.detach_joins();
    // Rows by feature id, kept up to date as features come back or go.
    let mut index: std::collections::HashMap<u64, usize> = l.dataset.features.rows().enumerate().map(|(i, f)| (f.id(), i)).collect();
    for (fid, before) in &undo {
        let pos = index.get(fid).copied();
        let now = pos.and_then(|i| l.dataset.features.row(i)).map(RowRef::to_feature);
        if seen.insert(*fid) {
            touched.push((*fid, now));
        }
        match (before, pos) {
            (Some(b), Some(i)) => {
                // `i` comes from `index`, a row the layer has, so the row is always replaced.
                let _ = l.dataset.features.replace_row(i, b.clone());
            }
            // A deleted feature comes back at the end of the table (its old row isn't kept).
            (Some(b), None) => {
                index.insert(*fid, l.dataset.features.len());
                l.dataset.features.push_row(b.clone());
            }
            (None, Some(i)) => {
                l.dataset.features.remove_row(i);
                index.remove(fid);
                // Rows after it move up one.
                for v in index.values_mut() {
                    if *v > i {
                        *v -= 1;
                    }
                }
            }
            (None, None) => {}
        }
    }
    if (display_area
        || l.design.rules.iter().any(|rule| {
            rule.kind == RuleKind::Constraint
                && rustgis_data::query::parse_fields(&rule.expression, &l.dataset).is_ok_and(|expr| rustgis_data::query::uses_area(&expr))
        }))
        && let Some(message) =
            l.dataset.ambiguous_area_message(touched.iter().filter_map(|(fid, _)| l.dataset.features.geometry(*index.get(fid)?)))
    {
        return Err(format!("{}: {message}", l.dataset.name));
    }
    // The restore is itself archived and counted, so it can be restored past too.
    let time = now();
    let mut counts = EditCounts::default();
    let mut entries = Vec::new();
    for (fid, before) in touched {
        let after = index.get(&fid).and_then(|i| l.dataset.features.row(*i)).map(RowRef::to_feature);
        match (&before, &after) {
            (None, Some(_)) => counts.added += 1,
            (Some(_), None) => counts.deleted += 1,
            (Some(a), Some(b)) if a == b => continue,
            _ => counts.modified += 1,
        }
        entries.push(rustgis_map::design::ArchiveEntry { time, id: fid, before, after });
    }
    if let Some(archive) = &mut l.design.archive {
        archive.extend(entries);
    }
    l.selection.clear();
    l.touch_geometry();
    let e = s.edit_counts.entry(id).or_default();
    e.added += counts.added;
    e.modified += counts.modified;
    e.deleted += counts.deleted;
    s.topology_errors.clear();
    s.archive_restores = s.archive_restores.wrapping_add(1);
    Ok(json!({"undone": undo.len()}))
}

fn relate(s: &mut Session, p: &Json) -> CmdResult {
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or("name is required")?.to_string();
    if b(p, "remove").unwrap_or(false) {
        let rels = &mut s.map_mut().editing.relationships;
        let before = rels.len();
        rels.retain(|r| !r.name.eq_ignore_ascii_case(&name));
        return if rels.len() == before { Err(format!("no relationship '{name}'")) } else { Ok(Json::Null) };
    }
    let field_of = |layer: &str, key: &str| -> Result<(String, String), String> {
        let l = s.map().layer_by_name(layer).filter(|l| !l.is_raster()).ok_or_else(|| format!("no layer '{layer}'"))?;
        let fi = super::edit::kept_field(&l.dataset, key, "a relationship")?.ok_or_else(|| format!("{layer} has no field '{key}'"))?;
        let f = l.dataset.fields.get(fi).ok_or_else(|| format!("{layer} has no field '{key}'"))?;
        Ok((l.name.clone(), f.name.clone()))
    };
    let [origin_name, destination_name] = relationship_names(p)?;
    let (origin, origin_key) = field_of(origin_name, ps(p, "originKey").ok_or("originKey is required")?)?;
    let (destination, destination_key) = field_of(destination_name, ps(p, "destinationKey").ok_or("destinationKey is required")?)?;
    let rels = &mut s.map_mut().editing.relationships;
    rels.retain(|r| !r.name.eq_ignore_ascii_case(&name));
    rels.push(Relationship { name: name.clone(), origin, origin_key, destination, destination_key });
    Ok(json!({"relationship": name}))
}

/// The rows related to the selection through relationships (both ways), selecting them.
fn related(s: &mut Session, p: &Json) -> CmdResult {
    let rels = related_relationships(s, p)?;
    if rels.is_empty() {
        return Err("the map has no relationships".into());
    }
    let map = s.map();
    let mut found: Vec<(u32, Vec<usize>)> = Vec::new();
    for r in &rels {
        for (from, fk, to, tk) in
            [(&r.origin, &r.origin_key, &r.destination, &r.destination_key), (&r.destination, &r.destination_key, &r.origin, &r.origin_key)]
        {
            let (Some(a), Some(bl)) = (map.layer_by_name(from), map.layer_by_name(to)) else { continue };
            let (Some(ai), Some(bi)) = (a.dataset.field_index(fk), bl.dataset.field_index(tk)) else { continue };
            let keys: std::collections::HashSet<String> =
                a.selection.iter().map(|r| a.dataset.value(*r, ai)).filter(|v| !v.is_null()).map(|v| v.to_string()).collect();
            if keys.is_empty() {
                continue;
            }
            let rows: Vec<usize> =
                (0..bl.dataset.features.len()).filter(|r| keys.contains(&bl.dataset.value(*r, bi).to_string())).collect();
            found.push((bl.id, rows));
        }
    }
    let total: usize = found.iter().map(|(_, r)| r.len()).sum();
    let names: Vec<Json> = found.iter().filter_map(|(id, rows)| map.layer(*id).map(|l| json!({"layer": l.name, "rows": rows}))).collect();
    if b(p, "select").unwrap_or(true) && !found.is_empty() {
        for (id, rows) in found {
            super::select::set(s, id, rows, super::select::Mode::Add);
        }
    }
    Ok(json!({"related": total, "layers": names}))
}

/// Validates defaults before replacing a template; a refused value leaves it intact.
fn template(s: &mut Session, p: &Json) -> CmdResult {
    let id = s.layer_id(p)?;
    let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or("name is required")?.to_string();
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    if b(p, "remove").unwrap_or(false) {
        let before = l.design.templates.len();
        l.design.templates.retain(|t| !t.name.eq_ignore_ascii_case(&name));
        return if l.design.templates.len() == before { Err(format!("no template '{name}'")) } else { Ok(Json::Null) };
    }
    let mut defaults = Vec::new();
    // A field with a case twin is left out, and said: a default reads its field by name ignoring
    // case, so it would fill the first twin. From Selection sends every field of the feature it
    // copies, so refusing would refuse the whole template (#1955).
    let mut twins = Vec::new();
    if let Some(o) = p.get("defaults").and_then(Json::as_object) {
        for (k, v) in o {
            if l.dataset.has_case_twin(k) {
                twins.push(k.clone());
                continue;
            }
            let fi = design_field(&l.dataset, k, "a template default")?;
            let ty = l.dataset.fields.get(fi).map(|f| f.ty).unwrap_or(FieldType::Text);
            let coerced = super::edit::held_default(k, &Value::from_json(v), ty)?;
            defaults.push((l.dataset.fields.get(fi).map(|f| f.name.clone()).unwrap_or_default(), coerced));
        }
    }
    // Checked on the way to adding it, before the templates change: a removal doesn't read it.
    let description = super::within("description", "a template's description", ps(p, "description").unwrap_or(""), 500)?;
    l.design.templates.retain(|t| !t.name.eq_ignore_ascii_case(&name));
    l.design.templates.push(FeatureTemplate { name: name.clone(), description, defaults });
    let (answer, layer) = (json!({"template": name, "templates": l.design.templates.len()}), l.name.clone());
    if !twins.is_empty() {
        use crate::notice_text::NoticeText;
        // The first ones named, the rest counted, as a report's twins are.
        const NAMED: usize = 20;
        let shown: NoticeText = twins.iter().take(NAMED).map(String::as_str).collect::<Vec<_>>().join(", ").into();
        let more = twins.len().saturating_sub(NAMED);
        let names = if more > 0 {
            NoticeText::format("{names}, and {count} more", [("names", shown), ("count", more.to_string().into())])
        } else {
            shown
        };
        let key = if twins.len() == 1 {
            "{layer}: {count} field named the same as another but for case is left out of template {template} ({names}): a template default reads its field by name ignoring case, so it would fill the first"
        } else {
            "{layer}: {count} fields named the same but for case are left out of template {template} ({names}): a template default reads its field by name ignoring case, so it would fill the first"
        };
        s.notify_text(
            NoticeText::format(
                key,
                [("layer", layer.into()), ("count", twins.len().to_string().into()), ("template", name.into()), ("names", names)],
            ),
            false,
        );
    }
    Ok(answer)
}

/// The nearest snap target of a visible feature layer within the snapping tolerance: a vertex, line
/// end, edge midpoint, crossing of two edges, circle center or quadrant point, polygon centroid or,
/// failing those, a place on an edge. `kind` says which.
fn snap(s: &mut Session, p: &Json) -> CmdResult {
    let c = Coord::new(f(p, "lon").ok_or("lon is required")?, f(p, "lat").ok_or("lat is required")?);
    Ok(match snap_at(s, c) {
        Some((ll, kind)) => json!({"lon": ll.x, "lat": ll.y, "snapped": true, "kind": kind}),
        None => json!({"lon": c.x, "lat": c.y, "snapped": false}),
    })
}

/// Where a point at `c` (longitude/latitude) snaps to, and to what, if anywhere. Read-only, for
/// drawing the snap marker without running a command (projected shapes are cached on the way).
///
/// Point features and MultiPoint members are vertex targets only, never edges or line ends.
/// The nearest of the points (every kind but an edge) wins, whatever its kind, and any of them beats
/// an edge. Equal distances go to the first found: within each path the kinds come in the order end,
/// vertex, midpoint, followed for polygons by circle center, quadrant, centroid; between features
/// the original layer, row and member order decides; and crossings, found once every feature has
/// been looked at, come last.
pub fn snap_at(s: &mut Session, c: Coord) -> Option<(Coord, &'static str)> {
    snap_except(s, c, None)
}

/// [`snap_at`], leaving out one feature (layer id, row): a vertex being dragged doesn't snap to
/// the shape it is changing.
/// Use [`snap_vertex_except`] when the source node is known and its other parts should remain targets.
pub fn snap_except(s: &mut Session, c: Coord, skip: Option<(u32, usize)>) -> Option<(Coord, &'static str)> {
    snap_excluding(s, c, skip, None)
}

/// Snaps while moving one source vertex, excluding that node and its incident edges instead of
/// its whole feature. Other line/polygon parts remain targets. Polygon closing copies alias the
/// first node; a closed line's two endpoints remain distinct, as in `Geometry::move_vertex`.
/// Invalid addresses are ignored. Point/multipoint targets retain the existing snapping policy.
/// Moving a point or multipoint still excludes its whole feature, as with [`snap_except`].
pub fn snap_vertex_except(s: &mut Session, c: Coord, skip: Option<(u32, usize, rustgis_data::VertexId)>) -> Option<(Coord, &'static str)> {
    let skip =
        skip.filter(|(id, row, v)| s.map().layer(*id).and_then(|l| l.dataset.features.geometry(*row)).and_then(|g| g.vertex(*v)).is_some());
    snap_excluding(s, c, None, skip)
}

/// Shares the original layer/row ordering, scale rules and distance selection between legacy
/// feature exclusion and source-node exclusion. Only the addressed row needs source identities.
fn snap_excluding(
    s: &mut Session,
    c: Coord,
    skip: Option<(u32, usize)>,
    vertex: Option<(u32, usize, rustgis_data::VertexId)>,
) -> Option<(Coord, &'static str)> {
    let sn = s.map().editing.snapping;
    if !sn.enabled {
        return None;
    }
    let m = s.map().to_map(c)?;
    let tol = sn.tolerance_px * s.map().camera.res;
    let scale = s.scale();
    let (flat, key) = (s.map().flat(), s.map().projection.code());
    // Points (vertices, ends and the places worked out from shapes) win over edges whenever one is
    // within the tolerance, the nearest first.
    // Each with the feature (layer id, row) it is of.
    type Best = Option<(f64, Coord, &'static str, (u32, usize))>;
    let (mut best_point, mut best_edge): (Best, Best) = (None, None);
    let of = std::cell::Cell::new((0u32, 0usize));
    let mut consider = |d2: f64, at: Coord, kind: &'static str| {
        let slot = if kind == "edge" { &mut best_edge } else { &mut best_point };
        if d2 <= tol * tol && slot.is_none_or(|b| d2 < b.0) {
            *slot = Some((d2, at, kind, of.get()));
        }
    };
    // The edges within reach, to find where two cross once every layer has been looked at.
    let mut reach = snap_derived::Reach::new(m, tol);
    let held = s.map().held_by_group(scale);
    for l in s.map_mut().layers.iter_mut().filter(|l| l.visible && !l.is_raster() && !l.graphics) {
        if !l.in_scale_range(scale) || held.contains(&l.id) {
            continue;
        }
        let id = l.id;
        l.projected_in(&flat, &key);
        let (boxes, shapes) = (l.projected_extents(), l.projected_cache());
        // The rows whose kept box may be within reach, through the layer's index, ascending.
        let near = |e: &Extent| {
            let quadrant = if sn.quadrant { snap_derived::quadrant_reach_bound(e.width(), e.height()) } else { 0.0 };
            e.padded(0.0, tol + quadrant).contains(m)
        };
        for row in l.projected_rows_where(near) {
            let Some(g) = shapes.get(row).filter(|_| skip != Some((id, row))) else { continue };
            // Its box as kept with the projected shape: a snap asks on every pointer move.
            // A circle's quadrant points can lie slightly outside its vertices' box.
            let box_ = boxes.get(row).copied().unwrap_or_else(|| g.extent());
            let pad = if sn.quadrant && matches!(&*g, Geometry::Polygon(_)) {
                tol + snap_derived::quadrant_reach(box_.width(), box_.height())
            } else {
                tol
            };
            if !box_.padded(0.0, pad).contains(m) {
                continue;
            }
            of.set((id, row));
            if let Some((_, _, v)) = vertex.filter(|(layer, source_row, _)| *layer == id && *source_row == row) {
                // In longitude/latitude, from the layer's own coordinates, as the map projects it.
                let own = l.dataset.features.geometry(row);
                if let Some(source) = own.as_deref().and_then(|g| l.dataset.geometry_to_lonlat(g).ok()) {
                    snap_vertex::consider(&source, v, &flat, sn, m, &mut reach, &mut consider);
                }
                continue;
            }
            let paths: Vec<&Vec<Coord>> = match &*g {
                Geometry::Line(parts) => parts.iter().collect(),
                Geometry::Polygon(polys) => polys.iter().flatten().collect(),
                _ => Vec::new(),
            };
            if sn.vertex {
                let points: &[Coord] = match &*g {
                    Geometry::Point(pt) => std::slice::from_ref(pt),
                    Geometry::MultiPoint(points) => points,
                    _ => &[],
                };
                for pt in points {
                    consider((pt.x - m.x).powi(2) + (pt.y - m.y).powi(2), *pt, "vertex");
                }
            }
            for path in paths {
                if sn.end && matches!(&*g, Geometry::Line(_)) {
                    for e in [path.first(), path.last()].into_iter().flatten() {
                        consider((e.x - m.x).powi(2) + (e.y - m.y).powi(2), *e, "end");
                    }
                }
                if sn.vertex {
                    for v in path {
                        consider((v.x - m.x).powi(2) + (v.y - m.y).powi(2), *v, "vertex");
                    }
                }
                if sn.edge || sn.midpoint || sn.intersection {
                    for w in path.windows(2) {
                        let (Some(a), Some(b2)) = (w.first(), w.get(1)) else { continue };
                        if sn.edge {
                            let (dx, dy) = (b2.x - a.x, b2.y - a.y);
                            let len2 = dx * dx + dy * dy;
                            let t = if len2 > 0.0 { (((m.x - a.x) * dx + (m.y - a.y) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
                            let q = Coord::new(a.x + t * dx, a.y + t * dy);
                            consider((q.x - m.x).powi(2) + (q.y - m.y).powi(2), q, "edge");
                        }
                        if sn.midpoint {
                            let q = snap_derived::middle(*a, *b2);
                            consider(snap_derived::d2(q, m), q, "midpoint");
                        }
                        if sn.intersection {
                            reach.add(*a, *b2);
                        }
                    }
                }
            }
            // The center and quadrant points of a ring that is a circle on the map, and a polygon's
            // centroid, each part by itself.
            if let Geometry::Polygon(polys) = &*g {
                for rings in polys {
                    if sn.center || sn.quadrant {
                        for (center, radius) in rings.iter().filter_map(|ring| snap_derived::circle(ring)) {
                            if sn.center {
                                consider(snap_derived::d2(center, m), center, "center");
                            }
                            if sn.quadrant {
                                for q in snap_derived::quadrants(center, radius) {
                                    consider(snap_derived::d2(q, m), q, "quadrant");
                                }
                            }
                        }
                    }
                    if sn.geometric_center
                        && let Some(q) = snap_derived::centroid(rings)
                    {
                        consider(snap_derived::d2(q, m), q, "geometricCenter");
                    }
                }
            }
        }
    }
    // Where two edges of the layers looked at cross; the vertex and end of a shared point come first.
    reach.crossings(|at| consider(snap_derived::d2(at, m), at, "intersection"));
    // A vertex or a line end is the feature's own place, exactly as it reads in longitude/latitude,
    // not the map's place for it brought back (a hair off it): an edit snapped to it lands on it,
    // and is written as it is stored. The places worked out from shapes are not stored anywhere.
    if let Some((_, at, kind, (id, row))) = best_point
        && matches!(kind, "vertex" | "end")
        && let Some(own) = stored_place(s, id, row, at)
    {
        return Some((own, kind));
    }
    best_point.or(best_edge).and_then(|(_, at, kind, _)| s.map().to_lonlat(at).map(|ll| (ll, kind)))
}

/// The place of feature `row` of layer `id`, in longitude/latitude, that the map shows at `at`
/// (map units): the vertex it projects to within a thousandth of a pixel. `None` where the map
/// shows no vertex of its own there (a place where its shape is cut at the map's edge).
fn stored_place(s: &Session, id: u32, row: usize, at: Coord) -> Option<Coord> {
    let l = s.map().layer(id)?;
    let own = l.dataset.features.geometry(row)?;
    // Only its places within a millionth of where the map shows the hit, in its own coordinates,
    // are read and projected: a snap asks on every pointer move.
    // As the map shows its places ([`rustgis_data::Dataset::shown_conversion`]), so a vertex
    // drawn straight into the map's system is the one it projects to.
    let to_lonlat = l.dataset.shown_conversion().ok()?;
    let shown = l.dataset.shown_from_lonlat().ok()?.point(s.map().to_lonlat(at)?)?;
    let reach = round_trip_reach(shown);
    // A world projection draws a longitude past ±180° (a shape drawn across the antimeridian) one
    // turn round; Web Mercator draws it past its edge. A place matched as read wins over one
    // matched only one turn round: (0°, 0°) shown at the hit is that vertex, not one stored at 360°.
    let geographic = to_lonlat.is_identity();
    let turn = |dx: f64| if geographic { (dx + 180.0).rem_euclid(360.0) - 180.0 } else { dx };
    let near = (s.map().camera.res * 1e-3).powi(2);
    let off = |r: Coord| s.map().to_map(r).map(|m| (m.x - at.x).powi(2) + (m.y - at.y).powi(2)).filter(|d2| *d2 <= near);
    let mut best: Option<((u8, f64), Coord)> = None;
    own.for_each_coord(|c| {
        if turn(c.x - shown.x).abs() <= reach
            && (c.y - shown.y).abs() <= reach
            && let Some(read) = to_lonlat.point(c)
        {
            let wrapped = Coord::new((read.x + 180.0).rem_euclid(360.0) - 180.0, read.y);
            let rank = off(read).map(|d2| (0, d2)).or_else(|| off(wrapped).map(|d2| (1, d2)));
            if let Some(rank) = rank
                && best.is_none_or(|b| rank < b.0)
            {
                best = Some((rank, read));
            }
        }
    });
    best.map(|(_, c)| c)
}

fn topology_rules(s: &mut Session, p: &Json) -> CmdResult {
    if b(p, "clear").unwrap_or(false) {
        s.map_mut().editing.topology.clear();
    }
    if let Some(i) = p.get("remove").and_then(Json::as_u64) {
        let rules = &mut s.map_mut().editing.topology;
        if (i as usize) >= rules.len() {
            return Err(format!("no rule {i}"));
        }
        rules.remove(i as usize);
    }
    if let Some(a) = p.get("add") {
        let names = topology_add_names(p)?;
        let layer_of = |k: &str| -> Result<String, String> {
            let n = names.get(if k == "by" { 1 } else { 0 }).copied().ok_or_else(|| format!("{k} is required"))?;
            s.map().layer_by_name(n).filter(|l| !l.is_raster()).map(|l| l.name.clone()).ok_or_else(|| format!("no feature layer '{n}'"))
        };
        let layer = layer_of("layer")?;
        let gt = s.map().layer_by_name(&layer).map(|l| l.geometry_type()).unwrap_or(GeometryType::None);
        let need =
            |want: GeometryType| if gt == want { Ok(()) } else { Err(format!("this rule needs a {} layer", want.label().to_lowercase())) };
        let rule = match a.get("rule").and_then(Json::as_str).ok_or("rule is required")? {
            "mustNotOverlap" => {
                need(GeometryType::Polygon)?;
                TopologyRule::MustNotOverlap { layer }
            }
            "mustNotHaveGaps" => {
                need(GeometryType::Polygon)?;
                TopologyRule::MustNotHaveGaps { layer }
            }
            "mustNotSelfIntersect" => TopologyRule::MustNotSelfIntersect { layer },
            "mustNotHaveDangles" => {
                need(GeometryType::Polyline)?;
                TopologyRule::MustNotHaveDangles { layer }
            }
            "mustBeCoveredBy" => {
                need(GeometryType::Point)?;
                let by = layer_of("by")?;
                TopologyRule::MustBeCoveredBy { layer, by }
            }
            r => return Err(format!("unknown topology rule '{r}'")),
        };
        let rules = &mut s.map_mut().editing.topology;
        if !rules.contains(&rule) {
            rules.push(rule);
        }
    }
    let rules: Vec<Json> =
        s.map().editing.topology.iter().enumerate().map(|(i, r)| json!({"index": i, "rule": r.label(), "layer": r.layer()})).collect();
    Ok(Json::Array(rules))
}

/// One topology rule's immutable input: raw shared row storage and only the metadata needed
/// by the worker. Capturing or comparing it never evaluates a query or converts coordinates.
struct TopologyInput {
    rule: TopologyRule,
    layer: String,
    data: rustgis_data::Dataset,
    query: Option<String>,
    by: Option<rustgis_data::Dataset>,
    /// The covering layer's name on the map, which its data's own name may not be.
    by_layer: String,
}

/// Captures the rules and their raw inputs; a rule whose layer is gone is left out, as before.
/// Primary rows use Query, ignoring selection; covering rows use All. Row traversal, query
/// evaluation and longitude/latitude conversion belong to [`check_topology`], not this capture.
fn topology_checks(s: &Session) -> Vec<TopologyInput> {
    let mut inputs = Vec::new();
    for rule in s.map().editing.topology.clone() {
        let Some(l) = s.map().layer_by_name(rule.layer()) else { continue };
        // A covering layer that is gone leaves the rule with nothing to check (its primary
        // latitudes are still checked). Its whole resident dataset supplies coverage,
        // independently of selection, definition query, display filters and time window.
        let (by, by_layer) = match &rule {
            TopologyRule::MustBeCoveredBy { by, .. } => (s.map().layer_by_name(by).map(|b| b.dataset.clone()), by.clone()),
            _ => (None, String::new()),
        };
        inputs.push(TopologyInput {
            rule,
            layer: l.name.clone(),
            data: l.dataset.clone(),
            query: l.definition_query.clone(),
            by,
            by_layer,
        });
    }
    inputs
}

/// Whether two raw inputs have the same rows, schema, geometry kind and coordinate system. Rows
/// are compared by value, as a script's copy and this map each convert an update made in
/// longitude/latitude to the layer's own system, into rows of their own. That compare has no
/// Cancel check: shared rows aren't visited, a changed row ends it, and equal copies are walked
/// whole once (0.47 s for 500,000 lines of 100 fields in a release build).
fn same_data(a: &rustgis_data::Dataset, b: &rustgis_data::Dataset) -> bool {
    a.fields == b.fields && a.geometry_type == b.geometry_type && a.coord_crs() == b.coord_crs() && a.features == b.features
}

/// Whether the captured rules and metadata still match. A changed query is stale even when it
/// would happen to match the same rows, so landing never needs to evaluate it again.
fn same_topology(was: &[TopologyInput], now: &[TopologyInput]) -> bool {
    was.len() == now.len()
        && was.iter().zip(now).all(|(a, b)| {
            a.rule == b.rule
                && a.layer == b.layer
                && a.query == b.query
                && same_data(&a.data, &b.data)
                && match (&a.by, &b.by) {
                    (Some(x), Some(y)) => same_data(x, y),
                    (None, None) => true,
                    _ => false,
                }
        })
}

/// Fully materialized worker output. Applying it moves the issue vector; the window thread
/// never visits every feature error. Query diagnostics follow captured rule order.
struct TopologyChecked {
    errors: Vec<crate::TopologyIssue>,
    incomplete: Vec<String>,
    /// The incomplete rules the general notice names: all but those said by `split_limited`.
    incomplete_said: Vec<String>,
    /// Gaps rules stopped by their layer's split limit, "{rule} on '{layer}'", with a notice of
    /// their own (#4701).
    split_limited: Vec<String>,
    skipped: Vec<String>,
    query_errors: Vec<Option<String>>,
    /// What changed how a rule was checked (#2032 C2e-5), said once per kind: rules checked in
    /// longitude/latitude, not their layer's own system, as it can't hold their covering layer;
    /// and covering layers whose edges bend by their conversion into it (how many, how far).
    fell_back: Vec<String>,
    bent: Vec<(String, usize, f64)>,
    /// Rules checked in longitude/latitude that left out features with a place that can't be
    /// given there: "{rule} on '{layer}': n feature(s) of '{layer}'", said once.
    unplaced: Vec<String>,
    /// Issues found in a layer's own system at a place that can't be given in longitude/latitude:
    /// kept, with no place to zoom to (NaN).
    unlocated: usize,
}

/// Checks each rule and its query on the worker, with Cancel between rows/rules and counted
/// query progress. Each rule's row indices and converted data are released before the next.
/// One row's expression evaluation or coordinate conversion, the initial full-row copy for a
/// dataset converted to longitude/latitude (or a covering layer converted into the checked one's
/// projected system), each complete latitude-validation pass and a gaps check's polygon union
/// are indivisible library steps, checked around them; geometric checks otherwise look between
/// features. A layer held in a projected system is checked in its own coordinates
/// ([`rustgis_analysis::works_in`]), the dangle tolerance flat there in its unit (#2032 C2e-5).
/// A cancellable run takes no work limit (see `rustgis_analysis::topology`).
fn check_topology(inputs: &[TopologyInput], tol: f64) -> Result<TopologyChecked, String> {
    use rustgis_analysis::topology as t;
    let cancelled = || "the topology check was cancelled".to_string();
    let mut errors = Vec::new();
    let mut incomplete = Vec::new();
    let mut incomplete_said = Vec::new();
    let mut split_limited = Vec::new();
    let mut skipped = Vec::new();
    let mut query_errors = Vec::with_capacity(inputs.len());
    let (mut fell_back, mut bent) = (Vec::new(), Vec::new());
    let (mut unplaced, mut unlocated) = (Vec::new(), 0usize);
    for i in inputs {
        rustgis_data::progress::check().map_err(|_| cancelled())?;
        let (query, error) = match rustgis_data::rows::Query::compile(i.query.as_deref(), &i.data) {
            Ok(query) => (Some(query), None),
            Err(error) => (None, Some(error)),
        };
        let mut rows = Vec::new();
        let env = rustgis_data::query::Env::default();
        rustgis_data::progress::begin(i.data.features.len());
        for row in 0..i.data.features.len() {
            rustgis_data::progress::step(1).map_err(|_| cancelled())?;
            if query.as_ref().is_none_or(|q| q.matches(&i.data, row, &env)) {
                rows.push(row);
            }
        }
        // Preserve the existing coordinate boundary and error precedence. A primary failure
        // wins over a covering-layer failure; neither can run on coordinates of another system.
        rustgis_data::progress::check().map_err(|_| cancelled())?;
        // A conversion's error starts with its data's own name, which the map's name for the
        // layer may not be (a name taken on a clash): that is replaced by the map's, so the layer
        // is named once. A covering layer's is named as that layer, not the one checked.
        let named = |source: &str, layer: &str, e: String| {
            if matches!(rustgis_data::DataError::of_conversion(e.clone()), rustgis_data::DataError::Cancelled) {
                cancelled()
            } else {
                let rest = e.strip_prefix(&format!("{source}: ")).unwrap_or(&e);
                format!("{layer}: {rest}")
            }
        };
        // A layer held in a projected system is checked in its own coordinates, as the analysis
        // tools work in it (#2032 C2e-5), its covering layer converted into it (a copy of it, when
        // it is held in another system), with a notice when its edges bend there, as a tool's. One
        // that system can't hold sends the rule to longitude/latitude, and says so.
        let mut own = None;
        let crs = i.data.coord_crs();
        if rustgis_analysis::works_in(crs) {
            match i.by.as_ref().map(|b| b.in_crs(crs)).transpose() {
                Ok(by) => own = Some((crs, by)),
                Err(e) if matches!(rustgis_data::DataError::of_conversion(e.clone()), rustgis_data::DataError::Cancelled) => {
                    return Err(cancelled());
                }
                Err(e) => {
                    // Its error starts with the covering data's own name, which the map's for the
                    // layer may not be: named once, as the map has it.
                    let source = i.by.as_ref().map_or("", |b| b.name.as_str());
                    let rest = e.strip_prefix(&format!("{source}: ")).unwrap_or(&e);
                    fell_back.push(format!("{} on '{}' ('{}' in {}: {rest})", i.rule.label(), i.layer, i.by_layer, crs.label()));
                }
            }
        }
        if let (Some((crs, Some(std::borrow::Cow::Owned(converted)))), Some(original)) = (&own, &i.by) {
            let (n, far) = super::gp::bent_edges(original, converted, *crs).map_err(|e| named(&original.name, &i.by_layer, e))?;
            if n > 0 {
                bent.push((format!("'{}' for {} on '{}' ({n}, into {})", i.by_layer, i.rule.label(), i.layer, crs.label()), n, far));
            }
        }
        // In longitude/latitude, a feature with a place that can't be given there is read
        // without its geometry, so the rule checks the rest, and is said with a count.
        let mut left_out = false;
        let (work, data, by) = match own {
            Some((crs, by)) => (crs, std::borrow::Cow::Borrowed(&i.data), by),
            None => {
                let (data, _) = i.data.in_lonlat_leaving_out().map_err(|e| named(&i.data.name, &i.layer, e))?;
                let left = rows
                    .iter()
                    .filter(|&&r| i.data.features.has_geometry(r) && data.features.row(r).is_some_and(|f| !f.has_geometry()))
                    .count();
                if left > 0 {
                    unplaced.push(format!("{} on '{}': {left} feature(s) of '{}'", i.rule.label(), i.layer, i.layer));
                    left_out = true;
                }
                let by = match &i.by {
                    Some(b) => {
                        let (by, left) = b.in_lonlat_leaving_out().map_err(|e| named(&b.name, &i.by_layer, e))?;
                        if left > 0 {
                            unplaced.push(format!("{} on '{}': {left} feature(s) of '{}'", i.rule.label(), i.layer, i.by_layer));
                            left_out = true;
                        }
                        Some(by)
                    }
                    None => None,
                };
                (rustgis_data::raster::Crs::LonLat, data, by)
            }
        };
        let _plane = rustgis_analysis::convert::install(rustgis_analysis::convert::run_plane_for(work));
        let lonlat = work == rustgis_data::raster::Crs::LonLat;
        rustgis_data::progress::check().map_err(|_| cancelled())?;
        if lonlat {
            rustgis_analysis::validate_latitudes(&data, rows.iter().copied())?;
        }
        rustgis_data::progress::check().map_err(|_| cancelled())?;
        let checked = match (&i.rule, &by) {
            (TopologyRule::MustNotOverlap { .. }, _) => t::overlaps(&data, &rows),
            (TopologyRule::MustNotHaveGaps { .. }, _) => t::gaps(&data, &rows),
            (TopologyRule::MustNotSelfIntersect { .. }, _) => t::self_intersections(&data, &rows),
            (TopologyRule::MustNotHaveDangles { .. }, _) => t::dangles(&data, &rows, tol),
            (TopologyRule::MustBeCoveredBy { .. }, Some(by)) => {
                if lonlat {
                    rustgis_analysis::validate_latitudes(by, 0..by.features.len())?;
                }
                rustgis_data::progress::check().map_err(|_| cancelled())?;
                t::not_covered(&data, &rows, by)
            }
            // Its covering layer is gone: nothing checked, nothing said, as it always was.
            (TopologyRule::MustBeCoveredBy { .. }, None) => {
                t::Checked { errors: Vec::new(), complete: true, skipped: 0, split_limited: false }
            }
        };
        rustgis_data::progress::check().map_err(|_| cancelled())?;
        // A feature left out for want of a place can make its neighbours' issues (a gap where it
        // lay, a dangle where it joined, a point it covered): the rule is said to be incomplete.
        if !checked.complete || checked.skipped > 0 || left_out {
            incomplete.push(i.rule.label().to_string());
        }
        let (general, split) = incomplete_notices(&checked, left_out);
        if general {
            incomplete_said.push(i.rule.label().to_string());
        }
        if split {
            split_limited.push(format!("{} on '{}'", i.rule.label(), i.layer));
        }
        if checked.skipped > 0 {
            // The features left out are the covering layer's.
            let of = match &i.rule {
                TopologyRule::MustBeCoveredBy { by, .. } => by.as_str(),
                _ => i.layer.as_str(),
            };
            skipped.push(format!("{} on '{}': {} feature(s) of '{}'", i.rule.label(), i.layer, checked.skipped, of));
        }
        // Where each is, in longitude/latitude, as the Error Inspector zooms to it.
        let to_lonlat = if lonlat { None } else { Some(work.to(rustgis_data::raster::Crs::LonLat)?) };
        for issue in checked.errors {
            rustgis_data::progress::check().map_err(|_| cancelled())?;
            // One the layer's system can't give there is kept with no place (NaN), counted and
            // said: the Error Inspector can't zoom to it.
            let at = match &to_lonlat {
                None => issue.at,
                Some(to) => to.point(issue.at).filter(|c| c.is_finite()).unwrap_or_else(|| {
                    unlocated += 1;
                    rustgis_geom::Coord::new(f64::NAN, f64::NAN)
                }),
            };
            errors.push(crate::TopologyIssue {
                rule: i.rule.label().to_string(),
                layer: i.layer.clone(),
                rows: issue.rows,
                lon: at.x,
                lat: at.y,
            });
        }
        query_errors.push(error);
    }
    Ok(TopologyChecked { errors, incomplete, incomplete_said, split_limited, skipped, query_errors, fell_back, bent, unplaced, unlocated })
}

/// The tolerance `topology.validate` checks dangles with, in metres.
fn topology_tolerance(p: &Json) -> f64 {
    f(p, "toleranceM").unwrap_or(1.0).clamp(0.0, 10_000.0)
}

/// The key a topology check read ahead is placed under.
const TOPOLOGY_AHEAD: &str = "topology.validate";

/// A topology check made on a thread of its own ([`topology_ahead`]), with what it read.
struct TopologyAhead {
    opened: u64,
    map: u64,
    inputs: Vec<TopologyInput>,
    tol: f64,
    /// Datum grids captured at admission; a newly available grid changes conversion results.
    grids: u64,
    found: Result<TopologyChecked, String>,
    _retained: crate::undo_memory::ReadRows,
}

/// Queue lifetime accounting shares the same allocation identities as live rows and Undo.
fn retain_topology(s: &Session, inputs: &[TopologyInput]) -> crate::undo_memory::ReadRows {
    let rows = inputs
        .iter()
        .flat_map(|input| std::iter::once(&input.data).chain(input.by.as_ref()))
        .flat_map(|data| data.features.pieces())
        .collect();
    s.undo_memory.readers().retain(rows)
}

/// The check `topology.validate` makes before it runs in the desktop app (#1291, #1562): every
/// rule on a thread of its own, with progress and Cancel and no work limit. The command takes it
/// as it lands when the rules and their layers are still the ones checked.
pub(crate) fn topology_ahead(s: &Session, p: &Json) -> Option<super::reads::ReadWork> {
    let (inputs, tol) = (topology_checks(s), topology_tolerance(p));
    let (opened, map) = (s.opened, s.map().instance_id());
    if inputs.is_empty() {
        return None;
    }
    let retained = retain_topology(s, &inputs);
    let grids = rustgis_data::raster::crs::grid_generation();
    Some(super::reads::ahead("Error Inspector", TOPOLOGY_AHEAD.to_string(), move || {
        let found = check_topology(&inputs, tol);
        TopologyAhead { opened, map, inputs, tol, grids, found, _retained: retained }
    }))
}

/// One issue as `topology.validate` answers it. `located` is false for an issue at a place that
/// can't be given in longitude/latitude, whose `lon` and `lat` are then null.
fn issue_json(e: &crate::TopologyIssue) -> Json {
    json!({"rule": e.rule, "layer": e.layer, "rows": e.rows, "lon": e.lon, "lat": e.lat, "located": e.lon.is_finite() && e.lat.is_finite()})
}

/// Which notices explain an incomplete rule, as (the general one, the split-limit one) (#4701).
/// A gaps rule stopped by its layer's split limit gets the split-limit notice, which says what to
/// do; the general one is kept for anything else that left it incomplete (features left out).
fn incomplete_notices(checked: &rustgis_analysis::topology::Checked, left_out: bool) -> (bool, bool) {
    if checked.complete && checked.skipped == 0 && !left_out {
        return (false, false);
    }
    let split = checked.split_limited;
    (!split || checked.skipped > 0 || left_out, split)
}

/// The notice for gaps rules stopped by their layer's split limit (#4701): which limit, that no
/// gaps listed doesn't mean there are none, and how to get a complete check.
fn split_limit_note(rules: &[String]) -> crate::notice_text::NoticeText {
    crate::notice_text::NoticeText::format(
        "{count} topology rule(s) stopped before looking for gaps, as keeping their layer's long edges to their longitude/latitude lines needed more than {million} million splits: {rules}. No gaps listed doesn't mean there are none; filter or clip the layer(s) to fewer or smaller polygons and validate again",
        [
            ("count", rules.len().to_string().into()),
            ("million", (rustgis_analysis::topology::MAX_LAYER_DENSIFY_SPLITS / 1_000_000).to_string().into()),
            ("rules", rules.join(", ").into()),
        ],
    )
}

/// Checks every topology rule; the errors are kept for the Error Inspector. The work grows with
/// the layers, so the desktop app checks them on a thread of its own first ([`topology_ahead`]),
/// with the status bar's progress and **Cancel**, and the command takes that check as it lands;
/// when a rule or a layer changed meanwhile it says so and keeps the errors it had, rather than
/// check again here, which would hold the window. The assistant, tasks, scripts and the
/// command line call commands one at a time on the session and use each answer before the next,
/// so they check where they ask, with the work limit of a run that can't be cancelled. A registered
/// window owner refuses an unprepared nonempty check instead of computing it inline.
fn topology_validate(s: &mut Session, p: &Json) -> CmdResult {
    let tol = topology_tolerance(p);
    let inputs = topology_checks(s);
    let grids = rustgis_data::raster::crs::grid_generation();
    let ahead = super::reads::take::<TopologyAhead>(s, TOPOLOGY_AHEAD);
    #[cfg(not(target_arch = "wasm32"))]
    let ahead = match ahead {
        Some(ahead) => Some(ahead),
        None => super::gp::take_read::<TopologyAhead>(s, TOPOLOGY_AHEAD, p)?,
    };
    #[cfg(not(target_arch = "wasm32"))]
    if ahead.is_none() && !inputs.is_empty() && s.statistics_window_thread == Some(std::thread::current().id()) {
        return Err(
            "Topology validation needs the desktop background read queue; run Error Inspector or a direct MCP topology.validate request. In desktop scripts, run file or network setup separately before the validating script."
                .into(),
        );
    }
    let found = match ahead {
        Some(ahead)
            if ahead.opened == s.opened
                && ahead.map == s.map().instance_id()
                && ahead.tol == tol
                && ahead.grids == grids
                && same_topology(&ahead.inputs, &inputs) =>
        {
            ahead.found
        }
        // Checking again here would hold the window: the check made on its thread is dropped.
        Some(_) => return Err("the topology rules, their layers or the datum grids changed while they were checked: validate again".into()),
        None => check_topology(&inputs, tol),
    };
    #[cfg(not(target_arch = "wasm32"))]
    if matches!(s.tools_ahead, Some(super::gp::Ahead::Recording(_))) {
        // No replayable prefix command reads the Error Inspector's issue list. Retain it once
        // for live delivery, rather than cloning a potentially large vector into the copy.
        let answer = found
            .as_ref()
            .map(|checked| {
                let first: Vec<Json> = checked.errors.iter().take(1000).map(issue_json).collect();
                json!({"errors": checked.errors.len(), "first": first, "incomplete": checked.incomplete})
            })
            .map_err(Clone::clone);
        let retained = retain_topology(s, &inputs);
        let recorded = TopologyAhead { opened: s.opened, map: s.map().instance_id(), inputs, tol, grids, found, _retained: retained };
        super::gp::record_read(s, TOPOLOGY_AHEAD, p, recorded);
        return answer;
    }
    let TopologyChecked { errors, incomplete, incomplete_said, split_limited, skipped, query_errors, fell_back, bent, unplaced, unlocated } =
        found?;
    if !fell_back.is_empty() {
        s.warn(format!(
            "{} topology rule(s) checked in longitude/latitude, as their layer's own system can't hold their covering layer: {}",
            fell_back.len(),
            fell_back.join(", ")
        ));
    }
    if !bent.is_empty() {
        let n: usize = bent.iter().map(|(_, n, _)| n).sum();
        let far = bent.iter().map(|(.., far)| *far).fold(0.0, f64::max);
        let which = bent.iter().map(|(which, ..)| which.as_str()).collect::<Vec<_>>().join(", ");
        s.warn(format!(
            "{n} edge(s) of covering layers converted into their checked layer's system are taken straight there, up to {far:.0} m from where a check in longitude/latitude takes them; their vertices are where they were: {which}"
        ));
    }
    // Rules whose layer, or covering layer, isn't on the map are checked for nothing: said.
    let unchecked: Vec<String> = s
        .map()
        .editing
        .topology
        .iter()
        .filter(|r| !inputs.iter().any(|i| &i.rule == *r && i.by.is_some() == matches!(r, TopologyRule::MustBeCoveredBy { .. })))
        .map(|r| format!("{} on '{}'", r.label(), r.layer()))
        .collect();
    if !unchecked.is_empty() {
        s.warn(format!(
            "{} topology rule(s) weren't checked: their layer or covering layer isn't on the map ({})",
            unchecked.len(),
            unchecked.join(", ")
        ));
    }
    if !incomplete_said.is_empty() {
        s.warn(format!(
            "{} topology rule(s) weren't checked completely ({}): a check stopped early, left out a polygon, or measured a line winding round a pole coarsely, so their counts may be off",
            incomplete_said.len(),
            incomplete_said.join(", ")
        ));
    }
    if !split_limited.is_empty() {
        s.warn_text(split_limit_note(&split_limited));
    }
    if !skipped.is_empty() {
        s.warn(format!(
            "Features not checked completely (a coordinate missing or infinite, or, at a pole, a polygon a million turns around), so their results may be wrong: {}",
            skipped.join("; ")
        ));
    }
    if !unplaced.is_empty() {
        s.warn(format!(
            "Features with a place that can't be given in longitude/latitude, where a rule is checked, were left out of the check: {}",
            unplaced.join("; ")
        ));
    }
    if unlocated > 0 {
        s.warn(format!(
            "{unlocated} topology issue(s) are at a place that can't be given in longitude/latitude, so the Error Inspector can't zoom to them"
        ));
    }
    let n = errors.len();
    let out: Vec<Json> = errors.iter().take(1000).map(issue_json).collect();
    s.topology_errors = errors;
    // Count layers once even when several rules read the same unreadable query. Bound
    // NoticeText::list nesting independently of the number of rules or layers.
    use crate::notice_text::NoticeText;
    let mut seen = std::collections::HashSet::new();
    let mut details = Vec::new();
    for (input, error) in inputs.iter().zip(&query_errors) {
        if let Some(error) = error
            && seen.insert(&input.layer)
            && details.len() < 5
        {
            details.push(NoticeText::format("{layer}: {error}", [("layer", input.layer.clone().into()), ("error", error.clone().into())]));
        }
    }
    if let Some(notice) = NoticeText::unreadable_queries(seen.len(), details) {
        s.notify_loss(rustgis_data::loss::LossCode::AssumedNoQuery, notice);
    }
    Ok(json!({"errors": n, "first": out, "incomplete": incomplete}))
}

/// Resolves the first named relationship, or all relationships, for both-direction selection.
fn related_relationships(input: &impl super::InputSource, p: &Json) -> Result<Vec<Relationship>, String> {
    let context = input.input_context();
    let s = &context;
    Ok(match ps(p, "name") {
        Some(n) => vec![
            s.map()
                .editing
                .relationships
                .iter()
                .find(|r| r.name.eq_ignore_ascii_case(n))
                .cloned()
                .ok_or_else(|| format!("no relationship '{n}'"))?,
        ],
        None => s.map().editing.relationships.clone(),
    })
}

/// Removal consumes no endpoints; creation binds both actual feature-layer names.
fn relationship_inputs(input: &super::InputContext<'_>, p: &Json) -> Result<super::Inputs, String> {
    let s = input;
    if b(p, "remove") == Some(true) {
        return Ok(super::Inputs::layers(std::iter::empty()));
    }
    let names = relationship_names(p)?;
    super::Inputs::named(s.map(), names)
}
/// Parses the required origin and destination names shared with relationship creation.
fn relationship_names(p: &Json) -> Result<[&str; 2], String> {
    Ok([ps(p, "origin").ok_or("origin is required")?, ps(p, "destination").ok_or("destination is required")?])
}
/// Binds the existing endpoints visited by the same stored relationship selection.
fn related_inputs(input: &super::InputContext<'_>, p: &Json) -> Result<super::Inputs, String> {
    let s = input;
    let relationships = related_relationships(input, p)?;
    Ok(super::Inputs::layers(
        relationships.iter().flat_map(|r| [&r.origin, &r.destination]).filter_map(|n| s.map().layer_by_name(n)).map(|l| (s.map(), l)),
    ))
}
/// Binds only the endpoints of a rule being added.
fn topology_inputs(input: &super::InputContext<'_>, p: &Json) -> Result<super::Inputs, String> {
    let s = input;
    let names = topology_add_names(p)?;
    super::Inputs::named(s.map(), names)
}
/// Only a covered-by rule consumes a second layer named by.
fn topology_add_names(p: &Json) -> Result<Vec<&str>, String> {
    let Some(add) = p.get("add") else { return Ok(Vec::new()) };
    let mut names = vec![add.get("layer").and_then(Json::as_str).ok_or("layer is required")?];
    if add.get("rule").and_then(Json::as_str) == Some("mustBeCoveredBy") {
        names.push(add.get("by").and_then(Json::as_str).ok_or("by is required")?);
    }
    Ok(names)
}
/// Binds the stored rule endpoints that validation can actually find.
fn validation_inputs(input: &super::InputContext<'_>, _: &Json) -> Result<super::Inputs, String> {
    let s = input;
    let names = s.map().editing.topology.iter().flat_map(|r| {
        let mut names = vec![r.layer()];
        if let TopologyRule::MustBeCoveredBy { by, .. } = r {
            names.push(by.as_str());
        }
        names
    });
    Ok(super::Inputs::layers(names.filter_map(|n| s.map().layer_by_name(n)).map(|l| (s.map(), l))))
}

/// Finds the literal raster surface used for elevation validation and sampling.
fn surface_layer<'a>(input: &'a impl super::InputSource, name: &str) -> Option<&'a rustgis_map::Layer> {
    let context = input.input_context();
    let s = &context;
    s.map().layer_by_name(name).filter(|l| l.is_raster())
}
/// The literal surface selector shared by the executor and dependency planning.
fn surface_name(p: &Json) -> Result<&str, String> {
    ps(p, "surface").ok_or("surface (a raster layer) is required".into())
}
/// Only surface mode consumes a layer; constant and none are parameter-only.
fn elevation_inputs(input: &super::InputContext<'_>, p: &Json) -> Result<super::Inputs, String> {
    let name = if ps(p, "mode") == Some("surface") { Some(surface_name(p)?) } else { None };
    super::Inputs::named(input.map(), name)
}
/// Only new rows sample the stored elevation surface; ordinary attribute edits do not.
pub(crate) fn new_feature_inputs(input: &super::InputContext<'_>, p: &Json) -> Result<super::Inputs, String> {
    let s = input;
    // A row of a standalone table: the table, with no surface to read (it has no geometry).
    if p.get("table").is_some_and(|t| !t.is_null()) && p.get("layer").is_none_or(Json::is_null) {
        let id = s.project.tables.get(s.table_index(p)?).map(|t| t.id).ok_or("no such table")?;
        let mut inputs = super::Inputs::layers(std::iter::empty());
        inputs.tables.push(id);
        return Ok(inputs);
    }
    let mut inputs = super::Inputs::primary(s, p)?;
    include_new_feature_surface(input, &mut inputs);
    Ok(inputs)
}

/// Every new feature may sample the configured elevation raster, even in a newly created layer.
pub(super) fn include_new_feature_surface(input: &super::InputContext<'_>, inputs: &mut super::Inputs) {
    if let Elevation::Surface(name) = &input.map().editing.settings.elevation {
        inputs.layers.extend(surface_layer(input, name).map(|l| (input.map().instance_id(), l.id)));
        inputs.state = json!({"surface":name});
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1354, #5280: a loop around a pole with no side to read (a ring along 0.3° N all the way
    /// round) has no `$area`, and applying a style labeling by it says why, though its box
    /// reaches neither pole: the layer, wider than 180° of longitude, is counted off the window
    /// thread. A loop with a side to read says nothing.
    #[test]
    fn a_refused_loop_under_an_area_label_is_said() {
        let said = |lat: f64| {
            let ring: Vec<rustgis_geom::Coord> =
                (0..12).map(|i| rustgis_geom::Coord::new(-30.0 * f64::from(i), lat)).chain([rustgis_geom::Coord::new(0.0, lat)]).collect();
            let mut ds = rustgis_data::Dataset::new("Band", rustgis_data::GeometryType::Polygon, vec![]);
            ds.push(Some(rustgis_data::Geometry::Polygon(vec![vec![ring]])), vec![]);
            let mut s = crate::Session::new(crate::Project::default());
            let id = s.map_mut().add_dataset(ds);
            s.run("style.new", &serde_json::json!({"layer": id, "name": "by area"})).unwrap();
            s.project.styles[0].labels.default.by.text = Some("$area".into());
            // Its box known, as once drawn: it reaches neither pole.
            let _ = s.map().layer(id).map(rustgis_map::Layer::extent);
            let params = serde_json::json!({"layer": id, "name": "by area"});
            assert!(measures_ambiguous_areas(&s, "style.apply", &params));
            let mark = s.notice_mark();
            let ahead = crate::cmd::reads::read_ahead(&mut s, "style.apply", &params).unwrap();
            let done = ahead.run(&rustgis_analysis::control::Control::stoppable()).unwrap();
            crate::cmd::reads::read_land(&mut s, done).unwrap();
            s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("area is ambiguous")).collect::<Vec<_>>()
        };
        let refused = said(0.3);
        assert!(refused.len() == 1 && refused[0].contains("Band") && refused[0].contains("1 ring(s) in 1 feature(s)"), "{refused:?}");
        assert_eq!(said(80.0), Vec::<String>::new());
    }

    /// #4701: a gaps rule stopped by its layer's split limit says which limit it met, that no gaps
    /// listed doesn't mean the layer has none, and how to get a complete check.
    #[test]
    fn a_gaps_rule_stopped_at_the_split_limit_says_why_and_what_to_do() {
        let note = split_limit_note(&["Must Not Have Gaps on 'Parcels'".to_string()]);
        assert!(matches!(note, crate::notice_text::NoticeText::Format { .. }), "the notice is kept translatable");
        let note = note.english();
        assert!(note.starts_with("1 topology rule(s) stopped before looking for gaps"), "{note}");
        assert!(note.contains("more than 8 million splits"), "{note}");
        assert!(note.contains("Must Not Have Gaps on 'Parcels'"), "{note}");
        assert!(note.contains("doesn't mean there are none"), "{note}");
        assert!(note.contains("filter or clip"), "{note}");
    }

    /// #4701: which notice explains an incomplete rule. One stopped only by the split limit gets the
    /// split-limit notice alone; one that also left features out gets both, so neither is lost.
    #[test]
    fn an_incomplete_rule_is_explained_by_the_right_notices() {
        let checked =
            |complete, skipped, split_limited| rustgis_analysis::topology::Checked { errors: Vec::new(), complete, skipped, split_limited };
        // (general notice, split-limit notice)
        assert_eq!(incomplete_notices(&checked(true, 0, false), false), (false, false));
        assert_eq!(incomplete_notices(&checked(false, 0, false), false), (true, false));
        assert_eq!(incomplete_notices(&checked(false, 0, true), false), (false, true));
        assert_eq!(incomplete_notices(&checked(false, 2, true), false), (true, true));
        assert_eq!(incomplete_notices(&checked(false, 0, true), true), (true, true));
        assert_eq!(incomplete_notices(&checked(true, 1, false), false), (true, false));
        assert_eq!(incomplete_notices(&checked(true, 0, false), true), (true, false));
    }

    #[test]
    fn a_held_layers_topology_read_ahead_is_still_current() {
        let ring = |x: f64| {
            vec![vec![
                Coord::new(x, 48.7),
                Coord::new(x + 0.01, 48.7),
                Coord::new(x + 0.01, 48.71),
                Coord::new(x, 48.71),
                Coord::new(x, 48.7),
            ]]
        };
        let mut errors = Vec::new();
        for crs in [rustgis_data::raster::Crs::LonLat, rustgis_data::raster::Crs::Epsg(32632)] {
            let mut ds = rustgis_data::Dataset::new("Parcels", GeometryType::Polygon, vec![]);
            // Two overlapping squares.
            ds.push(Some(Geometry::Polygon(vec![ring(11.5)])), vec![]);
            ds.push(Some(Geometry::Polygon(vec![ring(11.505)])), vec![]);
            ds.hold_in(crs).unwrap();
            let mut s = Session::new(crate::Project::default());
            s.map_mut().add_dataset(ds);
            s.run("topology.rules", &json!({"add": {"rule": "mustNotOverlap", "layer": "Parcels"}})).unwrap();
            let (ahead, now) = (topology_checks(&s), topology_checks(&s));
            assert!(same_topology(&ahead, &now), "{crs:?}");
            let found = check_topology(&ahead, 1.0).unwrap();
            errors.push(found.errors.len());
        }
        assert_eq!(errors[0], errors[1]);
        assert!(errors[0] > 0, "the overlap is found");
    }

    /// A held layer with an error at a place that can't be given in longitude/latitude (checked in
    /// its own system, #2032 C2e-5) keeps it with no place, counted, under the layer's map name;
    /// a covering layer the checked one's system can't hold is checked in longitude/latitude,
    /// where its feature with no place there is left out, named as that layer as the map has it,
    /// and the rule is said to be incomplete (#2032 C2f-4b-1c).
    #[test]
    fn a_topology_check_names_what_it_cant_place_by_the_maps_names() {
        let held = |name: &str, kind: GeometryType, far: bool| {
            let mut ds = rustgis_data::Dataset::new(name, kind, vec![]);
            ds.hold_in(rustgis_data::raster::Crs::Epsg(32632)).unwrap();
            // Far beyond any place UTM 32N holds, or in it.
            let (x, y) = if far { (1e12, 1e12) } else { (500_000.0, 5_400_000.0) };
            let ring = vec![Coord::new(x, y), Coord::new(x + 10.0, y), Coord::new(x + 10.0, y + 10.0), Coord::new(x, y)];
            let shape = match kind {
                GeometryType::Polygon => Geometry::Polygon(vec![vec![ring]]),
                GeometryType::Point => Geometry::Point(Coord::new(x, y)),
                // Open, so its ends dangle there.
                _ => Geometry::Line(vec![ring[..3].to_vec()]),
            };
            ds.push(Some(shape), vec![]);
            ds
        };
        let mut s = Session::new(crate::Project::default());
        s.map_mut().add_dataset(held("Parcels", GeometryType::Polyline, true));
        // A checked layer whose map name isn't its data's (a name taken on a clash).
        s.map_mut().layers.iter_mut().find(|l| l.name == "Parcels").unwrap().name = "Parcels (2)".into();
        s.map_mut().editing.topology = vec![TopologyRule::MustNotHaveDangles { layer: "Parcels (2)".into() }];
        let checked = check_topology(&topology_checks(&s), 1.0).unwrap();
        assert_eq!(checked.errors.len(), 2, "both ends dangle");
        assert!(checked.errors.iter().all(|e| e.layer == "Parcels (2)" && !e.lon.is_finite()), "{:?}", checked.errors);
        assert_eq!(checked.unlocated, 2);

        let mut s = Session::new(crate::Project::default());
        s.map_mut().add_dataset(held("Cities", GeometryType::Point, false));
        // In UTM 33N, which UTM 32N can't hold there: the rule is checked in longitude/latitude.
        let mut countries = held("Countries", GeometryType::Polygon, true);
        countries.held_in = rustgis_data::raster::Crs::Epsg(32633);
        s.map_mut().add_dataset(countries);
        // A covering layer whose map name isn't its data's.
        s.map_mut().layers.iter_mut().find(|l| l.name == "Countries").unwrap().name = "Borders".into();
        s.map_mut().editing.topology = vec![TopologyRule::MustBeCoveredBy { layer: "Cities".into(), by: "Borders".into() }];
        let checked = check_topology(&topology_checks(&s), 1.0).unwrap();
        assert_eq!(checked.unplaced, vec!["Must Be Covered By on 'Cities': 1 feature(s) of 'Borders'".to_string()]);
        assert_eq!(checked.incomplete.len(), 1);
        assert_eq!(checked.errors.len(), 1, "the city, its covering polygon left out");
    }

    #[test]
    fn a_center_is_found_within_the_commands_budget() {
        // A line at 89.9°N whose ten edges each span 170° of longitude: 340 half-degree stretches
        // each, out of the budget; with none left, each edge is weighed in one, and a center is
        // still found.
        let line = Geometry::Line(vec![(0..=10).map(|i| Coord::new(if i % 2 == 0 { 0.0 } else { 170.0 }, 89.9)).collect()]);
        let mut steps = CenterSteps::new();
        assert!(plane_at([&line], &mut steps).is_some());
        assert_eq!(CENTER_STEPS_TOTAL - steps.left, 10 * 340);
        assert_eq!(steps.coarse, 0);
        let mut steps = CenterSteps { left: 0, coarse: 0 };
        assert!(plane_at([&line], &mut steps).is_some() && steps.left == 0);
        assert_eq!(steps.coarse, 10);
    }

    #[test]
    fn a_center_says_when_its_steps_run_out() {
        // A line at 89.9°N of 3,000 edges, each 340 half-degree stretches: the million run out in
        // the 2,942nd, and the 59 after it are weighed in one, which is counted; ten edges are not.
        let zigzag =
            |edges: usize| Geometry::Line(vec![(0..=edges).map(|i| Coord::new(if i % 2 == 0 { 0.0 } else { 170.0 }, 89.9)).collect()]);
        let mut steps = CenterSteps::new();
        assert!(plane_at([&zigzag(3_000)], &mut steps).is_some());
        assert_eq!(steps.coarse, 59);
        let mut steps = CenterSteps::new();
        assert!(plane_at([&zigzag(10)], &mut steps).is_some());
        assert_eq!(steps.coarse, 0);
    }

    #[test]
    fn a_tiny_move_on_the_ground_doesnt_turn() {
        for (dx, dy) in [(1e-12, 0.0), (1e-9, 1e-9), (0.0, -1e-12)] {
            let (_, _, turn) = ground_move(Coord::new(30.0, 88.0), dx, dy);
            assert!(turn.abs() < 1e-9, "{dx} {dy}: {turn}");
        }
    }

    #[test]
    fn a_vertex_is_one_key_however_its_longitude_is_written() {
        let key = |x: f64, y: f64| vertex_key(Coord::new(x, y));
        assert_eq!(key(180.0, -87.0), key(-180.0, -87.0));
        assert_eq!(key(0.0, 86.0), key(-0.0, 86.0));
        assert_eq!(key(370.0, 86.0), key(10.0, 86.0));
        assert_eq!(key(190.1, 86.0), key(-169.9, 86.0));
        assert_eq!(key(370.1, 86.0), key(10.1, 86.0));
        assert_eq!(key(36_000_000_010.0, 86.0), key(10.0, 86.0));
        assert_eq!(key(-1e-20, 86.0), key(0.0, 86.0));
        assert_eq!(key(10.0, 90.0), key(200.0, 90.0));
        assert_eq!(key(10.0, 90.0), key(200.0, 89.999_999_95));
        assert_ne!(key(10.0, 86.0), key(11.0, 86.0));
    }

    #[test]
    fn a_hole_lands_in_its_shell_however_far_the_shell_goes() {
        // A box at 86°N to 87°N with a hole, whose corner a feature moved before placed a turn
        // east: the shell follows it there, and the hole comes with the shell.
        let c = Coord::new;
        let shell = vec![c(10.0, 86.0), c(15.0, 86.0), c(15.0, 87.0), c(10.0, 87.0), c(10.0, 86.0)];
        let hole = vec![c(11.0, 86.2), c(11.0, 86.8), c(14.0, 86.8), c(14.0, 86.2), c(11.0, 86.2)];
        let plane = Aeqd::new(c(12.5, 86.5));
        let mut placed = HashMap::new();
        placed.insert(vertex_key(c(10.0, 86.0)), c(370.0, 86.0));
        let moved = polar_transform(&Geometry::Polygon(vec![vec![shell, hole]]), (&plane, &plane), Some(&mut placed), |p| p);
        let Ok(Geometry::Polygon(p)) = moved else { panic!("{moved:?}") };
        let span = |r: &[Coord]| r.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), c| (lo.min(c.x), hi.max(c.x)));
        let ((slo, shi), (hlo, hhi)) = (span(&p[0][0]), span(&p[0][1]));
        assert!(slo > 369.0 && slo < hlo && hhi < shi, "{p:?}");
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "the test checks the split's search on the sphere it uses")]
    fn a_split_searches_a_segment_within_its_budget() {
        // From 89°N on 0°, along 88°N from 30°W to 30°E: searched, its nearest point is on 0°, a
        // kilometer nearer than its ends, and the search takes a few dozen of the budget; with
        // too few left, the nearer end stands for it, and the steps note how near the segment
        // might come (no nearer than the point found, nor than half its ends' distances less its
        // length).
        let c = Coord::new;
        let (at, a, b) = (c(0.0, 89.0), c(-30.0, 88.0), c(30.0, 88.0));
        let ends = (haversine_m(at, a), haversine_m(at, b));
        let mut steps = SplitSteps { left: 1_000, floor: f64::INFINITY };
        let (d, q, t) = nearest_on_ground(at, (a, b), ends, f64::INFINITY, &mut steps).unwrap();
        assert!(
            q.x.abs() < 1e-6
                && (t - 0.5).abs() < 1e-6
                && d < ends.0 - 1_000.0
                && (900..990).contains(&steps.left)
                && steps.floor.is_infinite(),
            "{q:?} {d} {t} {}",
            steps.left
        );
        let mut steps = SplitSteps { left: 5, floor: f64::INFINITY };
        assert_eq!(nearest_on_ground(at, (a, b), ends, f64::INFINITY, &mut steps), Some((ends.0, a, 0.0)));
        assert!(steps.left == 5 && steps.floor <= d && steps.floor < ends.0, "{}", steps.floor);
        // Nor is a segment missing a coordinate measured.
        assert_eq!(nearest_on_ground(at, (c(f64::NAN, 88.0), b), (f64::NAN, ends.1), f64::INFINITY, &mut steps), None);
    }

    #[test]
    fn points_moved_with_lines_dont_pull_their_center() {
        // A line's center is its edges' wherever points selected with it are.
        let c = Coord::new;
        let line = Geometry::Line(vec![vec![c(0.0, 86.0), c(10.0, 86.0)]]);
        let points = Geometry::MultiPoint(vec![c(90.0, 88.0), c(100.0, 88.0)]);
        let (mut a, mut b) = (CenterSteps::new(), CenterSteps::new());
        assert_eq!(plane_at([&line, &points], &mut a), plane_at([&line], &mut b));
    }
}
