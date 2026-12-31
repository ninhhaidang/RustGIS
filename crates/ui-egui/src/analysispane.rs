//! The Workflows pane (the Analyze tab's workflows, raster functions and models) and the Script
//! pane (commands run from text). Map clicks fill in points where a workflow needs them.

use egui::{Ui, vec2};
use rustgis_engine::data::raster::Crs;
use serde_json::{Value, json};

use crate::RustGisApp;
use crate::theme::{Tokens, semibold};

/// The purpose of a Georeference control point pick.
pub(crate) const GCP_PURPOSE: &str = "gcp";

/// What the next map clicks are for, and the points so far.
#[derive(Clone, Debug, Default)]
pub struct Pick {
    pub purpose: &'static str,
    pub needed: usize,
    pub points: Vec<rustgis_engine::geom::Coord>,
}

/// A new system for the table's points, with what goes with it once the user answers.
#[derive(Clone, Debug)]
struct CrsChange {
    to: Crs,
    /// The map's own system was picked: it is followed, not fixed.
    follow: bool,
    /// The transformation to set once the change is made (Shift and scale only takes degrees).
    then_transform: Option<String>,
}

/// The systems a layer holds its coordinates in and was read in, and the project's.
type LayerSystems =
    (rustgis_engine::data::raster::Crs, Option<rustgis_engine::data::raster::Crs>, Option<rustgis_engine::data::raster::Crs>);

/// The pixel grid of a raster: its size, its pixels in the file's, and where it lies.
type Grid = (rustgis_engine::data::raster::SampleGrid, (f64, f64), (f64, f64), rustgis_engine::data::raster::GeoTransform);

/// The map, layer instance and pixel grid an image point was clicked on.
type PickedOn = (u64, Option<u64>, Option<Grid>);

/// The pixels a layer held when an image point was clicked on it: each load's are its own.
type PickedPixels = std::sync::Weak<rustgis_engine::data::raster::Raster>;

mod georefpoints;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use georefpoints::ask_about as ask_about_points_file;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use georefpoints::cancelled as georef_points_cancelled;
pub use georefpoints::confirm_georef_load;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use georefpoints::open_path as georef_points_path;
pub(crate) use georefpoints::picked as georef_points_picked;

/// A table the points are in: whose they are, the raster the section works on, as (map, layer) instance ids, and the map
/// itself (one with no raster has no other identity), so another layer, a project replaced or a raster removed is another
/// table.
type GeorefTable = (Option<(u64, u64)>, Option<(u64, u64)>, u64);

/// The Georeference table: whether each point is used, and its column, row, x and y as typed.
type GeorefRows = Vec<(bool, [String; 4])>;

/// How many steps of the control points table each of Undo and Redo keeps (#6411).
const GEOREF_HISTORY_STEPS: usize = 50;

/// How many bytes the rows the steps hold on their own may take, with what is typed in them: a table can hold more than the
/// 1000 points the fit takes (Add Row, a pick, a long value pasted in a cell), so a count of steps alone doesn't bound it.
const GEOREF_HISTORY_BYTES: usize = 8 << 20;

/// A point of the table, shared by the steps that hold it as it is: a step costs the rows that changed, not the table.
type SharedRow = std::sync::Arc<(bool, [String; 4])>;

/// What a row takes of memory: the row itself and what is typed in it.
fn row_bytes(row: &SharedRow) -> usize {
    size_of::<(bool, [String; 4])>() + row.1.iter().map(String::capacity).sum::<usize>()
}

/// What the control points table was at a moment (#6411): the rows with the system they are in, the layer that owns them, the
/// transformation chosen and the system new points are typed in. Undo and Redo bring all of it back, but for the transformation:
/// that comes back only for a step whose own change altered it (a load, Convert Points); one chosen on its own since stays.
#[derive(Clone)]
struct GeorefStep {
    rows: Vec<SharedRow>,
    crs: Option<Crs>,
    owner: Option<(u64, u64)>,
    transform: String,
    /// The system chosen for points to come (the Points system list).
    crs_pref: Option<Crs>,
    transform_moved: bool,
    /// Whether this step's own change altered the system for points to come (a load); one chosen on its own since stays.
    pref_moved: bool,
}

impl GeorefStep {
    /// The table as it is, sharing the rows `old` holds that are still the same at its ends.
    fn of(w: &Workflow, old: &[SharedRow]) -> Self {
        let rows = &w.georef;
        let head = old.iter().zip(rows).take_while(|(a, b)| ***a == **b).count();
        let room = old.len().min(rows.len()) - head;
        let tail = old.iter().rev().zip(rows.iter().rev()).take(room).take_while(|(a, b)| ***a == **b).count();
        let rows = rows
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let from_end = rows.len() - i;
                let same = if i < head {
                    old.get(i)
                } else if from_end <= tail {
                    old.len().checked_sub(from_end).and_then(|j| old.get(j))
                } else {
                    None
                };
                same.cloned().unwrap_or_else(|| SharedRow::new(row.clone()))
            })
            .collect();
        Self {
            rows,
            crs: w.georef_table_crs,
            owner: w.georef_owner,
            transform: w.transform.clone(),
            crs_pref: w.georef_crs_pref,
            transform_moved: false,
            pref_moved: false,
        }
    }

    /// The same table with `text` in the cell `(row, col)`, or none if that is what the cell holds or it isn't there.
    fn with_cell(&self, (row, col): (usize, usize), text: &str) -> Option<Self> {
        let old = self.rows.get(row).filter(|r| r.1.get(col).is_some_and(|c| c != text))?;
        let mut changed = (**old).clone();
        *changed.1.get_mut(col)? = text.to_string();
        let mut step = self.clone();
        *step.rows.get_mut(row)? = SharedRow::new(changed);
        Some(step)
    }

    fn holds(&self, rows: &GeorefRows) -> bool {
        self.rows.len() == rows.len() && self.rows.iter().zip(rows).all(|(a, b)| **a == *b)
    }

    /// The cell that is the only difference from `rows`, when one is: a cell being typed in is a change of this kind.
    fn lone_cell(&self, rows: &GeorefRows) -> Option<(usize, usize)> {
        if self.rows.len() != rows.len() {
            return None;
        }
        let mut differing = self.rows.iter().zip(rows).enumerate().filter(|(_, (a, b))| ***a != **b);
        let (row, (a, b)) = differing.next()?;
        let mut cols = (0..4).filter(|c| a.1[*c] != b.1[*c]);
        let col = cols.next()?;
        (differing.next().is_none() && cols.next().is_none() && a.0 == b.0).then_some((row, col))
    }
}

/// The steps Undo and Redo move the control points table through (#6411). `base` is the table as of the last frame that found it
/// settled: the next change is the step that pushes it.
#[derive(Default)]
struct GeorefHistory {
    base: Option<GeorefStep>,
    undo: Vec<GeorefStep>,
    redo: Vec<GeorefStep>,
    /// The cell being typed in and what it holds, while its edit is not yet a step: if something else changes the table
    /// before the cell lets go, the typing is a step of its own.
    typed: Option<TypedCell>,
    /// A load or Convert Points made the change of system or transformation of this frame: a step even if no row changed.
    operation: bool,
    /// Older steps were let go for the step or byte limit.
    dropped: bool,
}

/// A cell being typed in, as of the last frame it was: what it held, and the system and layer of the table then, which the step of
/// its edit has when something else changes the table before the cell lets go.
struct TypedCell {
    cell: (usize, usize),
    text: String,
    crs: Option<Crs>,
    owner: Option<(u64, u64)>,
}

impl GeorefHistory {
    /// What the steps hold on their own: the rows no other step or the table has, and the lists.
    fn bytes(&self) -> usize {
        let mut seen = std::collections::HashSet::new();
        if let Some(base) = &self.base {
            seen.extend(base.rows.iter().map(std::sync::Arc::as_ptr));
        }
        let mut bytes = 0;
        for step in self.undo.iter().chain(&self.redo) {
            bytes += step.rows.capacity() * size_of::<SharedRow>() + step.transform.capacity();
            bytes += step.rows.iter().filter(|r| seen.insert(std::sync::Arc::as_ptr(r))).map(row_bytes).sum::<usize>();
        }
        bytes
    }

    /// Whether a step, or the base, was typed for a layer other than `owner`: Undo would switch the section back to it.
    fn has_other_owner(&self, owner: Option<(u64, u64)>) -> bool {
        self.undo.iter().chain(&self.redo).chain(self.base.as_ref()).any(|s| s.owner.is_some_and(|o| Some(o) != owner))
    }

    /// Keeps a step each way, the oldest going first past the step limit, and says so when one went.
    fn push(&mut self, redo: bool, step: GeorefStep) {
        let steps = if redo { &mut self.redo } else { &mut self.undo };
        steps.push(step);
        if steps.len() > GEOREF_HISTORY_STEPS {
            steps.remove(0);
            self.dropped = true;
        }
    }

    /// Lets steps go while what they hold on their own is past the byte limit. Called once the base is the table that stays:
    /// the rows a step shares with it are the table's, not the history's. Only the farthest step of a stack can go (a middle
    /// one would make Undo or Redo jump over a change), the one that frees more when only one of them holds the big rows.
    fn fit(&mut self) {
        let mut bytes = self.bytes();
        if bytes <= GEOREF_HISTORY_BYTES {
            return;
        }
        // Counted once for the whole pass: how many steps hold each row, and which rows are the table's.
        let table: std::collections::HashSet<_> = self.base.iter().flat_map(|s| &s.rows).map(std::sync::Arc::as_ptr).collect();
        let mut owners = std::collections::HashMap::new();
        for row in self.undo.iter().chain(&self.redo).flat_map(|s| &s.rows) {
            *owners.entry(std::sync::Arc::as_ptr(row)).or_insert(0usize) += 1;
        }
        let alone = |step: Option<&GeorefStep>, owners: &std::collections::HashMap<_, usize>| -> usize {
            let rows = step.map_or(&[][..], |s| &s.rows[..]);
            rows.iter()
                .filter(|r| owners.get(&std::sync::Arc::as_ptr(r)) == Some(&1) && !table.contains(&std::sync::Arc::as_ptr(r)))
                .map(row_bytes)
                .sum()
        };
        while bytes > GEOREF_HISTORY_BYTES {
            let from_redo = self.undo.is_empty() || alone(self.redo.first(), &owners) > alone(self.undo.first(), &owners);
            let steps = if from_redo { &mut self.redo } else { &mut self.undo };
            if steps.is_empty() {
                break;
            }
            let step = steps.remove(0);
            self.dropped = true;
            bytes = bytes.saturating_sub(step.rows.capacity() * size_of::<SharedRow>() + step.transform.capacity());
            for row in &step.rows {
                let ptr = std::sync::Arc::as_ptr(row);
                if let Some(n) = owners.get_mut(&ptr) {
                    *n -= 1;
                    if *n == 0 && !table.contains(&ptr) {
                        bytes = bytes.saturating_sub(row_bytes(row));
                    }
                }
            }
        }
    }
}

/// Once a frame, after the table's owner and system are settled: a change of the rows, not typed into a cell right now, is one
/// step (#6411), whoever made it (a remove, a pick, a drag, a load). A change of the system, the owner or the transformation
/// alone is no step (but for a load or Convert Points): the base follows it, so the next step keeps what was true just before it.
/// A system chosen over points typed (Keep Numbers) ends the history: the steps' numbers were read in the other one.
fn georef_record(w: &mut Workflow) {
    let Some(mut base) = w.georef_history.base.take() else {
        // The table as it is now is the baseline: a load of this frame is already in it, so it is no step.
        w.georef_history.operation = false;
        w.georef_history.base = Some(GeorefStep::of(w, &[]));
        return;
    };
    let operation = std::mem::take(&mut w.georef_history.operation);
    let (system_moved, transform_moved) = (base.crs != w.georef_table_crs, base.transform != w.transform);
    let one = base.lone_cell(&w.georef);
    let typing = w.georef_typing.filter(|t| Some(*t) == one);
    if base.holds(&w.georef) && !(operation && (system_moved || transform_moved)) {
        let h = &mut w.georef_history;
        h.typed = None;
        if system_moved && base.crs.is_some() && w.georef_table_crs.is_some() && !w.georef.is_empty() {
            let now = GeorefStep::of(w, &base.rows);
            w.georef_history = GeorefHistory { base: Some(now), ..GeorefHistory::default() };
            return;
        }
        if transform_moved {
            // A transformation chosen on its own stays through Undo and Redo of any step before it.
            h.undo.iter_mut().chain(&mut h.redo).for_each(|s| s.transform_moved = false);
        }
        if base.crs_pref != w.georef_crs_pref {
            // So does a system chosen for points to come.
            h.undo.iter_mut().chain(&mut h.redo).for_each(|s| s.pref_moved = false);
        }
        (base.crs, base.owner, base.transform, base.crs_pref) =
            (w.georef_table_crs, w.georef_owner, w.transform.clone(), w.georef_crs_pref);
        h.base = Some(base);
    } else if let Some(cell) = typing {
        // Typing in a cell is one step, taken when the cell lets go.
        let h = &mut w.georef_history;
        let (crs, owner) = (w.georef_table_crs, w.georef_owner);
        let text = w.georef.get(cell.0).and_then(|r| r.1.get(cell.1));
        let kept = |k: &TypedCell| k.cell == cell && Some(&k.text) == text && (k.crs, k.owner) == (crs, owner);
        if let Some(text) = text.filter(|_| !h.typed.as_ref().is_some_and(kept)) {
            h.typed = Some(TypedCell { cell, text: text.clone(), crs, owner });
        }
        h.base = Some(base);
    } else {
        let now = GeorefStep::of(w, &base.rows);
        let h = &mut w.georef_history;
        // Any change ends Redo, before the pushes below count the bytes the steps hold.
        h.redo.clear();
        // The cell was typed in, and something else changed the table before it let go: the typing is a step of its own.
        let mut before = base;
        let mut held = None;
        if let Some(edit) = h.typed.take().filter(|k| one != Some(k.cell))
            && let Some(mut typed) = before.with_cell(edit.cell, &edit.text)
        {
            (typed.crs, typed.owner) = (edit.crs, edit.owner);
            h.push(false, std::mem::replace(&mut before, typed));
            // The keyboard moved to another cell in this very frame and typed there: that cell's edit is the one going on, and
            // the table with the first cell's edit is its baseline, so the whole edit of the cell is one step.
            held = w.georef_typing.filter(|t| Some(*t) == before.lone_cell(&w.georef));
        }
        // Points typed for another layer than the steps' (the table was emptied in between, so the owner never moved from one
        // layer to the other): Undo would switch the section back over them.
        let other = |s: &GeorefStep| s.owner.zip(now.owner).is_some_and(|(a, b)| a != b);
        if other(&before) || h.undo.iter().chain(&h.redo).any(other) {
            *h = GeorefHistory::default();
            h.base = Some(now);
        } else if let Some(cell) = held {
            let (crs, owner) = (w.georef_table_crs, w.georef_owner);
            h.typed = w.georef.get(cell.0).and_then(|r| r.1.get(cell.1)).map(|text| TypedCell { cell, text: text.clone(), crs, owner });
            h.base = Some(before);
        } else {
            before.transform_moved = before.transform != now.transform;
            before.pref_moved = before.crs_pref != now.crs_pref;
            h.push(false, before);
            h.base = Some(now);
        }
        h.fit();
    }
}

/// Whether Undo and Redo of the control points table can act now: a change not yet taken counts for Undo, and takes Redo away
/// (taking it ends Redo); a question that is up holds both back.
fn georef_can_step(w: &Workflow) -> [bool; 2] {
    let h = &w.georef_history;
    let pending = h.base.as_ref().is_some_and(|b| !b.holds(&w.georef));
    [!h.undo.is_empty() || pending, !h.redo.is_empty() && !pending].map(|has| has && !w.georef_asking())
}

/// `ui.georeference.undoPoints` and `ui.georeference.redoPoints`: the buttons' own mutation, for the surfaces that have no button
/// (#6411). Refused, with the reason, while the Imagery extension is off (its section is hidden, though its table and history stay),
/// while a question is up, when there is nothing to step, or when the step can't be brought back.
pub(crate) fn step_points(app: &mut RustGisApp, redo: bool) -> Result<(), String> {
    if let Some(why) = section_blocked(&app.session, "georeference") {
        return Err(why);
    }
    if app.workflow.georef_asking() {
        return Err(tl!("Answer the question in the Georeference section first").to_string());
    }
    if !georef_can_step(&app.workflow)[usize::from(redo)] {
        return Err(if redo { tl!("Nothing to redo in the points table") } else { tl!("Nothing to undo in the points table") }.to_string());
    }
    georef_step(app, redo)
}

/// [`georef_step`] for the tests, which look at the table and the pane's error, not at the answer.
#[cfg(test)]
fn georef_step_back(app: &mut RustGisApp, redo: bool) {
    let _ = georef_step(app, redo);
}

/// Undo (`redo` false) or Redo of the control points table, one step (#6411). A step whose layer is gone, or that would put points
/// of a projected system under Shift and scale only, isn't brought back: the reason is the pane's error and the answer's.
fn georef_step(app: &mut RustGisApp, redo: bool) -> Result<(), String> {
    app.workflow.georef_typing = None;
    georef_record(&mut app.workflow);
    let w = &app.workflow;
    let Some(step) = (if redo { &w.georef_history.redo } else { &w.georef_history.undo }).last() else { return Ok(()) };
    // As `georef_claim` keeps points whose layer is on another map of the project: only a layer in none is gone.
    if step.owner.is_some_and(|key| !app.session.project.maps.iter().any(|map| raster_of(map, key).is_some())) {
        let why = tl!("The layer these points were typed for is gone").to_string();
        app.workflow.error = Some(why.clone());
        return Err(why);
    }
    // Shift and scale only takes degrees: points of a projected system aren't brought back under it (a load or Convert Points
    // is asked about, and an Undo is not).
    let transform = if step.transform_moved { &step.transform } else { &w.transform };
    if georef_shift_label(transform) && step.crs.is_some_and(|crs| crs != Crs::LonLat) {
        let why = tl!(
            "Shift and scale only takes WGS 84 longitude and latitude: choose another transformation to bring back points in another system"
        )
        .to_string();
        app.workflow.error = Some(why.clone());
        return Err(why);
    }
    // A mark grabbed with the mouse still down names a row of the table as it was.
    crate::mapview::georef_mark_drag_end(app);
    let w = &mut app.workflow;
    let h = &mut w.georef_history;
    let Some(step) = (if redo { h.redo.pop() } else { h.undo.pop() }) else { return Ok(()) };
    let now = h.base.take().unwrap_or_else(|| step.clone());
    // The way back is the same change the other way: if it altered the transformation, it alters it again.
    let (moved, pref_moved) = (step.transform_moved, step.pref_moved);
    h.push(!redo, GeorefStep { transform_moved: moved, pref_moved, ..now });
    w.georef = step.rows.iter().map(|row| (**row).clone()).collect();
    (w.georef_owner, w.georef_table_crs) = (step.owner, step.crs);
    if pref_moved {
        w.georef_crs_pref = step.crs_pref;
    }
    if moved {
        w.transform = step.transform.clone();
    }
    w.georef_history.base =
        Some(GeorefStep { transform_moved: false, pref_moved: false, transform: w.transform.clone(), crs_pref: w.georef_crs_pref, ..step });
    w.georef_history.fit();
    // Rows have other numbers now: a row's pick and selection named the old ones.
    georef_end_edit(w);
    w.georef_selected = None;
    w.error = None;
    Ok(())
}

/// Once a frame, after [`georef_record`]: a table emptied has no owner, and the layer the section shows may be another than the one
/// its steps' points were typed for (the combo, Georeference…, another section's combo). Undo would switch the section back to
/// that layer over the one chosen, so choosing another layer ends the history, as moving the points to it does (#6411).
fn georef_history_layer_chosen(app: &mut RustGisApp) {
    let w = &app.workflow;
    if w.georef_owner.is_some() {
        return;
    }
    let map = app.session.map();
    let Some(key) = map.layer_by_name(&w.layer).filter(|l| l.is_raster()).map(|l| (map.instance_id(), l.instance_id())) else { return };
    if w.georef_history.has_other_owner(Some(key)) {
        georef_history_forget(&mut app.workflow);
    }
}

/// A history of another table or project: nothing of it comes back (#6411).
fn georef_history_forget(w: &mut Workflow) {
    w.georef_history = GeorefHistory::default();
}

/// How long the points, the transformation and the scan must stay as they are before the pane fits them by itself (#6267): a
/// cell being typed or a mark being dragged makes one fit, not one per key or frame.
const GEOREF_SETTLE: f64 = 0.4;

/// What the pane's automatic fit is made of: the scan's layer, the transformation chosen, the points as typed and their system.
#[derive(Clone, PartialEq)]
struct GeorefFitInputs {
    layer: String,
    transform: String,
    rows: GeorefRows,
    crs: Crs,
}

impl GeorefFitInputs {
    fn of(app: &RustGisApp) -> Self {
        Self {
            layer: app.workflow.layer.clone(),
            transform: app.workflow.transform.clone(),
            rows: app.workflow.georef.clone(),
            crs: georef_entry_crs(app),
        }
    }

    /// Whether the pane holds these inputs now, looked at without copying the table.
    fn is(&self, app: &RustGisApp) -> bool {
        let w = &app.workflow;
        self.held_by(&w.layer, &w.transform, &w.georef, georef_entry_crs(app))
    }

    /// The same, for a caller that keeps a part of the pane's state borrowed (`crs` is the points' system now).
    fn held_by(&self, layer: &str, transform: &str, rows: &GeorefRows, crs: Crs) -> bool {
        self.layer == layer && self.transform == transform && self.rows == *rows && self.crs == crs
    }
}

/// The automatic fit asked of `inputs`, and how it ended: `None` while it is made, an error when it can't be (an empty one is
/// nothing to say: no points yet, or Shift and scale only, which fits nothing).
struct GeorefAuto {
    inputs: GeorefFitInputs,
    answer: Option<Result<Value, String>>,
    /// It was stopped (Cancel, a read it waited behind, or a worker that couldn't start): it waits for a point, the layer or the points' system to change, not for
    /// another transformation.
    stopped: bool,
}

impl GeorefAuto {
    /// Whether this answer is of what the pane holds now.
    fn holds(&self, app: &RustGisApp) -> bool {
        let w = &app.workflow;
        let transform = if self.stopped { &self.inputs.transform } else { &w.transform };
        self.inputs.held_by(&w.layer, transform, &w.georef, georef_entry_crs(app))
    }
}

/// Snapshot of the map state a Georeference answer landed on: once Undo, Redo or another command
/// changes the source raster's saved fit or removes the layer the answer added, the answer's
/// residuals and RMSE are no longer the map's (#6053).
struct GeorefAnswered {
    map: u64,
    source: Option<(u64, Option<Value>)>,
    output: Option<u64>,
}

/// The Workflows pane's inputs and results.
#[derive(Default)]
pub struct Workflow {
    pub section: &'static str,
    pub layer: String,
    pub layer2: String,
    pub field: String,
    pub number: String,
    pub number2: String,
    /// The viewshed reads the nearest cell's height instead of the default between cells (bilinear).
    pub nearest_heights: bool,
    /// A route's lines join only where both end, not at any vertex they share.
    pub route_ends: bool,
    /// The field a route takes each line's level from (empty: none).
    pub route_level: String,
    pub text: String,
    pub function: String,
    /// Slope output is degrees unless the user chooses percent rise.
    pub slope_percent: bool,
    /// Terrain functions (`slope`, `aspect`, `hillshade`) measure Mercator cells on the ground row by row.
    pub terrain_ground: bool,
    pub chain: Vec<String>,
    pub format: String,
    /// The Georeference pane's transformation, one of [`GEOREF_CHOICES`]' labels (empty: the default).
    pub transform: String,
    /// The Georeference control points: whether each is used, and its column, row, x and y as typed.
    pub georef: GeorefRows,
    /// A layer Georeference… was asked for while the table held points for another: waits for the user's yes, as
    /// (map, layer) instance ids, which name a live layer whatever its reusable id or its name.
    georef_replace: Option<(u64, u64)>,
    /// Whose points the table holds, as (map, layer) instance ids: `workflow.layer` is every section's, so it
    /// can't say.
    georef_owner: Option<(u64, u64)>,
    /// The system the user chose for points not typed yet; `None` follows the map's own
    /// ([`crate::georefcrs::map_default`]). Nothing else writes it: what the transformation or the map's body forces
    /// is read from it, never stored in it.
    georef_crs_pref: Option<Crs>,
    /// The system the typed points are in: `Some` exactly while the table holds typed points, fixed when they first
    /// are, and changed only by the user's answer. The map, its body and the transformation changing don't
    /// reinterpret what was typed.
    georef_table_crs: Option<Crs>,
    /// What the «Other EPSG» box holds, and whether it shows.
    georef_crs_other: String,
    georef_crs_other_open: bool,
    /// The validation error the «Other EPSG» box last set, if it is still relevant.
    georef_crs_other_error: Option<String>,
    /// A change of the points' system asked for while the table holds typed points, with its owner: waits for the user's answer.
    georef_crs_replace: Option<(Option<(u64, u64)>, CrsChange)>,
    /// The points a file gave while the table holds typed ones: wait for the user's Replace, Add or Cancel.
    georef_loaded: Option<georefpoints::Loaded>,
    /// The tables the Load Points… pickers still waited on were opened for, by the id of each request: an answer goes to
    /// the table its request was for, and another table by then ends the load.
    georef_loads: Vec<(u64, GeorefTable)>,
    /// The id the next Load Points… request takes.
    georef_load_next: u64,
    /// The recorded owner last found absent from the project, so its answer is forgotten once per removal.
    georef_gone: Option<(u64, u64)>,
    /// The project (`Session::opened`) the table's points were typed in: another one empties the table (#5625).
    georef_project: Option<u64>,
    /// The image point of a Georeference pick that waits for its map click: where it was clicked, column, row.
    georef_image: Option<(PickedOn, PickedPixels, f64, f64)>,
    /// The row whose two points the Georeference pick is giving again (#5493): its two clicks (the image, then the map)
    /// rewrite that row instead of adding one, and then the pick ends. `None` is the pick that adds rows.
    georef_edit: Option<usize>,
    /// What Undo and Redo of the control points table bring back (#6411).
    georef_history: GeorefHistory,
    /// A cell of the table had the keyboard last frame: what is typed in it is one step, kept when it lets go.
    georef_typing: Option<(usize, usize)>,
    /// The row the user selected by clicking one of its marks (#5794).
    georef_selected: Option<usize>,
    /// A click on a mark selected a row the table may have scrolled out of view: its next drawing brings it in, once (#6381).
    georef_scroll_to_selected: bool,
    /// The scan the Move Scan toggle is on for (#5876): its map's and its layer's instance. Only while the section shows that
    /// scan and nothing waits for a click; see [`georef_move_active`].
    georef_move: Option<(u64, u64)>,
    /// What is typed in the Turn field of Move Scan and not yet applied (#5932); `None` shows the scan's own turn.
    georef_turn: Option<String>,
    /// The row the pointer is over in the table, and the row of the mark it is over on the map, as of the last frame (#5794).
    georef_hover_row: Option<usize>,
    georef_hover_mark: Option<usize>,
    /// What the latest Compare All was asked of (layer, transformation, points): its CRS note shows beside the points while the
    /// table still holds them.
    georef_fit: Option<(String, String, GeorefRows)>,
    /// The fit the pane made by itself of its points (#6267), and the inputs as of the last frame, and the time they last changed.
    georef_auto: Option<GeorefAuto>,
    georef_seen: Option<(GeorefFitInputs, f64)>,
    /// The pass of the frame in which the Georeference section was drawn: the points are in the bottom dock in that pass only, as the
    /// marks on the map are (#6340).
    georef_drawn_pass: Option<u64>,
    /// The user hid the points table under the map: the dock doesn't show it, though there are points.
    georef_table_hidden: bool,
    /// The inputs the latest Compare All, Apply or Fit To Map View was asked of: an answer that lands after they changed isn't shown.
    georef_asked: Option<GeorefFitInputs>,
    /// The latest automatic fit asked: only its answer is kept (Apply's attempts have `georef_request`, so one never drops the other).
    #[cfg(not(target_arch = "wasm32"))]
    georef_auto_request: u64,
    /// Snapshot of the map state as the answer shown landed: once Undo or another command changes
    /// the source's saved fit or removes the layer the answer produced, the answer's residuals and
    /// RMSE are no longer the map's.
    georef_answered: Option<GeorefAnswered>,
    /// The fit the active scan keeps, made again to place its file's pixels on the map (#5493): the layer's instance, the
    /// saved fit it was made from, and the placement or why it can't be made. Made once per saved fit, not per frame, as a
    /// fit of many points is not cheap.
    georef_kept: Option<(u64, Value, Result<std::sync::Arc<rustgis_engine::cmd::imagery::KeptFit>, String>)>,
    pub pick: Option<Pick>,
    pub result: Option<Value>,
    pub error: Option<String>,
    /// Only this request may replace the Similar section's pending result.
    #[cfg(not(target_arch = "wasm32"))]
    similar_request: Option<SimilarRequest>,
    #[cfg(not(target_arch = "wasm32"))]
    similar_next: u64,
    /// Only this request may replace the Network section's pending result.
    #[cfg(not(target_arch = "wasm32"))]
    route_request: Option<RouteRequest>,
    #[cfg(not(target_arch = "wasm32"))]
    route_next: u64,
    /// The Line Of Sight section's latest run: only its answer may be shown there.
    #[cfg(not(target_arch = "wasm32"))]
    sight_request: u64,
    /// The Simulation section's latest run, and whether it is still going: only its answer may be
    /// shown there.
    #[cfg(not(target_arch = "wasm32"))]
    simulate_request: (u64, bool),
    /// The latest run of the Data Engineering or Exploratory Analysis section, and while it is
    /// still going its command: only its answer may be shown there.
    #[cfg(not(target_arch = "wasm32"))]
    rows_request: (u64, Option<&'static str>),
    /// The Mensuration section's latest measurement, and whether it is still going: only its answer
    /// may be shown there.
    #[cfg(not(target_arch = "wasm32"))]
    measure_request: (u64, bool),
    /// The Georeference section's latest attempt (Compare All or Apply, a refused one too):
    /// only its answer may be shown there.
    #[cfg(not(target_arch = "wasm32"))]
    georef_request: u64,
    pub script: String,
    /// Focus the editor when the Script pane next draws, after Command Search closes.
    pub(crate) script_focus_requested: bool,
    pub script_out: Vec<(String, bool)>,
    /// The Script pane's last run, shown above its results.
    pub script_last: Option<ScriptRun>,
    /// The last run's Details window is open.
    pub script_details: bool,
    /// A script file picked with Load… in the browser or on a phone ([`script_picked`]), for
    /// [`RustGisApp::logic`] to open in the pane once the inbox is read ([`open_script`]): what
    /// keeps its undo needs the frame's context, which `open_picked` hasn't.
    pub(crate) script_picked: Option<String>,
    /// When each Script pane run under way or waiting started (seconds since 1970, and the
    /// instant), the project it was asked in ([`rustgis_engine::Session::opened`]) and the script it
    /// runs, in the order asked, for [`script_ran`] to tell as each lands: where it stopped is read
    /// in that script, whatever the box holds by then.
    script_started: std::collections::VecDeque<ScriptStart>,
    /// While [`start_script`] asks for a run: one refused as it's asked lands at once, ahead of any
    /// still running, and is the last in [`Self::script_started`], not the first.
    script_asking: bool,
    /// When the last Script pane run landed: one waiting behind it started then, not when asked.
    script_landed: Option<web_time::Instant>,
    /// The Script box's find and replace bar.
    pub(crate) script_find: crate::scriptfind::Bar,
    /// Long lines of the Script editor show as one row.
    pub(crate) script_collapse: bool,
    /// The Script editor in a window of its own.
    pub(crate) script_window: crate::detach::Detached,
    /// The project the Script pane's script, results and count are for
    /// ([`rustgis_engine::Session::opened`]); `None` until the pane first shows.
    script_project: Option<u64>,
    pub trend: TrendForm,
    /// The Spectral Analysis section's profile: the points read and charted.
    pub spectral: crate::spectralui::Spectral,
    pub selected_only: Option<bool>,
    /// The projected coordinate system the Geostatistical Wizard's surface is made in; empty: the
    /// environment's, else the projected one the layer holds its coordinates in, else the one it
    /// was read in, else degrees.
    pub crs: String,
    /// The system the Wizard's surface was last to be made in (its own, else the environment's):
    /// when it changes, the cell size typed for it is cleared.
    pub wizard_system: String,
    /// The systems the Wizard's layer holds its coordinates in and was read in, and the project's,
    /// and the one its surface is made in from them (the held one when projected,
    /// [`rustgis_engine::analysis::works_in`], else the read-in one,
    /// [`rustgis_engine::analysis::layer_raster_crs`], else the project's for a layer in degrees),
    /// kept so it is worked out once.
    pub layer_system: Option<(LayerSystems, Option<rustgis_engine::data::raster::Crs>)>,
    /// The coordinate system typed for a new ortho or reality workspace; empty: the images'
    /// projected system, else degrees.
    pub workspace_crs: String,
    /// The projected system that text last read as (`None`: none, or degrees), so a cell size
    /// typed for one system is cleared when another is typed, not at each keystroke.
    pub workspace_system: Option<rustgis_engine::data::raster::Crs>,
    /// The projected coordinate system typed for the environment's Set Coordinate System.
    pub env_crs: String,
    /// The cell size typed for the environment, apart from the Wizard's, which is the run's own.
    pub env_cell: String,
    pub zonal_stats: ZonalStatsForm,
    pub mosaic: MosaicForm,
    /// A workflow running on a thread of its own: its progress and Cancel show, and what it made
    /// lands through [`land_job`].
    #[cfg(not(target_arch = "wasm32"))]
    pub job: Option<Job>,
}

impl Workflow {
    /// The project the Script pane's script is for.
    pub(crate) fn script_project(&self) -> Option<u64> {
        self.script_project
    }
}

/// Drops questions for a gone raster or another owner.
/// Keeps a fresh CRS question for a gone owner only while its map is active.
pub(crate) fn forget_gone_georef_question(app: &mut RustGisApp) {
    // A file waiting for its answer is dropped too, so it doesn't make a picker's unrelated answer look like a second question.
    georefpoints::drop_stale(app);
    if app.workflow.georef_replace.is_some_and(|key| raster_of(app.session.map(), key).is_none()) {
        app.workflow.georef_replace = None;
    }
    if app.workflow.georef_crs_replace.as_ref().is_some_and(|(owner, _)| {
        *owner != app.workflow.georef_owner
            || owner.is_some_and(|key| {
                raster_of(app.session.map(), key).is_none()
                    && (app.workflow.georef_gone != Some(key) || app.session.map().instance_id() != key.0)
            })
    }) {
        app.workflow.georef_crs_replace = None;
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct SimilarRequest {
    id: u64,
    opened: u64,
    map: u64,
    layer: String,
    instance: Option<u64>,
}

/// A pane/input change relinquishes ownership of a pending ranking. The read still completes
/// through its ordinary command, but cannot overwrite another section or a newer request.
pub(crate) fn forget_similar(workflow: &mut Workflow) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        workflow.similar_request = None;
    }
    #[cfg(target_arch = "wasm32")]
    let _ = workflow;
}

/// Leaves a profile, an exploration or a measurement under way to itself: how it ends isn't shown in a project
/// opened since, nor in another section.
pub(crate) fn forget_rows(workflow: &mut Workflow) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        workflow.rows_request = (workflow.rows_request.0.wrapping_add(1), None);
        workflow.measure_request = (workflow.measure_request.0.wrapping_add(1), false);
    }
    #[cfg(target_arch = "wasm32")]
    let _ = workflow;
}

#[cfg(not(target_arch = "wasm32"))]
fn start_similar(app: &mut RustGisApp) {
    app.workflow.similar_next = app.workflow.similar_next.wrapping_add(1);
    let id = app.workflow.similar_next;
    app.workflow.similar_request = Some(SimilarRequest {
        id,
        opened: app.session.opened,
        map: app.session.map().instance_id(),
        layer: app.workflow.layer.clone(),
        instance: app.session.map().layer_by_name(&app.workflow.layer).map(|l| l.instance_id()),
    });
    (app.workflow.result, app.workflow.error) = (None, None);
    let params = json!({"layer": app.workflow.layer, "count": 10});
    // Success here is only an admission receipt. Completion owns success and every failure.
    let _ = crate::readjob::run_workflow_similar(app, params, id);
}

#[cfg(not(target_arch = "wasm32"))]
/// Delivers only to the still-current pane request; the admission receipt never becomes output.
pub(crate) fn similar_ran(app: &mut RustGisApp, request: u64, landed: crate::Landed) {
    if !app.workflow.similar_request.as_ref().is_some_and(|r| r.id == request) {
        return;
    }
    let Some(asked) = app.workflow.similar_request.take() else { return };
    if app.workflow.section != "similar"
        || app.workflow.layer != asked.layer
        || app.session.opened != asked.opened
        || app.session.map().instance_id() != asked.map
        || app.session.map().layer_by_name(&asked.layer).map(|l| l.instance_id()) != asked.instance
    {
        return;
    }
    match landed {
        crate::Landed::Ran(r) => show(app, r),
        crate::Landed::NotRun(why) => show(app, Err(why)),
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct RouteRequest {
    id: u64,
    opened: u64,
    map: u64,
    layer: String,
    instance: Option<u64>,
    cost_field: String,
}

/// A pane/input change relinquishes ownership of a pending route display. The read still completes
/// or rejects through its ordinary command, without overwriting another section or a newer request.
pub(crate) fn forget_route(workflow: &mut Workflow) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        workflow.route_request = None;
    }
    #[cfg(target_arch = "wasm32")]
    let _ = workflow;
}

/// Leaves a simulation under way to itself: how it ends isn't shown in a project opened since, nor
/// over a later run whose values were refused.
pub(crate) fn forget_simulation(workflow: &mut Workflow) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        workflow.simulate_request = (workflow.simulate_request.0.wrapping_add(1), false);
    }
    #[cfg(target_arch = "wasm32")]
    let _ = workflow;
}

#[cfg(not(target_arch = "wasm32"))]
fn start_route(app: &mut RustGisApp, params: Value) {
    app.workflow.route_next = app.workflow.route_next.wrapping_add(1);
    let id = app.workflow.route_next;
    app.workflow.route_request = Some(RouteRequest {
        id,
        opened: app.session.opened,
        map: app.session.map().instance_id(),
        layer: app.workflow.layer.clone(),
        instance: app.session.map().layer_by_name(&app.workflow.layer).map(|l| l.instance_id()),
        cost_field: app.workflow.field.clone(),
    });
    (app.workflow.result, app.workflow.error) = (None, None);
    // Success here is only an admission receipt. Completion owns success and every failure.
    let _ = crate::readjob::run_workflow_route(app, params, id);
}

#[cfg(not(target_arch = "wasm32"))]
/// Delivers a landed route to the Network section when it still owns the pane.
/// Adding the route layer already bumped `session.revision`, so the map view redraws off the UI
/// thread without calling `invalidate()`.
pub(crate) fn route_ran(app: &mut RustGisApp, request: u64, landed: crate::Landed) {
    if !app.workflow.route_request.as_ref().is_some_and(|r| r.id == request) {
        return;
    }
    let Some(asked) = app.workflow.route_request.take() else { return };
    if app.workflow.section != "network"
        || app.workflow.layer != asked.layer
        || app.workflow.field != asked.cost_field
        || app.session.opened != asked.opened
        || app.session.map().instance_id() != asked.map
        || app.session.map().layer_by_name(&asked.layer).map(|l| l.instance_id()) != asked.instance
    {
        return;
    }
    let r = match landed {
        crate::Landed::Ran(r) => r,
        crate::Landed::NotRun(why) => Err(why),
    };
    match r {
        Ok(v) => {
            app.workflow.result = Some(v);
            app.workflow.error = None;
        }
        Err(e) => {
            app.workflow.error = Some(e);
            app.workflow.result = None;
        }
    }
}

/// A workflow running on a thread of its own, so the window goes on while it works (#1291 step 3).
#[cfg(not(target_arch = "wasm32"))]
pub struct Job {
    /// What it is called, for its progress line.
    name: &'static str,
    /// Only this section owns the pane output; data and error notices still land elsewhere.
    section: &'static str,
    /// Stops it, and counts its progress.
    control: std::sync::Arc<rustgis_engine::analysis::control::Control>,
    /// The recording it was started in: its step goes to no other.
    recording: Option<u64>,
    kind: JobKind,
}

#[cfg(not(target_arch = "wasm32"))]
impl Job {
    /// Its name, when it will add a step to the active recording as it lands.
    pub(crate) fn recorded_name(&self, app: &RustGisApp) -> Option<&'static str> {
        let recorded = self.recording.is_some() && self.recording == app.current_recording_gen() && !self.control.is_cancelled();
        let records = match &self.kind {
            JobKind::Tool { .. } => true,
            JobKind::Raster { command, params, .. } => app.records_command(command, params),
        };
        (recorded && records).then_some(self.name)
    }
}

#[cfg(not(target_arch = "wasm32"))]
enum JobKind {
    /// A built-in tool (Zonal Statistics), applied by `gp.finish` as a Tools pane run is.
    Tool { id: u64, slot: crate::Slot<rustgis_engine::cmd::gp::ToolDone> },
    /// A command that makes a raster, run again with what it made (`ran`): its parameters as
    /// given, recorded, and as admitted, which its completion is checked against.
    Raster {
        id: u64,
        command: &'static str,
        params: Value,
        admitted: Value,
        slot: crate::Slot<Result<rustgis_engine::cmd::workflows::Made, String>>,
    },
}

/// The Zonal Statistics section's inputs.
#[derive(Default)]
pub struct ZonalStatsForm {
    pub bands: String,
    pub prefix: String,
    pub output: String,
}

/// The Mosaic Rasters section's inputs (#2907).
#[derive(Default)]
pub struct MosaicForm {
    /// The rasters to join, in order (the first with data wins where they overlap, or `operator` settles it): a layer's name,
    /// or a file's path (`true`), read as the mosaic runs and not added to the map.
    pub inputs: Vec<(String, bool)>,
    /// The layer Add puts at the end of the list.
    pub add: String,
    /// What a cell takes where the rasters overlap, one of [`MOSAIC_OPERATORS`]; empty: the first.
    pub operator: &'static str,
    /// The result's name; empty: the command's own, the first input's with `_mosaic`.
    pub name: String,
    /// The GeoTIFF to write; empty: none.
    pub path: String,
    /// The project ([`rustgis_engine::Session::opened`]) and the map in it the list's layers are
    /// from, by its name (a project's maps have names of their own, case aside, as commands find
    /// them by it): a map's place changes when another one is deleted.
    pub project: Option<(u64, String)>,
}

/// A Script pane run, as the line above its results tells it: its number since the project opened
/// (so a run made again by mistake shows), how long it took and when it started (seconds since
/// 1970; 0 for a clock that can't tell). Its lines' whole results, or why it didn't run, for its
/// Details window.
#[derive(Default)]
pub struct ScriptRun {
    pub n: u32,
    pub secs: f64,
    pub at: u64,
    pub ran: Vec<ScriptLine>,
    pub error: Option<String>,
    /// Where it stopped in its script, when its error names a line of it.
    pub stopped_at: Option<StoppedAt>,
}

/// Where a Script pane run stopped in its script (#2815): the line and, for JSON that doesn't
/// read, the column (1-based, in characters; [`rustgis_engine::cmd::workflows::script_error_at`]),
/// the box's cursor index there, and the hash of the script it ran, so the pane marks it only
/// while the box holds that script.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StoppedAt {
    pub line: usize,
    pub column: Option<usize>,
    pub index: usize,
    pub script: u64,
}

/// A Script pane run under way or waiting (`script_started`): when it was asked
/// (seconds since 1970, and the instant), the project it was asked in and the script it runs.
struct ScriptStart {
    at: u64,
    asked: web_time::Instant,
    opened: u64,
    script: String,
}

/// A line a Script pane run ran, with its whole result. `text`, the result laid out to read a
/// line of text a row, is made the first time its Details section opens, not as the run lands.
pub struct ScriptLine {
    pub line: u64,
    pub command: String,
    pub result: Value,
    pub text: Vec<String>,
}

/// The Trend Analysis section's inputs (#579), and a run under way.
#[derive(Default)]
pub struct TrendForm {
    /// The cube: a stack of layers (`true`), or one layer (a Zarr variable, or a raster of bands).
    pub stack: bool,
    /// A cube of the catalog of data cubes instead (#683): its id and name. A STAC cube is read
    /// where the map is, a Zarr variable whole.
    pub cube: Option<(String, String)>,
    /// The layers ticked for a stack.
    pub ticked: Vec<String>,
    pub test: String,
    pub seasons: u32,
    pub alpha: String,
    pub decade: bool,
    pub start: String,
    pub end: String,
    pub months: String,
    pub min_valid: String,
    /// The dates typed, a layer's (or band's) each in their order; empty to read them from the
    /// names.
    pub dates: String,
    #[cfg(not(target_arch = "wasm32"))]
    pub running: Option<Trending>,
    /// A trend of a STAC collection the web app is reading (#3883): the number its call answered,
    /// its progress and Cancel in the status bar, its result shown here once it lands.
    pub web_summary: Option<u64>,
}

/// A trend running on a thread of its own: Cancel, the work done, and the result.
#[cfg(not(target_arch = "wasm32"))]
pub struct Trending {
    pub total: usize,
    /// Its place among the project's work under way: a trend that lands after another project
    /// opened is dropped.
    pub id: u64,
    /// The map it was run on ([`rustgis_engine::map::Map::instance_id`]): a trend that lands with
    /// another map in view is dropped, as `cube.trend` adds to the map in view.
    pub map: u64,
    pub params: Value,
    pub cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub done: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub result: TrendResult,
}

#[cfg(not(target_arch = "wasm32"))]
type TrendResult = std::sync::Arc<std::sync::Mutex<Option<Result<(Vec<rustgis_engine::data::raster::Raster>, usize), String>>>>;

fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(egui::RichText::new(tl!(text)).font(semibold(12.5)));
    ui.add_space(2.0);
}

/// The Georeference pane's transformations: the label shown and what it stands for ("shift" is no
/// `transform`, "" is the one `raster.gcpFit` picks itself). Each label is written again in [`georef_label`]
/// (a literal each, for the catalogue search): a test fails when the two differ.
const GEOREF_CHOICES: [(&str, &str); 8] = [
    ("Automatic", ""),
    ("Shift and scale only", "shift"),
    ("Similarity", "similarity"),
    ("Affine", "affine"),
    ("Projective", "projective"),
    ("Polynomial 2", "polynomial2"),
    ("Polynomial 3", "polynomial3"),
    ("Thin Plate Spline", "spline"),
];

/// A choice's label in the interface's language (each one a literal, for the catalogue search).
fn georef_label(label: &str) -> String {
    match label {
        "Automatic" => tl!("Automatic"),
        "Shift and scale only" => tl!("Shift and scale only"),
        "Similarity" => tl!("Similarity"),
        "Affine" => tl!("Affine"),
        "Projective" => tl!("Projective"),
        "Polynomial 2" => tl!("Polynomial 2"),
        "Polynomial 3" => tl!("Polynomial 3"),
        "Thin Plate Spline" => tl!("Thin Plate Spline"),
        other => other,
    }
    .to_string()
}

/// The choice the pane starts with: the one that sends no `transform`.
const GEOREF_DEFAULT: &str = "Shift and scale only";

/// The control points of the Georeference table as the engine takes them, `[column, row, x, y, on]`,
/// or the point (from 1) and the field (0 to 3) of the first cell that isn't a finite number, so a
/// typo is reported, not skipped.
fn georef_points(rows: &[(bool, [String; 4])]) -> Result<Vec<Value>, (usize, usize)> {
    rows.iter()
        .enumerate()
        .map(|(i, (on, cells))| {
            let mut v = [0.0; 4];
            for (k, cell) in cells.iter().enumerate() {
                v[k] = cell.trim().parse::<f64>().ok().filter(|x| x.is_finite()).ok_or((i + 1, k))?;
            }
            Ok(json!([v[0], v[1], v[2], v[3], on]))
        })
        .collect()
}

/// Snapshot of the active raster's saved fit and any layer named by `answer` when a Georeference
/// answer lands (#6053).
fn georef_answered_state(app: &RustGisApp, answer: &Value) -> GeorefAnswered {
    let map = app.session.map();
    let source = georef_active_raster(app).and_then(|l| Some((l.instance_id(), l.raster.as_ref()?.georef.clone())));
    let output = answer
        .get("layer")
        .and_then(Value::as_u64)
        .and_then(|id| u32::try_from(id).ok())
        .and_then(|id| map.layer(id))
        .map(rustgis_engine::map::Layer::instance_id);
    GeorefAnswered { map: map.instance_id(), source, output }
}

/// Whether the map state recorded for the currently displayed Georeference answer no longer matches
/// the active map: either the source raster's saved fit changed or the layer the answer produced is
/// gone (#6053).
fn georef_answered_changed(app: &RustGisApp) -> bool {
    if app.workflow.result.is_none() {
        return false;
    }
    let Some(answered) = app.workflow.georef_answered.as_ref() else { return false };
    let map = app.session.map();
    if map.instance_id() != answered.map {
        return false;
    }
    let source_changed = answered.source.as_ref().is_some_and(|(instance, saved)| {
        georef_active_raster(app)
            .is_some_and(|l| l.instance_id() == *instance && l.raster.as_ref().is_some_and(|r| r.georef.as_ref() != saved.as_ref()))
    });
    let output_gone = answered.output.is_some_and(|instance| !map.layers.iter().any(|l| l.instance_id() == instance));
    source_changed || output_gone
}

/// Drops the answer shown, and its residuals, once the source's saved fit changed or the layer the
/// answer produced is gone (#6053).
fn georef_forget_undone(app: &mut RustGisApp) {
    if app.workflow.result.is_none() {
        app.workflow.georef_answered = None;
        return;
    }
    if georef_answered_changed(app) {
        (app.workflow.result, app.workflow.georef_answered, app.workflow.georef_fit) = (None, None, None);
    }
}

/// Whether `r` is what `raster.gcpFit` answers: one transformation's residuals, or a row per transformation.
fn is_fit_answer(r: &Value) -> bool {
    r["residuals"].is_array() || r["transforms"].is_array()
}

/// The residuals of the automatic fit, while it was made of the inputs the pane holds now.
fn georef_residuals(app: &RustGisApp) -> Option<&Vec<Value>> {
    let auto = app.workflow.georef_auto.as_ref().filter(|a| a.holds(app) && georef_entry_error(app).is_none())?;
    auto.answer.as_ref()?.as_ref().ok()?["residuals"].as_array()
}

/// Why the points can't be fitted by themselves, or the fit to ask (`None`: nothing to fit, and nothing to say).
fn georef_fit_params(app: &RustGisApp) -> Result<Option<Value>, String> {
    let rows = &app.workflow.georef;
    let choice = GEOREF_CHOICES.iter().find(|(label, _)| *label == app.workflow.transform).map_or("", |(_, id)| *id);
    // Shift and scale only fits nothing, so there is no error to see.
    if rows.is_empty() || choice == "shift" {
        return Ok(None);
    }
    let pts = georef_points(rows).map_err(|(point, field)| {
        let field = georef_heads(georef_entry_crs(app))[field].clone();
        crate::i18n::fmt("Point {n}: {field} isn't a number", &[("n", &point.to_string()), ("field", &field)])
    })?;
    let on = rows.iter().filter(|r| r.0).count();
    let transform = georef_transform(choice, on);
    // Fewer than the transformation fixes: the engine would refuse it, at every pause in the typing.
    let needs = transform.and_then(rustgis_engine::analysis::georef::Kind::parse).map_or(2, |kind| kind.min_points()).max(2);
    if on < needs {
        return Err(crate::i18n::fmt("Switch on {n} points to see the fit", &[("n", &needs.to_string())]));
    }
    let max = rustgis_engine::analysis::georef::MAX_POINTS;
    if rows.len() > max {
        return Err(crate::i18n::fmt("A fit takes at most {max} points", &[("max", &max.to_string())]));
    }
    // A spline is an n³ solve with no Cancel inside the engine, and the pane asks again at every pause: a bigger one is left to
    // Compare All and Apply (in the browser it would also hold the window).
    let most = rustgis_engine::analysis::georef::MAX_SPLINE_LEAVE_ONE_OUT;
    if transform == Some("spline") && on > most {
        return Err(crate::i18n::fmt(
            "Use Compare All or Apply: a spline of more than {max} points isn't fitted here by itself",
            &[("max", &most.to_string())],
        ));
    }
    // In the browser the leave-one-out refits are as many as the points and would hold the window too.
    Ok(Some(if cfg!(target_arch = "wasm32") {
        json!({"points": pts, "transform": transform, "leaveOneOut": false})
    } else {
        json!({"points": pts, "transform": transform})
    }))
}

/// Starts the fit of the points as they are now: a newer one takes the place of an older one still waiting or made.
// A spline of up to `MAX_SPLINE_LEAVE_ONE_OUT` points is an n³ solve with no Cancel inside the engine: it holds the read queue for as
// long as it takes, as an Apply's does, and the next fit takes its place when it ends. A bigger one isn't asked (`georef_fit_params`).
fn georef_start_fit(app: &mut RustGisApp) {
    let inputs = GeorefFitInputs::of(app);
    let asked = georef_fit_params(app);
    // However it is asked, an older fit is of other points: it is cancelled and its answer, when it lands, dropped.
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.reads.cancel_georef_fits();
        app.workflow.georef_auto_request = app.workflow.georef_auto_request.wrapping_add(1);
    }
    // Held before it starts: a read made here and now lands before `run_georef_fit` returns.
    app.workflow.georef_auto = Some(GeorefAuto { inputs, answer: None, stopped: false });
    let answer = match asked {
        Err(why) => Some(Err(why)),
        Ok(None) => Some(Err(String::new())),
        // Its answer, or why it never ran (a refusal too), lands through `georef_fit_ran`, before this returns or later:
        // the `Err` here is only a fallback.
        #[cfg(not(target_arch = "wasm32"))]
        Ok(Some(p)) => crate::readjob::run_georef_fit(app, p, app.workflow.georef_auto_request).err().map(Err),
        #[cfg(target_arch = "wasm32")]
        Ok(Some(p)) => {
            // Asked again at every pause in the points: a refusal is said under the buttons, not as a toast.
            app.ui.quiet_failure = true;
            let answer = app.run("raster.gcpFit", p);
            app.ui.quiet_failure = false;
            Some(answer)
        }
    };
    // A read made here and now has landed already: its answer stays.
    if let Some(auto) = app.workflow.georef_auto.as_mut().filter(|a| a.answer.is_none())
        && let Some(answer) = answer
    {
        auto.answer = Some(answer);
    }
}

/// An automatic fit numbered `request` landed, or never ran: kept unless a newer one was asked since, and shown only while the
/// pane holds the inputs it was made of.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn georef_fit_ran(app: &mut RustGisApp, request: u64, landed: crate::Landed) {
    if app.workflow.georef_auto_request != request {
        return;
    }
    if let Some(auto) = app.workflow.georef_auto.as_mut().filter(|a| a.answer.is_none()) {
        auto.stopped = matches!(landed, crate::Landed::NotRun(_));
        auto.answer = Some(match landed {
            crate::Landed::Ran(r) => r,
            // Stopped (Cancel, a read it waited behind, or a worker that couldn't start): it stays so until a point, the layer or the points' system changes.
            crate::Landed::NotRun(why) => Err(crate::i18n::fmt("{why} (change a point to fit again)", &[("why", &why)])),
        });
        app.map.invalidate();
    }
}

/// An Apply or Compare All answer that holds a fit isn't shown once what it was asked of (`asked`) has changed: no RMSE of old
/// points beside new ones. Compare All's table of every transformation is of the points alone, so choosing one keeps it.
fn drop_stale_fit_answer(app: &mut RustGisApp, asked: &GeorefFitInputs) {
    let w = &app.workflow;
    let of_the_points = w.result.as_ref().is_some_and(|r| r["transforms"].is_array() && !r["residuals"].is_array());
    let points_held = asked.layer == w.layer && asked.rows == w.georef && asked.crs == georef_entry_crs(app);
    if w.result.as_ref().is_some_and(is_fit_answer) && !(of_the_points && points_held) {
        (app.workflow.result, app.workflow.georef_answered, app.workflow.georef_fit) = (None, None, None);
    }
}

/// Fits the points by itself once they, the transformation and the scan have stayed as they are for [`GEOREF_SETTLE`] (#6267).
fn georef_autofit(app: &mut RustGisApp, ui: &Ui) {
    let now = ui.input(|i| i.time);
    if !app.workflow.georef_seen.as_ref().is_some_and(|(seen, _)| seen.is(app)) {
        // What an Apply or Compare All said of the points as they were isn't of these: no RMSE of old points beside new ones.
        if let Some((seen, _)) = app.workflow.georef_seen.take() {
            drop_stale_fit_answer(app, &seen);
        }
        // A fit still under way is of other points: it is cancelled now, not after the settle, so an Apply or Compare All asked
        // meanwhile doesn't wait behind it. Dropping its pending entry drops its answer, and fits the points again even if the edit
        // is undone within the settle.
        // Whatever fit is in the queue was asked of the points before this change, and one that landed has nothing to cancel (a pending
        // entry that `forget_georef_answer` cleared has its job left running too).
        #[cfg(not(target_arch = "wasm32"))]
        app.reads.cancel_georef_fits();
        if app.workflow.georef_auto.as_ref().is_some_and(|a| a.answer.is_none()) {
            app.workflow.georef_auto = None;
        }
        app.workflow.georef_seen = Some((GeorefFitInputs::of(app), now));
    }
    // Read live, not kept with an answer: on a body the points can't be placed on there is nothing to fit, and back on one they can the
    // held fit shows again (or is made).
    if georef_entry_error(app).is_some() || app.workflow.georef_auto.as_ref().is_some_and(|a| a.holds(app)) {
        return;
    }
    let since = app.workflow.georef_seen.as_ref().map_or(now, |(_, at)| *at);
    let left = GEOREF_SETTLE - (now - since);
    if left > 0.0 {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(left));
    } else {
        georef_start_fit(app);
    }
}

/// The table's rows as marks on the map while the Georeference section shows (#5324).
pub(crate) fn georef_marks(app: &RustGisApp) -> Vec<crate::georefmarks::Mark> {
    // Not while Pick and Apply refuse the table's system for this map: its places would land where no point is.
    if !georef_shows_marks(app) {
        return Vec::new();
    }
    // Without the scan's pixels only the image points are left out: the map points and residual lines still show.
    // A fitted scan holds the warp's pixels, not the file's: its image points are placed by the fit it keeps, where the
    // warped image shows them.
    let layer = georef_active_raster(app).and_then(|l| l.raster.as_ref());
    let kept = layer
        .and_then(|r| r.georef.as_ref())
        .and_then(|saved| app.workflow.georef_kept.as_ref().filter(|(_, held, _)| held == saved))
        .and_then(|(_, _, fit)| fit.as_ref().ok().cloned());
    let raster = layer.filter(|r| r.georef.is_none()).and_then(|r| r.preview_ok("showing the raster workflow form"));
    let image_at = |col: f64, row: f64| {
        if let Some(fit) = &kept {
            return fit.lonlat_of(col, row);
        }
        let r = raster?;
        if let Some((turn, bbox)) = layer.and_then(|l| Some((l.turn?, l.placement?))) {
            return r.turned_place_of(bbox, turn, layer?.scan_exif, col, row);
        }
        let (c, rw) = r.display_position(col, row);
        // Not noted: drawing places no data.
        let at = r.transformer().to_lonlat_unnoted(r.transform.to_world(c, rw))?;
        // `pixel_position` wraps a click on another copy of the world onto the scan; a grid that is a whole turn is drawn
        // on every copy, so its point goes back onto the map. A partial one is drawn only where it lies.
        let whole_turn = r.turn_cols().is_some_and(|turn| f64::from(r.width) >= turn - 0.5);
        Some(if whole_turn { rustgis_engine::geom::Coord::new(crate::mapmenu::wrap_lon(at.x), at.y) } else { at })
    };
    let residuals = georef_residuals(app);
    crate::georefmarks::marks(&app.workflow.georef, georef_entry_crs(app), image_at, residuals.map(Vec::as_slice))
}

/// The points the active fitted scan was fitted with, as table rows, the system they are in and the transformation's
/// label: what Load Fit's Points puts back in the table (#5625). It reads the saved fit as the engine does and refuses
/// what it wouldn't (a point that isn't four numbers and a switch, more than the limit), saying why: a table with fewer
/// points than the fit would make another fit without a word.
fn georef_saved_rows(app: &RustGisApp) -> Result<(GeorefRows, Crs, &'static str), String> {
    let none = || tl!("This scan's fit holds no points to load").to_string();
    let saved = georef_active_raster(app).and_then(|l| l.raster.as_ref()?.georef.as_ref()).ok_or_else(none)?;
    let crs = match saved.get("pointsCrs") {
        None | Some(Value::Null) => Crs::LonLat,
        Some(Value::String(text)) => Crs::parse_coded(text)?,
        Some(v) => {
            let code = v
                .as_u64()
                .and_then(|c| u32::try_from(c).ok())
                .ok_or_else(|| tl!("The fit's points system isn't an EPSG code").to_string())?;
            Crs::from_epsg(code)
                .ok_or_else(|| crate::i18n::fmt("The fit's points system EPSG:{code} isn't known", &[("code", &code.to_string())]))?
        }
    };
    let points = saved.get("points").and_then(Value::as_array).filter(|p| !p.is_empty()).ok_or_else(none)?;
    let max = rustgis_engine::analysis::georef::MAX_POINTS;
    if points.len() > max {
        return Err(crate::i18n::fmt("The fit holds more than {max} points", &[("max", &max.to_string())]));
    }
    let bad = || tl!("The fit's saved points aren't readable: type the points in again and apply").to_string();
    let rows = points
        .iter()
        .map(|p| {
            let p = p.as_array().filter(|p| p.len() == 4 || p.len() == 5).ok_or_else(bad)?;
            let cell = |i: usize| p.get(i).and_then(Value::as_f64).filter(|v| v.is_finite()).map(|v| v.to_string()).ok_or_else(bad);
            // The engine reads a switch as true/false or 1/0 (`gcps`): a point saved as 0 stays off.
            let on = match p.get(4) {
                None => true,
                Some(Value::Bool(b)) => *b,
                Some(v) => match v.as_f64() {
                    Some(x) if x == 0.0 || x == 1.0 => x == 1.0,
                    _ => return Err(bad()),
                },
            };
            Ok((on, [cell(0)?, cell(1)?, cell(2)?, cell(3)?]))
        })
        .collect::<Result<GeorefRows, String>>()?;
    // The engine also takes QGIS's and GDAL's names (helmert, polynomial1, tps): the id is the same transform.
    let id = saved.get("transform").and_then(Value::as_str).and_then(rustgis_engine::analysis::georef::Kind::parse).map(|k| k.id());
    let label = id
        .and_then(|id| GEOREF_CHOICES.iter().find(|(_, i)| *i == id))
        .map(|(label, _)| *label)
        .ok_or_else(|| tl!("The fit's transformation isn't one the table offers").to_string())?;
    Ok((rows, crs, label))
}

/// Whether the active fitted scan's saved fit holds points to load: a cheap look, for the frame that draws the button.
fn georef_has_saved_points(app: &RustGisApp) -> bool {
    georef_active_raster(app)
        .and_then(|l| l.raster.as_ref()?.georef.as_ref())
        .is_some_and(|saved| saved.get("points").and_then(Value::as_array).is_some_and(|p| !p.is_empty()))
}

/// Puts the active fitted scan's saved points in the table, in their own system and with their transformation, so an old
/// fit that is refused can be made again with Apply (#5625). Only over a table with nothing typed in it. The pane's Apply
/// sends no output system, cell size or resampling, so the engine's defaults make the new fit, as for any Apply.
fn georef_load_saved(app: &mut RustGisApp) {
    if has_typed_points(&app.workflow) {
        return;
    }
    // A load that is refused changes nothing but the message: the answer shown and a fit running stay.
    let (rows, crs, label) = match georef_saved_rows(app) {
        Ok(found) => found,
        Err(why) => {
            app.workflow.error = Some(why);
            return;
        }
    };
    forget_georef_answer(&mut app.workflow);
    // The scan the points came from owns them, so a layer another section picks before the next claim can't take them.
    let owner = georef_active_raster(app).map(|l| (app.session.map().instance_id(), l.instance_id()));
    let w = &mut app.workflow;
    w.georef = rows;
    w.georef_selected = None;
    georef_set_owner(w, owner);
    w.georef_table_crs = Some(crs);
    w.transform = label.into();
}

/// Makes the active scan's kept fit again when it is another one than the last frame's (#5493).
fn refresh_kept_fit(app: &mut RustGisApp) {
    let layer = georef_active_raster(app);
    let current = layer.and_then(|l| Some((l.instance_id(), l.raster.as_ref()?.georef.as_ref()?)));
    let Some((id, saved)) = current else {
        app.workflow.georef_kept = None;
        return;
    };
    // Compared by value (at most a thousand points a frame): the saved fit is copied only when it is another one.
    if app.workflow.georef_kept.as_ref().is_none_or(|(i, held, _)| *i != id || held != saved) {
        let saved = saved.clone();
        let fit = rustgis_engine::cmd::imagery::KeptFit::of(&saved).map(std::sync::Arc::new);
        app.workflow.georef_kept = Some((id, saved, fit));
    }
}

/// The column and row of a place clicked on a layer's image, in its file's pixels as
/// `raster.georeference` takes them, or why there is none.
fn image_position(app: &mut RustGisApp, c: rustgis_engine::geom::Coord) -> Result<(f64, f64), String> {
    let layer = georef_active_raster(app);
    let raster = layer.and_then(|l| l.raster.as_ref()).ok_or_else(|| tl!("Choose a raster layer").to_string())?;
    // Its pixels are the warp's, so a click is a place on them: the engine takes it back through the fit to the file's. A scan
    // whose pixels aren't loaded (a project just reopened) shows no picture to click, as an unfitted one says below.
    if raster.georef.is_some() {
        if raster.data.is_none() {
            return Err(raster.error.clone().unwrap_or_else(|| tl!("The layer's pixels aren't read yet").to_string()));
        }
        let id = layer.map(|l| l.id).ok_or_else(|| tl!("Choose a raster layer").to_string())?;
        // The pane's cached fit is used while it matches the layer's saved fit; otherwise the engine makes it for this click.
        if let Some(kept) = app
            .workflow
            .georef_kept
            .as_ref()
            .filter(|(_, held, _)| raster.georef.as_ref() == Some(held))
            .and_then(|k| k.2.as_ref().ok().cloned())
        {
            return kept.file_of(c.x, c.y);
        }
        let at = app.session.run("raster.georefPixel", &json!({"layer": id, "lon": c.x, "lat": c.y}));
        let no = |what: &str| crate::i18n::fmt("The answer has no {what}", &[("what", what)]);
        return at
            .and_then(|a| Ok((a["column"].as_f64().ok_or_else(|| no(tl!("column")))?, a["row"].as_f64().ok_or_else(|| no(tl!("row")))?)));
    }
    // A read that failed says why, rather than sounding like a wait.
    let r = raster
        .preview_ok("mapping a screen click to the scan's original grid")
        .ok_or_else(|| raster.error.clone().unwrap_or_else(|| tl!("The layer's pixels aren't read yet").to_string()))?;
    // A turned scan (#5932) holds the pixels made from its file on the turned box: the click is taken back through the turn.
    if let (Some(turn), Some(bbox)) = (raster.turn, raster.placement) {
        return r
            .turned_file_position(bbox, turn, raster.scan_exif, c)
            .ok_or_else(|| tl!("Click inside the image of the layer").to_string());
    }
    r.pixel_position(c)
        .filter(|(col, row)| (0.0..f64::from(r.width)).contains(col) && (0.0..f64::from(r.height)).contains(row))
        .map(|(col, row)| r.file_position(col, row))
        .ok_or_else(|| tl!("Click inside the image of the layer").to_string())
}

/// The row whose image mark is under `at` on the screen (within a few pixels of its circle), the nearest if several, while
/// the Georeference section shows its marks (#5493).
pub(crate) fn georef_mark_at(
    app: &RustGisApp,
    at: egui::Pos2,
    to_screen: impl Fn(rustgis_engine::geom::Coord) -> Option<egui::Pos2>,
) -> Option<(usize, bool)> {
    const REACH: f32 = 9.0;
    // Each row offers its image point, then its map point (`true`): on a tie the image point wins.
    georef_marks(app)
        .into_iter()
        .flat_map(|m| [(m.number, false, m.image), (m.number, true, m.map)])
        .filter_map(|(n, map, c)| Some((n.checked_sub(1)?, map, to_screen(c?)?.distance(at))))
        .filter(|(.., d)| *d <= REACH)
        // `false` sorts before `true`, so an equal distance goes to the image mark, whatever the rows.
        .min_by(|a, b| a.2.total_cmp(&b.2).then(a.1.cmp(&b.1)))
        .map(|(row, map, _)| (row, map))
}

/// Moves row `row`'s map point to the place `c` on the map (a drag let go): its x and y become that place in the table's
/// system, as a pick gives them, and the rest of the row stays. A place that system can't hold leaves the row as it was
/// and says why.
pub(crate) fn georef_move_map_mark(app: &mut RustGisApp, row: usize, c: rustgis_engine::geom::Coord) {
    let crs = georef_entry_crs(app);
    match crate::georefcrs::click_cells(crs, c) {
        Some([x, y]) => match app.workflow.georef.get_mut(row) {
            Some((_, cells)) => {
                cells[2] = x;
                cells[3] = y;
                app.workflow.error = None;
            }
            None => app.workflow.error = Some(tl!("That row was removed while its point was dragged").to_string()),
        },
        None => {
            app.workflow.error = Some(crate::i18n::fmt("That place can't be given in {crs}: click another", &[("crs", &crs.label())]));
        }
    }
}

/// Moves row `row`'s image point to the place `c` on the map (a drag let go): its column and row become the file's
/// pixel there, as a click gives them, and the rest of the row stays. A place that is no pixel of the file leaves the row
/// as it was and says why.
pub(crate) fn georef_move_mark(app: &mut RustGisApp, row: usize, c: rustgis_engine::geom::Coord) {
    match image_position(app, c) {
        Ok((col, line)) => {
            // A thousandth of a pixel is finer than a drag resolves, as a click's is.
            let thousandth = |v: f64| ((v * 1e3).round() / 1e3).to_string();
            match app.workflow.georef.get_mut(row) {
                Some((_, cells)) => {
                    cells[0] = thousandth(col);
                    cells[1] = thousandth(line);
                    app.workflow.error = None;
                }
                None => app.workflow.error = Some(tl!("That row was removed while its point was dragged").to_string()),
            }
        }
        Err(e) => app.workflow.error = Some(e),
    }
}

/// Refuses a layer whose name another layer in `map` shares (case-insensitively): the engine's
/// `layer_by_name` lookup matches every layer with ASCII case folding and takes the first hit.
fn check_unique_name(map: &rustgis_engine::map::Map, name: &str) -> Result<(), String> {
    if map.layers.iter().filter(|l| l.name.eq_ignore_ascii_case(name)).count() > 1 {
        return Err(crate::i18n::fmt("More than one layer is named {name}: rename one first", &[("name", name)]));
    }
    Ok(())
}

/// The raster layer the Georeference section currently works on: the recorded owner when set,
/// else the raster named by `workflow.layer`.
fn georef_active_raster(app: &RustGisApp) -> Option<&rustgis_engine::map::Layer> {
    let map = app.session.map();
    match app.workflow.georef_owner {
        Some(key) => raster_of(map, key),
        None => map.layer_by_name(&app.workflow.layer).filter(|l| l.is_raster()),
    }
}

/// The raster layer the Georeference section's actions target (its id and current name), refused when
/// the control points' recorded owner is gone or when another layer shares its name (case-insensitively).
fn georef_target(app: &RustGisApp) -> Result<(u32, String), String> {
    let map = app.session.map();
    let layer = match app.workflow.georef_owner {
        Some(key) => {
            raster_of(map, key).ok_or_else(|| tl!("The layer these control points belong to is no longer in the map").to_string())?
        }
        None => {
            if !app.workflow.layer.is_empty() {
                check_unique_name(map, &app.workflow.layer)?;
            }
            map.layer_by_name(&app.workflow.layer).filter(|l| l.is_raster()).ok_or_else(|| tl!("Choose a raster layer").to_string())?
        }
    };
    check_unique_name(map, &layer.name)?;
    Ok((layer.id, layer.name.clone()))
}

/// `ui.georeference {"layer"}`: the Georeference section on that raster layer. Points typed for another layer
/// are not dropped unasked: the question is shown ([`confirm_georeference`]) and the section stays as it was.
pub(crate) fn open_georeference(app: &mut RustGisApp, p: &Value) -> Result<(), String> {
    forget_other_projects_points(app);
    let id = app.session.layer_id(p)?;
    let map = app.session.map();
    let layer = match map.layer(id) {
        Some(l) if l.is_raster() => l,
        Some(_) => return Err(tl!("Georeference takes a raster layer: this one holds features").to_string()),
        None => return Err(tl!("no such layer").to_string()),
    };
    check_unique_name(map, &layer.name)?;
    let key = (map.instance_id(), layer.instance_id());
    if let Some(why) = section_blocked(&app.session, "georeference") {
        return Err(why);
    }
    if has_typed_points(&app.workflow) && app.workflow.georef_owner != Some(key) {
        app.workflow.georef_replace = Some(key);
        return Ok(());
    }
    show_georeference(app, key)
}

impl Workflow {
    /// Whether a Georeference question is up.
    pub(crate) fn georef_asking(&self) -> bool {
        self.georef_replace.is_some() || self.georef_crs_replace.is_some() || self.georef_loaded.is_some()
    }

    /// Whether a question that holds back the files other pickers bring is up: the one about another layer's points or
    /// the points' system. The Load Points… question isn't one: it ends itself when its table changes.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn georef_blocks_picks(&self) -> bool {
        self.georef_replace.is_some() || self.georef_crs_replace.is_some()
    }
}

/// Whether the table holds a point with something typed in it: a blank row is nothing to lose.
fn has_typed_points(w: &Workflow) -> bool {
    w.georef.iter().any(|(_, cells)| cells.iter().any(|c| !c.trim().is_empty()))
}

/// Whether the transformation chosen is Shift and scale only, which takes degrees.
/// An empty or unrecognized `transform` falls back to [`GEOREF_DEFAULT`].
fn georef_shift(w: &Workflow) -> bool {
    georef_shift_label(&w.transform)
}

/// Whether `label` is Shift and scale only (a label that is none of the choices reads as the default).
fn georef_shift_label(label: &str) -> bool {
    let chosen = if GEOREF_CHOICES.iter().any(|(l, _)| *l == label) { label } else { GEOREF_DEFAULT };
    GEOREF_CHOICES.iter().find(|(l, _)| *l == chosen).is_some_and(|(_, id)| *id == "shift")
}

/// The map's own system as the points' default ([`crate::georefcrs::map_default`]).
fn georef_map_crs(app: &RustGisApp) -> Crs {
    let map = app.session.map();
    crate::georefcrs::map_default(&map.projection, map.body().is_earth())
}

/// The system points not typed yet are given in: the user's choice or the map's own, and degrees where only those
/// make sense: Shift and scale only takes degrees, and a map of another body has longitude and latitude of its own,
/// which no Earth system takes.
fn georef_default_crs(app: &RustGisApp) -> Crs {
    if georef_shift(&app.workflow) || !app.session.map().body().is_earth() {
        return Crs::LonLat;
    }
    app.workflow.georef_crs_pref.unwrap_or_else(|| georef_map_crs(app))
}

/// The system a point is typed, picked and sent in, and the table's cells are in: the typed points' own while there
/// are any, else the default.
fn georef_entry_crs(app: &RustGisApp) -> Crs {
    app.workflow.georef_table_crs.unwrap_or_else(|| georef_default_crs(app))
}

/// Why the points can't be picked or sent where the map is: they are in an Earth system and the map is of another
/// body (typed on the Earth, the body then changed).
fn georef_entry_error(app: &RustGisApp) -> Option<String> {
    let crs = georef_entry_crs(app);
    (crs != Crs::LonLat && !app.session.map().body().is_earth())
        .then(|| crate::i18n::fmt("The points are in {crs}, which a map of another body doesn't have", &[("crs", &crs.label())]))
}

/// The `pointsCrs` Apply sends for points in `crs`: every system but WGS 84, the engine's default (another
/// geographic system, NAD83 say, differs from it by datum).
fn georef_points_crs_param(crs: Crs) -> Option<String> {
    (crs != Crs::LonLat).then(|| crate::georefcrs::definition(crs))
}

/// The names of the table's four columns for points in `crs`.
fn georef_heads(crs: Crs) -> [String; 4] {
    let (x, y) = if crate::georefcrs::is_degrees(crs) { (tl!("Lon"), tl!("Lat")) } else { (tl!("X"), tl!("Y")) };
    [tl!("Column").to_string(), tl!("Row").to_string(), x.to_string(), y.to_string()]
}

/// Keeps the points' system with the points: fixed to what it is the moment points are typed, free again when
/// none are.
fn georef_crs_settle(app: &mut RustGisApp) {
    if !has_typed_points(&app.workflow) {
        app.workflow.georef_table_crs = None;
    } else if app.workflow.georef_table_crs.is_none() {
        app.workflow.georef_table_crs = Some(georef_default_crs(app));
    }
}

/// The points' system is to become `to` (`follow`: the map's own, followed): at once when the table holds nothing
/// typed, else after the user answers [`confirm_georef_crs`]. Setting `then_transform` goes with it.
fn georef_crs_request(app: &mut RustGisApp, change: CrsChange) {
    if has_typed_points(&app.workflow) && georef_change_crs(app, &change) != georef_entry_crs(app) {
        app.workflow.georef_crs_replace = Some((app.workflow.georef_owner, change));
    } else {
        georef_crs_apply(app, change, None);
    }
}

/// The points are to be given in `crs`, chosen as «Other EPSG» is: asked first when typed points would be read in
/// another system.
pub(crate) fn request_points_crs(app: &mut RustGisApp, crs: Crs) {
    georef_crs_request(app, CrsChange { to: crs, follow: false, then_transform: None });
}

/// The system `change` asks for: the map's own when it follows the map, as it is now.
fn georef_change_crs(app: &RustGisApp, change: &CrsChange) -> Crs {
    if change.follow { georef_map_crs(app) } else { change.to }
}

/// Makes `change`, with the table's `rows` if they were brought along: the answer and the pick of the earlier
/// system are no longer shown.
fn georef_crs_apply(app: &mut RustGisApp, change: CrsChange, rows: Option<GeorefRows>) {
    let to = georef_change_crs(app, &change);
    // The system it already is, with nothing brought along: what is shown stays (the transformation set with it is an ordinary
    // change of transformation, which what is shown follows by itself).
    let same = to == georef_entry_crs(app) && rows.is_none();
    let typed = has_typed_points(&app.workflow) || rows.is_some();
    let w = &mut app.workflow;
    w.georef_crs_replace = None;
    if let Some(rows) = rows {
        w.georef = rows;
        // A load or Convert Points: Undo takes the system and the transformation it made back, whether or not a row changed.
        w.georef_history.operation = true;
    }
    // The user's choice is for points to come; what Shift and scale only forces is not one (`then_transform`).
    if change.then_transform.is_none() {
        w.georef_crs_pref = (!change.follow).then_some(to);
    }
    w.georef_table_crs = typed.then_some(to);
    if let Some(t) = change.then_transform {
        w.transform = t;
    }
    if !same {
        forget_georef_answer(w);
    }
}

/// The transformation was `before` and is now what the combo picked. Shift and scale only takes degrees: with
/// points typed in another system that is a change of system, asked first, the transformation set once it is
/// answered (Cancel leaves it as it was).
fn georef_transform_changed(app: &mut RustGisApp, before: String) {
    if app.workflow.transform != before && georef_shift(&app.workflow) && has_typed_points(&app.workflow) {
        let picked = std::mem::replace(&mut app.workflow.transform, before);
        georef_crs_request(app, CrsChange { to: Crs::LonLat, follow: false, then_transform: Some(picked) });
    }
}

/// Asks before the points' system changes under typed points: Convert Points, Keep Numbers or Cancel.
pub fn confirm_georef_crs(app: &mut RustGisApp, ctx: &egui::Context) {
    forget_gone_georef_question(app);
    let Some((_, change)) = app.workflow.georef_crs_replace.clone() else { return };
    // Nothing typed any more (a command, the assistant): nothing left to ask.
    if !has_typed_points(&app.workflow) {
        georef_crs_apply(app, change, None);
        return;
    }
    let from = georef_entry_crs(app);
    let to = georef_change_crs(app, &change);
    let t = Tokens::get(ctx);
    let mut decision = None;
    egui::Modal::new(egui::Id::unique("confirm_georef_crs")).show(ctx, |ui| {
        ui.set_width(400.0);
        let title = crate::i18n::fmt("Give the points in {crs}?", &[("crs", &to.label())]);
        ui.label(egui::RichText::new(title).font(semibold(15.0)));
        ui.add_space(4.0);
        let body = crate::i18n::fmt(
            "The points in the table are in {crs}. Convert them to the new system, or keep their numbers and only change the system they are read in.",
            &[("crs", &from.label())],
        );
        ui.label(egui::RichText::new(body).color(t.text_dim));
        ui.add_space(10.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            if crate::widgets::dialog_button(ui, tl!("Convert Points"), None, vec2(120.0, 28.0)).clicked() {
                decision = Some(Some(true));
            }
            if crate::widgets::dialog_button(ui, tl!("Keep Numbers"), None, vec2(120.0, 28.0)).clicked() {
                decision = Some(Some(false));
            }
            if crate::widgets::dialog_button(ui, tl!("Cancel"), None, vec2(84.0, 28.0)).clicked()
                || ui.input(|i| i.key_pressed(egui::Key::Escape))
            {
                decision = Some(None);
            }
        });
    });
    match decision {
        Some(Some(true)) => match crate::georefcrs::convert_rows(&app.workflow.georef, from, to) {
            Ok(rows) => georef_crs_apply(app, change, Some(rows)),
            Err((point, why)) => {
                // Nothing changes: the rows, the system and the transformation stay as they were.
                app.workflow.georef_crs_replace = None;
                let n = point.to_string();
                app.workflow.error = Some(match why {
                    crate::georefcrs::Refused::Number(cell) => {
                        let field = georef_heads(from)[cell].clone();
                        crate::i18n::fmt("Point {n}: {field} isn't a number, so nothing was converted", &[("n", &n), ("field", &field)])
                    }
                    crate::georefcrs::Refused::System => {
                        crate::i18n::fmt("{crs} can't be used to convert the points, so nothing was converted", &[("crs", &to.label())])
                    }
                    crate::georefcrs::Refused::Place => {
                        crate::i18n::fmt("Point {n} has no place in {crs}, so nothing was converted", &[("n", &n), ("crs", &to.label())])
                    }
                });
            }
        },
        Some(Some(false)) => georef_crs_apply(app, change, None),
        Some(None) => app.workflow.georef_crs_replace = None,
        None => {}
    }
}

/// The «Points CRS» selector: the map's system, WGS 84 or another EPSG code.
fn georef_crs_selector(app: &mut RustGisApp, ui: &mut Ui) {
    let map_crs = georef_map_crs(app);
    let shown = georef_entry_crs(app);
    let shift = georef_shift(&app.workflow);
    // What is read from the points, not from how it came to be: the table may be fixed in the system it was typed in.
    let is_map = !shift && app.workflow.georef_crs_pref.is_none() && shown == map_crs;
    let current = if is_map {
        crate::i18n::fmt("Map ({code})", &[("code", &crate::georefcrs::code(map_crs))])
    } else if shown == Crs::LonLat {
        crate::i18n::fmt("WGS 84 ({code})", &[("code", &crate::georefcrs::code(Crs::LonLat))])
    } else {
        crate::i18n::fmt("Other ({code})", &[("code", &crate::georefcrs::code(shown))])
    };
    let mut request = None;
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(tl!("Points CRS")).small().weak());
        let reason = if shift {
            tl!("Shift and scale only takes degrees: choose another transformation to give the points in a projected system")
        } else if !app.session.map().body().is_earth() {
            tl!("A map of another body has no Earth coordinate system to give the points in")
        } else if app.session.map().projection == rustgis_engine::map::Projection::Engineering {
            tl!("A local engineering drawing's map has no coordinate system to give the points in")
        } else {
            ""
        };
        let enabled = reason.is_empty();
        ui.add_enabled_ui(enabled, |ui| {
            let combo =
                // No wider than what the label leaves of the row, its text cut short if need be (#6333).
                egui::ComboBox::from_id_salt("wf_gcrs").selected_text(crate::i18n::shaped(&current)).width(ui.available_width().clamp(100.0, 190.0)).truncate().show_ui(ui, |ui| {
                    let map_entry = crate::i18n::fmt("Map ({code})", &[("code", &crate::georefcrs::code(map_crs))]);
                    if ui.selectable_label(is_map, crate::i18n::shaped(&map_entry)).clicked() {
                        request = Some(CrsChange { to: map_crs, follow: true, then_transform: None });
                        app.workflow.georef_crs_other_open = false;
                    }
                    let wgs = crate::i18n::fmt("WGS 84 ({code})", &[("code", &crate::georefcrs::code(Crs::LonLat))]);
                    if ui.selectable_label(!is_map && shown == Crs::LonLat, crate::i18n::shaped(&wgs)).clicked() {
                        request = Some(CrsChange { to: Crs::LonLat, follow: false, then_transform: None });
                        app.workflow.georef_crs_other_open = false;
                    }
                    if ui.selectable_label(!is_map && shown != Crs::LonLat, tl!("Other EPSG…")).clicked() {
                        // Its box shows below; nothing changes until a code is typed.
                        app.workflow.georef_crs_other_open = true;
                    }
                });
            // Named for a screen reader by its hover text: the system, or why it can't be changed.
            combo.response.on_hover_text(if enabled { tl!("Coordinate system of the points") } else { reason });
        });
    });
    // The box for another code is there while the system is none of the first two.
    if !shift && (app.workflow.georef_crs_other_open || !is_map && shown != Crs::LonLat) {
        ui.horizontal(|ui| {
            let edit =
                ui.add(egui::TextEdit::singleline(&mut app.workflow.georef_crs_other).hint_text(tl!("EPSG code")).desired_width(110.0));
            if edit.lost_focus() && !ui.input(|i| i.key_pressed(egui::Key::Escape)) && !app.workflow.georef_crs_other.trim().is_empty() {
                georef_other_epsg_lost_focus(app);
            }
        });
    }
    if let Some(change) = request {
        georef_crs_request(app, change);
    }
}

/// Validates the «Other EPSG» box after it loses focus.
fn georef_other_epsg_lost_focus(app: &mut RustGisApp) {
    match crate::georefcrs::parse_other(&app.workflow.georef_crs_other) {
        Ok(crs) => {
            if app.workflow.error == app.workflow.georef_crs_other_error {
                app.workflow.error = None;
            }
            app.workflow.georef_crs_other_error = None;
            request_points_crs(app, crs);
        }
        Err(e) => {
            app.workflow.georef_crs_other_error = Some(e.clone());
            app.workflow.error = Some(e);
        }
    }
}

#[cfg(test)]
pub(crate) fn type_georef_point_for_test(app: &mut RustGisApp) {
    app.workflow.georef.push((true, ["1".into(), "2".into(), "3".into(), "4".into()]));
    georef_claim(app);
}

/// The raster layer a (map, layer) instance pair names, if it is still in the active map.
fn raster_of(map: &rustgis_engine::map::Map, key: (u64, u64)) -> Option<&rustgis_engine::map::Layer> {
    (map.instance_id() == key.0).then(|| map.layers.iter().find(|l| l.instance_id() == key.1 && l.is_raster())).flatten()
}

/// The answer of a fit or warp made for another layer isn't shown on this one: what is shown is dropped,
/// any pending image click in GCP pick mode is cleared (keeping pick mode active), and an attempt still
/// under way doesn't land here.
fn forget_georef_answer(w: &mut Workflow) {
    (w.georef_image, w.georef_fit, w.georef_answered) = (None, None, None);
    (w.georef_auto, w.georef_seen, w.georef_asked) = (None, None, None);
    georef_end_edit(w);
    if let Some(pick) = w.pick.as_mut().filter(|p| p.purpose == GCP_PURPOSE) {
        pick.points.clear();
    }
    (w.result, w.error) = (None, None);
    #[cfg(not(target_arch = "wasm32"))]
    {
        w.georef_request = w.georef_request.wrapping_add(1);
        w.georef_auto_request = w.georef_auto_request.wrapping_add(1);
    }
}

/// A click on a mark of the table's rows (`hit`, from [`georef_mark_at`]) selects its row (#5794) and returns `true`. While a
/// pick still waits for its clicks the click is the pick's instead and places a point (the map takes the pick's click first,
/// and this check repeats that rule, so a caller that doesn't check first still gets it). A click on the empty map (no `hit`)
/// keeps the selection.
pub(crate) fn georef_click_mark(app: &mut RustGisApp, hit: Option<(usize, bool)>) -> bool {
    if app.workflow.pick.as_ref().is_some_and(|p| p.points.len() < p.needed) {
        return false;
    }
    let Some((row, _)) = hit else { return false };
    app.workflow.georef_selected = Some(row);
    app.workflow.georef_scroll_to_selected = true;
    true
}

/// Where the layer of a table that keeps its rows changes (#5794): a selection belongs to the layer the table was typed for, so
/// another layer, or none, ends it. The same one keeps it, and so does a table that had none (its rows are the same when one is
/// chosen). Emptying the table (`forget_other_projects_points`, `georef_claim`) clears the selection itself.
fn georef_set_owner(w: &mut Workflow, owner: Option<(u64, u64)>) {
    if w.georef_owner.is_some() && w.georef_owner != owner {
        w.georef_selected = None;
    }
    // Points given to another layer end the history, from no owner too (a table with blank rows left by its layer): Undo
    // wouldn't bring them back to the layer they were typed for, and would switch the section back to it. The same layer of
    // an emptied table keeps it, as its steps are that layer's.
    if owner.is_some() && owner != w.georef_owner && w.georef_history.has_other_owner(owner) {
        georef_history_forget(w);
    }
    w.georef_owner = owner;
}

/// A row taken out moves the selection of a later one up with it and ends the selection of its own.
fn georef_selected_after_removal(w: &mut Workflow, removed: Option<usize>) {
    match (removed, w.georef_selected) {
        (Some(r), Some(s)) if r == s => w.georef_selected = None,
        (Some(r), Some(s)) if r < s => w.georef_selected = Some(s - 1),
        _ => {}
    }
}

/// The mark under the pointer (`hit`, from [`georef_mark_at`]; none when the pointer is off the marks or the map): its row is
/// the one the table shows hovered. True when that changed.
pub(crate) fn georef_set_hover(app: &mut RustGisApp, hit: Option<(usize, bool)>) -> bool {
    let row = hit.map(|(row, _)| row);
    std::mem::replace(&mut app.workflow.georef_hover_mark, row) != row
}

/// Whether the section shows the table's marks on the map (#5324).
fn georef_shows_marks(app: &RustGisApp) -> bool {
    app.ui.right == Some(crate::RightPane::Workflows) && app.workflow.section == "georeference" && georef_entry_error(app).is_none()
}

/// The rows whose marks and table row are emphasised (#5794): the row under the pointer in the table, the row of the mark
/// under it on the map and the selected one, in order and once each. None while the marks aren't shown, and no row that
/// isn't in the table.
pub(crate) fn georef_emphasis(app: &RustGisApp) -> Vec<usize> {
    if !georef_shows_marks(app) {
        return Vec::new();
    }
    let w = &app.workflow;
    let mut rows: Vec<usize> =
        [w.georef_hover_row, w.georef_hover_mark, w.georef_selected].into_iter().flatten().filter(|r| *r < w.georef.len()).collect();
    rows.sort_unstable();
    rows.dedup();
    rows
}

/// Ends the edit of a row, with the pick that was giving it its points: only an edit ends it, a pick that adds rows stays.
fn georef_end_edit(w: &mut Workflow) {
    if w.georef_edit.take().is_some() {
        w.pick = None;
    }
}

/// A row taken out ends its own edit and moves the edit of a later one up with it.
fn georef_edit_after_removal(w: &mut Workflow, removed: Option<usize>) {
    match (removed, w.georef_edit) {
        (Some(r), Some(e)) if r == e => georef_end_edit(w),
        (Some(r), Some(e)) if r < e => w.georef_edit = Some(e - 1),
        _ => {}
    }
}

/// Ends the edit of a row (and its pick) and the selection of one (#5794) from outside the pane: Esc and the tools are taken by
/// the shortcuts before it draws.
pub(crate) fn georef_end_edit_and_selection(w: &mut Workflow) {
    georef_end_edit(w);
    w.georef_selected = None;
    w.georef_move = None;
}

/// The scan a mark's drag was started on: its map, its layer and whether it is fitted, as the marks are placed by that. The
/// drag ends when this changes (Undo of the fit, another map, another layer), as a release then would write a place of another
/// picture.
pub(crate) fn georef_drag_target(app: &RustGisApp) -> Option<(u64, u64, bool, usize)> {
    let layer = georef_active_raster(app)?;
    let raster = layer.raster.as_ref()?;
    // The pixels' address stands for the placement: an Apply that replaces the fit puts other pixels on the same layer.
    let pixels = raster.preview_ok("tracking the displayed pixel allocation").map_or(0, |d| std::sync::Arc::as_ptr(d) as usize);
    Some((app.session.map().instance_id(), layer.instance_id(), raster.georef.is_some(), pixels))
}

/// The scan the Georeference section can move by hand (#5876): the section's raster when it is a scan laid over the map and not
/// fitted (it has a placement and no coordinates of its own). Its id, its map's and layer's instances, and the box it lies over.
pub(crate) fn georef_scan_movable(app: &RustGisApp) -> Option<(u32, (u64, u64), [f64; 4])> {
    let layer = georef_active_raster(app)?;
    let raster = layer.raster.as_ref()?;
    let held = raster.data.as_ref()?.preview_ok("checking whether the scan can be moved");
    if raster.georef.is_some() || held.georeferenced {
        return None;
    }
    Some((layer.id, (app.session.map().instance_id(), layer.instance_id()), raster.placement?))
}

/// The box and turn a queued or running Move Scan of `layer` leaves it at. The browser has no read queue: a turn there is made
/// inline, never pending.
#[cfg(not(target_arch = "wasm32"))]
fn pending_scan_move(app: &RustGisApp, layer: u32) -> Option<([f64; 4], f64)> {
    crate::readjob::pending_scan_move(app, layer)
}

#[cfg(target_arch = "wasm32")]
fn pending_scan_move(_app: &RustGisApp, _layer: u32) -> Option<([f64; 4], f64)> {
    None
}

/// The degrees clockwise the section's scan is turned about the centre of its box (#5932), 0 for none.
pub(crate) fn georef_scan_turn(app: &RustGisApp) -> f64 {
    let layer = georef_active_raster(app);
    // A turn asked and still queued or being made is the scan's turn for what comes next, whatever else changes meanwhile.
    if let Some((_, turn)) = layer.and_then(|l| pending_scan_move(app, l.id)) {
        return turn;
    }
    // A project file is hostile input: a turn it holds outside 0-360 is read as the angle it means.
    layer.and_then(|l| l.raster.as_ref()).and_then(|r| r.turn).map_or(0.0, rustgis_engine::cmd::imagery::turn_degrees)
}

/// Whether the view lets a scan be moved by hand: the Web Mercator map, facing north and looking straight down, with the Explore tool
/// (a drag off the scan pans with it; Select draws a box and the other tools have their own). On a globe, a turned or a tilted
/// map the box on the screen is not the box in degrees.
pub(crate) fn georef_move_view_ok(app: &RustGisApp) -> bool {
    georef_move_flat(app) && app.session.tool == rustgis_engine::Tool::Explore
}

/// The map is Web Mercator, faces north and looks straight down. Any other projection bends meridians or parallels, and the
/// box read from two corners would not be the one the preview shows.
fn georef_move_flat(app: &RustGisApp) -> bool {
    let m = app.session.map();
    m.projection == rustgis_engine::map::Projection::WebMercator && m.camera.pitch == 0.0 && m.camera.bearing == 0.0
}

/// The scan being moved by hand, with the box it lies over, while the toggle is on and all it needs holds: the section
/// shows, the scan is the one the toggle was pressed for and can still be moved, and no pick waits for its clicks (so a
/// drag never competes with placing a point).
pub(crate) fn georef_move_active(app: &RustGisApp) -> Option<(u32, [f64; 4])> {
    let key = app.workflow.georef_move?;
    let shown = app.ui.shows(crate::RightPane::Workflows) && app.workflow.section == "georeference";
    let (id, now, bbox) = georef_scan_movable(app)?;
    // The box a move still waiting in the queue leaves it in, as the angle is: the next input goes on from what was asked.
    let bbox = pending_scan_move(app, id).map_or(bbox, |(asked, _)| asked);
    (shown && now == key && app.workflow.pick.is_none() && georef_move_view_ok(app)).then_some((id, bbox))
}

/// Whether the scan is still as a drag of it began: the box and the turn it started from, as the queue or the scan has them now. A
/// move cancelled or failed while the pointer was down changes them, and the drag is dropped, not sent on top of that (#5932).
pub(crate) fn georef_drag_base_holds(app: &RustGisApp, start: [f64; 4], turn: f64) -> bool {
    georef_move_active(app).is_some_and(|(_, bbox)| bbox == start) && georef_scan_turn(app) == turn
}

/// Ends the toggle when what it needs no longer holds: another layer or section, the pane closed, a pick started, the scan
/// fitted or gone.
pub(crate) fn georef_move_settle(app: &mut RustGisApp) {
    if app.workflow.georef_move.is_some() && georef_move_active(app).is_none() {
        app.workflow.georef_move = None;
    }
}

/// The Move Scan toggle: on for the section's scan, ending the pick or the row's Edit that waits for clicks.
pub(crate) fn georef_toggle_move(app: &mut RustGisApp) {
    if app.workflow.georef_move.take().is_some() {
        return;
    }
    let Some((_, key, _)) = georef_scan_movable(app) else { return };
    // The Explore tool pans with a drag off the scan: with Select a drag off it is a box, with another tool the tool's own.
    if app.session.tool != rustgis_engine::Tool::Explore
        && let Err(why) = app.run("tool.set", json!({"tool": "explore"}))
    {
        app.workflow.error = Some(why);
        return;
    }
    app.workflow.pick = None;
    app.workflow.georef_edit = None;
    app.workflow.georef_move = Some(key);
}

/// Lays the scan `layer` over `bbox`, turned `turn` degrees clockwise about its centre (a drag let go, or a turn typed): one
/// command, so one Undo step. A turn, or a scan turned going back to none, is made from the scan's file on a thread of its own
/// (#5932). Why it can't says so.
pub(crate) fn georef_move_scan_to(app: &mut RustGisApp, layer: u32, bbox: [f64; 4], turn: f64) {
    // A typed angle not yet applied was for the scan as it was: the field shows the angle the scan has now.
    app.workflow.georef_turn = None;
    // Always given: a move with no `turn` keeps the angle the scan has, and a 0 asked behind a turn still queued must turn it back.
    app.workflow.error = app.run("raster.moveScan", json!({"layer": layer, "extent": bbox, "turn": turn})).err();
}

/// The scan Move Scan is on for turned by what was typed, in degrees clockwise (#5932): the box stays. A comma is a decimal point.
/// What isn't a number says so and turns nothing.
pub(crate) fn georef_turn_typed(app: &mut RustGisApp, text: &str) {
    let Some((layer, bbox)) = georef_move_active(app) else { return };
    match text.trim().replace(',', ".").parse::<f64>() {
        Ok(turn) if turn.is_finite() => {
            // Kept from 0 up to 360, as the scan keeps it: 370 is 10 and -90 is 270.
            let turn = rustgis_engine::cmd::imagery::turn_degrees(turn);
            // Only the field's own message goes: the error of another action stays up.
            if app.workflow.error.as_deref() == Some(tl!("Turn is a number of degrees, clockwise").as_ref()) {
                app.workflow.error = None;
            }
            if turn != georef_scan_turn(app) {
                georef_move_scan_to(app, layer, bbox, turn);
            }
        }
        _ => app.workflow.error = Some(tl!("Turn is a number of degrees, clockwise").to_string()),
    }
}

/// Starts (or, on the row being edited, ends) the edit of row `row`: the next two map clicks, the image point and then the
/// map point, give it its points again, and no row is added meanwhile.
fn georef_toggle_edit(w: &mut Workflow, row: usize) {
    let ending = w.georef_edit == Some(row);
    georef_end_edit(w);
    w.georef_image = None;
    if !ending {
        w.georef_move = None;
        w.georef_edit = Some(row);
        w.pick = Some(Pick { purpose: GCP_PURPOSE, needed: 2, points: Vec::new() });
    }
}

/// What a Pick on Map says when its image point can't be kept.
fn georef_changed_error() -> String {
    tl!("The layer or map changed, so the image point was dropped; pick it again").to_string()
}

/// The section's layer combo picked `picked` while the section showed another layer: typed points are not
/// moved to it unasked (the question of [`confirm_georeference`]); without any, the layer is simply the one picked.
fn georef_layer_picked(app: &mut RustGisApp, picked: &str) {
    let map = app.session.map();
    if let Err(e) = check_unique_name(map, picked) {
        app.workflow.error = Some(e);
        return;
    }
    let key = map.layer_by_name(picked).filter(|l| l.is_raster()).map(|l| (map.instance_id(), l.instance_id()));
    match key {
        Some(key) if has_typed_points(&app.workflow) && app.workflow.georef_owner != Some(key) => {
            app.workflow.georef_replace = Some(key);
        }
        Some(key) => {
            forget_georef_answer(&mut app.workflow);
            app.workflow.layer = picked.to_string();
            georef_set_owner(&mut app.workflow, Some(key));
            georef_claim(app);
        }
        None => {
            if !has_typed_points(&app.workflow) {
                forget_georef_answer(&mut app.workflow);
                app.workflow.layer = picked.to_string();
                georef_set_owner(&mut app.workflow, None);
            }
        }
    }
}

/// Empties the table when another project replaced the one its points were typed in (#5625). The points belong to the
/// project they were typed in: a new or another project has none of its maps, and the points go with it. A map or layer
/// removed inside the project keeps them, with the notice in [`georef_claim`] (and Undo brings it back). Run before the
/// section asks anything about the table, drawn or not.
fn forget_other_projects_points(app: &mut RustGisApp) {
    let opened = app.session.opened;
    if app.workflow.georef_project.is_some_and(|p| p != opened) {
        // Typed points are input that goes with the closed project: say how many, as a removed layer says its notice.
        let typed = app.workflow.georef.iter().filter(|(_, cells)| cells.iter().any(|c| !c.trim().is_empty())).count();
        if typed > 0 {
            let said = crate::i18n::fmt(
                "Dropped {n} typed control point(s) of the closed project from the Georeference table",
                &[("n", &typed.to_string())],
            );
            app.session.notify(said, false);
        }
        let w = &mut app.workflow;
        // The shared result and error stay: a job of the new project may have landed before this first draw.
        let (result, error) = (w.result.take(), w.error.take());
        forget_georef_answer(w);
        (w.result, w.error) = (result, error);
        (w.georef, w.georef_owner, w.georef_gone, w.georef_table_crs, w.georef_crs_replace) = (Vec::new(), None, None, None, None);
        w.georef_selected = None;
        georef_history_forget(w);
        // The layer the section showed is the closed project's too: a same-named raster of the new one isn't chosen by it.
        w.layer.clear();
    }
    app.workflow.georef_project = Some(opened);
}

/// Keeps the table's points with their layer: with rows, the layer they were typed for is the one the section
/// shows (another section's combo, or the frame that picks a section's first layer, may have changed the shared
/// `workflow.layer` meanwhile). When a recorded owner is removed while typed points remain, those points are not
/// silently reassigned to another raster: the owner stays recorded as gone and `workflow.layer` is cleared until
/// the user discards or clears them. No rows, no owner.
fn georef_claim(app: &mut RustGisApp) {
    forget_other_projects_points(app);
    let owner_in_project =
        app.workflow.georef_owner.is_some_and(|key| app.session.project.maps.iter().any(|map| raster_of(map, key).is_some()));
    let w = &mut app.workflow;
    let map = app.session.map();
    if w.georef.is_empty() {
        if w.georef_owner.is_some_and(|key| raster_of(map, key).is_none()) {
            forget_georef_answer(w);
        }
        georef_set_owner(w, None);
        w.georef_selected = None;
        return;
    }
    match w.georef_owner {
        Some(key) => match raster_of(map, key) {
            Some(l) => {
                w.georef_gone = None;
                w.layer = l.name.clone();
            }
            None if has_typed_points(w) => {
                if owner_in_project {
                    w.georef_gone = None;
                } else if w.georef_gone != Some(key) {
                    // Closing the pane or leaving the section ends a pick but leaves its image point behind.
                    let image_was_pending =
                        w.georef_image.is_some() && w.pick.as_ref().is_some_and(|p| p.purpose == GCP_PURPOSE && !p.points.is_empty());
                    forget_georef_answer(w);
                    w.georef_crs_replace = None;
                    if image_was_pending {
                        w.error = Some(georef_changed_error());
                    }
                    w.georef_gone = Some(key);
                }
                w.layer.clear();
            }
            None => {
                forget_georef_answer(w);
                georef_set_owner(w, map.layer_by_name(&w.layer).filter(|l| l.is_raster()).map(|l| (map.instance_id(), l.instance_id())));
            }
        },
        None => {
            georef_set_owner(w, map.layer_by_name(&w.layer).filter(|l| l.is_raster()).map(|l| (map.instance_id(), l.instance_id())));
        }
    }
}

/// Opens the Georeference section on the layer `key` names (its map and layer instance), the table, residuals and
/// pick of another layer's points gone.
fn show_georeference(app: &mut RustGisApp, key: (u64, u64)) -> Result<(), String> {
    // Cleared first: a layer that can't be selected must not leave the question up.
    app.workflow.georef_replace = None;
    let map = app.session.map();
    let layer = raster_of(map, key).ok_or_else(|| tl!("no such layer").to_string())?;
    check_unique_name(map, &layer.name)?;
    let (id, name) = (layer.id, layer.name.clone());
    app.session.run("layer.select", &json!({"layer": id}))?;
    let w = &mut app.workflow;
    // A map pick started in another section ends here, as `ui.pane.workflows` does; an active GCP pick
    // stays enabled when switching within Georeference, with `forget_georef_answer` clearing its coordinates.
    if w.section != "georeference" || w.pick.as_ref().is_some_and(|p| p.purpose != GCP_PURPOSE) {
        w.pick = None;
    }
    // The points are the layer's: they stay when only the section changes.
    let owner_changed = w.georef_owner != Some(key);
    if owner_changed {
        // A table already emptied (no owner, no rows) has nothing more to lose: Undo still brings its points back.
        if w.georef_owner.is_some() || !w.georef.is_empty() {
            georef_history_forget(w);
        }
        w.georef.clear();
        w.georef_selected = None;
        w.georef_crs_replace = None;
    }
    georef_set_owner(w, Some(key));
    if owner_changed || w.section != "georeference" || w.layer != name {
        forget_georef_answer(w);
    }
    w.section = "georeference";
    w.layer = name;
    app.ui.open_right(crate::RightPane::Workflows);
    Ok(())
}

/// Asks before Georeference… on another layer drops the points in the table.
pub fn confirm_georeference(app: &mut RustGisApp, ctx: &egui::Context) {
    forget_gone_georef_question(app);
    let Some(key) = app.workflow.georef_replace else { return };
    let Some(name) = raster_of(app.session.map(), key).map(|l| l.name.clone()) else { return };
    let t = Tokens::get(ctx);
    let mut decision = None;
    egui::Modal::new(egui::Id::unique("confirm_georeference")).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.label(egui::RichText::new(crate::i18n::fmt("Georeference {name}?", &[("name", &name)])).font(semibold(15.0)));
        ui.add_space(4.0);
        ui.label(egui::RichText::new(tl!("The control points in the table belong to another layer and will be lost.")).color(t.text_dim));
        ui.add_space(10.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            if crate::widgets::dialog_button(ui, tl!("Discard Points"), Some(t.red), vec2(120.0, 28.0)).clicked() {
                decision = Some(true);
            }
            if crate::widgets::dialog_button(ui, tl!("Cancel"), None, vec2(84.0, 28.0)).clicked()
                || ui.input(|i| i.key_pressed(egui::Key::Escape))
            {
                decision = Some(false);
            }
        });
    });
    match decision {
        Some(true) => {
            if let Err(e) = show_georeference(app, key) {
                app.session.notify(e, true);
            }
        }
        Some(false) => app.workflow.georef_replace = None,
        None => {}
    }
}

/// Takes the map clicks of a control point pick: the first on the image, the second where it
/// belongs, then a row is added (or, while a row's Edit is on, that row gets its points) and the pick waits for the next.
fn georef_pick(app: &mut RustGisApp) {
    // An edit lasts while its pick does and its row is there (the table may have been reloaded or the pick turned off).
    if app.workflow.georef_edit.is_some_and(|row| row >= app.workflow.georef.len())
        || (app.workflow.georef_edit.is_some() && !app.workflow.pick.as_ref().is_some_and(|p| p.purpose == GCP_PURPOSE))
    {
        georef_end_edit(&mut app.workflow);
    }
    let points = app.workflow.pick.as_ref().filter(|p| p.purpose == GCP_PURPOSE).map(|p| p.points.clone()).unwrap_or_default();
    let Some(&first) = points.first() else {
        app.workflow.georef_image = None;
        return;
    };
    // Another map or a replacement raster may share a name and grid, and a reload or another time
    // step may give the layer another grid, or other pixels on the same one.
    let active = georef_active_raster(app);
    let pixels = active.and_then(|l| l.raster.as_ref()?.preview_ok("showing the active raster's bands"));
    let grid = pixels.map(|r| (r.file_grid(), r.file_pixels(), r.file_origin(), r.transform));
    let target = (app.session.map().instance_id(), active.map(rustgis_engine::map::Layer::instance_id), grid);
    let loaded = pixels.map(std::sync::Arc::downgrade).unwrap_or_default();
    let other_layer = app
        .workflow
        .georef_image
        .as_ref()
        .is_some_and(|((map, layer, on), held, ..)| (*map, *layer, on) != (target.0, target.1, &target.2) || !held.ptr_eq(&loaded));
    if other_layer {
        app.workflow.error = Some(georef_changed_error());
    }
    if !other_layer && app.workflow.georef_image.is_none() {
        let found = image_position(app, first);
        app.workflow.error = found.as_ref().err().cloned();
        app.workflow.georef_image = found.ok().map(|(col, row)| (target, loaded, col, row));
    }
    let done = match (&app.workflow.georef_image, points.get(1)) {
        (Some((.., col, row)), Some(m)) if !other_layer => {
            // A thousandth of a pixel is finer than a click resolves, and keeps the cell short.
            let thousandth = |v: f64| ((v * 1e3).round() / 1e3).to_string();
            let (col, row) = (thousandth(*col), thousandth(*row));
            let crs = georef_entry_crs(app);
            match georef_entry_error(app).is_none().then(|| crate::georefcrs::click_cells(crs, *m)).flatten() {
                Some([x, y]) => {
                    // The row is written in `crs`, so the table is in it from now on.
                    app.workflow.georef_table_crs = Some(crs);
                    app.workflow.error = None;
                    match app.workflow.georef_edit {
                        // The row keeps its box; its four numbers are the ones just clicked.
                        Some(edited) => {
                            if let Some((_, cells)) = app.workflow.georef.get_mut(edited) {
                                *cells = [col, row, x, y];
                            }
                            georef_end_edit(&mut app.workflow);
                        }
                        None => {
                            app.workflow.georef.push((true, [col, row, x, y]));
                            georef_claim(app);
                        }
                    }
                    true
                }
                None => {
                    // Not a row: the points' system doesn't go with this map (an Earth system on another body), or the
                    // place can't be written in it, so the image point waits for another click.
                    app.workflow.error = georef_entry_error(app)
                        .or_else(|| Some(crate::i18n::fmt("That place can't be given in {crs}: click another", &[("crs", &crs.label())])));
                    if let Some(pick) = &mut app.workflow.pick {
                        pick.points.truncate(1);
                    }
                    false
                }
            }
        }
        _ => false,
    };
    if done || other_layer || app.workflow.georef_image.is_none() {
        app.workflow.georef_image = None;
        if let Some(pick) = &mut app.workflow.pick {
            pick.points.clear();
        }
    }
}

/// Whether the control points are in the bottom dock in this pass: while the Georeference section is drawn, as the marks on the map
/// are, there are points to show (an empty table takes no room from the map) and the user hasn't hidden the table (#6340).
pub(crate) fn georef_points_in_dock(app: &RustGisApp, ctx: &egui::Context) -> bool {
    app.workflow.georef_drawn_pass == Some(ctx.cumulative_pass_nr()) && !app.workflow.georef.is_empty() && !app.workflow.georef_table_hidden
}

/// The dock isn't drawing the control points this frame: no row is under the pointer there, so no mark keeps its emphasis.
pub(crate) fn georef_dock_left(app: &mut RustGisApp) {
    app.workflow.georef_hover_row = None;
    app.workflow.georef_typing = None;
    // A click on a mark asked for its row in the table: with the table away, it isn't a request for when it comes back.
    app.workflow.georef_scroll_to_selected = false;
}

/// The control points in the bottom dock: the table, as wide as the dock. The buttons that give them (Add Row, Load and Save Points,
/// the points' system) stay in the Georeference section, where an empty table is filled.
pub(crate) fn georef_dock_contents(app: &mut RustGisApp, ui: &mut Ui) {
    let compared =
        app.workflow.georef_fit.as_ref().is_some_and(|(layer, _, rows)| *layer == app.workflow.layer && *rows == app.workflow.georef)
            && app.workflow.result.as_ref().is_some_and(|r| r["transforms"].is_array());
    let heads = georef_heads(georef_entry_crs(app));
    let crs_now = georef_entry_crs(app);
    let refused = georef_entry_error(app).is_some();
    let residuals = app
        .workflow
        .georef_auto
        .as_ref()
        .filter(|a| {
            let transform = if a.stopped { &a.inputs.transform } else { &app.workflow.transform };
            !refused && a.inputs.held_by(&app.workflow.layer, transform, &app.workflow.georef, crs_now)
        })
        .and_then(|a| a.answer.as_ref()?.as_ref().ok()?["residuals"].as_array());
    let emphasis = georef_emphasis(app);
    // Asked once: a table that keeps scrolling to the row would take the scroll from the user.
    let scroll_to = std::mem::take(&mut app.workflow.georef_scroll_to_selected).then_some(app.workflow.georef_selected).flatten();
    let shown =
        georef_table(ui, &mut app.workflow.georef, app.workflow.georef_edit, residuals.map(Vec::as_slice), &heads, &emphasis, scroll_to);
    if let Some(row) = shown.clicked.filter(|row| *row < app.workflow.georef.len()) {
        app.workflow.georef_selected = Some(row);
        // The emphasis was read before this click: one more frame shows the row and its mark.
        ui.ctx().request_repaint();
    }
    if app.workflow.georef_hover_row != shown.hovered {
        // The map reads it later in this frame; one more frame shows the row there and clears the old one.
        ui.ctx().request_repaint();
    }
    app.workflow.georef_hover_row = shown.hovered;
    app.workflow.georef_typing = shown.typing;
    if residuals.is_some() || compared {
        let note = crate::i18n::fmt("Residuals in map units are in {crs}", &[("crs", &georef_entry_crs(app).label())]);
        ui.label(egui::RichText::new(note).small().weak());
    }
    if shown.removed.is_some() || shown.edit.is_some() {
        // The section was drawn before this change: one more frame shows the updated edit, pick and Hide Table state there.
        ui.ctx().request_repaint();
    }
    georef_edit_after_removal(&mut app.workflow, shown.removed);
    georef_selected_after_removal(&mut app.workflow, shown.removed);
    if let Some(row) = shown.edit {
        georef_toggle_edit(&mut app.workflow, row);
    }
    // In the pass that took the edit: what is typed is read in the system the table is in now, whatever
    // changes the map's before the next frame draws.
    georef_crs_settle(app);
}

/// The side of a button in a row of the control points' table, and the gap between two.
const ROW_ICON: f32 = 18.0;
const ROW_ICON_GAP: f32 = 2.0;

/// A button in a row of the control points' table: an icon, as wide in every language. The caller
/// names it.
fn row_icon(ui: &mut Ui, icon: &str, selected: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(ROW_ICON), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let t = crate::theme::Tokens::get(ui.ctx());
        let visuals = ui.style().interact_selectable(&response, selected);
        ui.painter().rect(rect, visuals.corner_radius, visuals.weak_bg_fill, visuals.bg_stroke, egui::StrokeKind::Inside);
        crate::icons::paint(ui.painter(), rect.shrink(3.0), icon, visuals.text_color(), t.accent);
    }
    response
}

/// What the table of control points gave back in a pass: the row whose edit button was pressed, the row that was removed (the
/// caller keeps its edit on the same row), the row under the pointer and the row that was clicked.
#[derive(Default)]
struct TableOut {
    edit: Option<usize>,
    removed: Option<usize>,
    hovered: Option<usize>,
    clicked: Option<usize>,
    /// The cell of the table that has the keyboard (#6411).
    typing: Option<(usize, usize)>,
}

/// Which of the columns of a point's error the table has room for (#6381): the length of the offset is shown whenever the fit is,
/// and as the dock narrows the columns go in the order of what they say least: the error without the point, then the offsets in
/// the file's two directions, then the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ErrorColumns {
    bar: bool,
    offsets: bool,
    without: bool,
}

/// The widths of the table from which each optional column of [`ErrorColumns`] is shown (points; the four cells, the box, the
/// length and the buttons take about 440 of it).
const BAR_FROM: f32 = 500.0;
const OFFSETS_FROM: f32 = 600.0;
const WITHOUT_FROM: f32 = 700.0;
/// Each column of data is as wide as the others from this much, and at most `EVEN_UP_TO` wide.
const EVEN_FROM: f32 = 90.0;
const EVEN_UP_TO: f32 = 150.0;
/// The widths of the fit's columns in a narrow dock.
const COMPACT_LENGTH: f32 = 44.0;
const COMPACT_BAR: f32 = 44.0;
const COMPACT_WITHOUT: f32 = 56.0;
/// The bar of the error: its height, and the room it leaves in its column.
const BAR_HEIGHT: f32 = 8.0;
const BAR_INSET: f32 = 6.0;

impl ErrorColumns {
    /// How many columns of the fit there are: the length, and those that are wanted.
    fn count(self) -> usize {
        1 + usize::from(self.bar) + usize::from(self.without) + if self.offsets { 2 } else { 0 }
    }
}

fn georef_error_columns(width: f32) -> ErrorColumns {
    ErrorColumns { bar: width >= BAR_FROM, offsets: width >= OFFSETS_FROM, without: width >= WITHOUT_FROM }
}

/// The two numbers of the offset of a point's fit in the file's pixels (column, row), if the fit gave both as numbers.
fn georef_offset(res: &Value) -> Option<(f64, f64)> {
    let a = res["pixels"].as_array()?;
    let (x, y) = (a.first()?.as_f64()?, a.get(1)?.as_f64()?);
    (x.is_finite() && y.is_finite()).then_some((x, y))
}

/// The length of a point's offset in pixels.
fn georef_error(res: &Value) -> Option<f64> {
    // Two numbers that are finite can still have a length that isn't (1.5e308 and 1.5e308): that is no length to draw a bar of.
    georef_offset(res).map(|(x, y)| x.hypot(y)).filter(|px| px.is_finite())
}

/// The error in pixels at this point of the fit made without it, if there is one.
fn georef_without(res: &Value) -> Option<f64> {
    res["leaveOneOut"]["pixels"].as_f64().filter(|v| v.is_finite())
}

/// What the table writes as nothing: under half of its last decimal (two decimals, under 100 pixels).
const SHOWN_AS_NOTHING: f64 = 0.005;

/// The point of the fit that is furthest off among those in use: the first of equals, none when no point is off by what the table
/// shows (a fit that is exact has no worst point, and neither has one whose points all read 0.00).
fn georef_worst(rows: &GeorefRows, residuals: &[Value]) -> Option<usize> {
    let mut worst: Option<(usize, f64)> = None;
    for (i, (on, _)) in rows.iter().enumerate() {
        let Some(e) = on.then(|| residuals.get(i).and_then(georef_error)).flatten() else { continue };
        if e >= SHOWN_AS_NOTHING && worst.is_none_or(|(_, w)| e > w) {
            worst = Some((i, e));
        }
    }
    worst.map(|(i, _)| i)
}

/// An error in pixels as the table writes it.
fn georef_px(v: f64, signed: bool) -> String {
    let decimals: usize = if v.abs() < 100.0 { 2 } else { 0 };
    // What rounds to nothing is written as +0: "-0.00" would read as a fit off to the other side.
    let v = if (v * 10f64.powi(decimals as i32)).round() == 0.0 { 0.0 } else { v };
    if signed { format!("{v:+.decimals$}") } else { format!("{v:.decimals$}") }
}

/// The table of control points: a row each, its cells typed, a box to leave a point out, what the fit says of it and the buttons
/// to edit it on the map and to take it away. `scroll_to` is a row to bring into view.
fn georef_table(
    ui: &mut Ui,
    rows: &mut GeorefRows,
    editing: Option<usize>,
    residuals: Option<&[Value]>,
    heads: &[String; 4],
    emphasis: &[usize],
    scroll_to: Option<usize>,
) -> TableOut {
    let (mut remove, mut edit, mut hovered, mut clicked) = (None, None, None, None);
    let mut typing = None;
    // Only the rows in view are laid out: the engine takes up to 1000 points, and a frame that laid out
    // all their widgets (a box, four cells and a button each) would cost over 20 times a table of none.
    let height = ui.spacing().interact_size.y;
    // The box and the buttons keep their room at any width of the dock; the columns of data share the rest (#6333).
    const MARGIN: i8 = 1;
    const USE: f32 = 34.0;
    let buttons = 2.0 * ROW_ICON + ROW_ICON_GAP;
    let worst = residuals.and_then(|r| georef_worst(rows, r));
    let longest = residuals.map_or(0.0, |r| {
        rows.iter().enumerate().filter(|(_, (on, _))| *on).filter_map(|(i, _)| r.get(i).and_then(georef_error)).fold(0.0_f64, f64::max)
    });
    // The columns of data: the four cells, and those of the fit (the length, the offsets, the bar, the error without the point).
    // Counted for the width, with the fit or without it, so that the cells don't move when the fit lands.
    let wanted = georef_error_columns(ui.available_width());
    let extra = residuals.map(|_| wanted);
    let extras = wanted.count();
    let columns = (6 + extras) as f32;
    // Room is left under the table (and for its header row) for the note of the residuals' units, drawn after it.
    let max_height = (ui.available_height()
        - ui.text_style_height(&egui::TextStyle::Small)
        - ui.spacing().item_spacing.y * 2.0
        - ui.spacing().interact_size.y)
        .max(60.0);
    // A floating scroll bar would lie over the last button, and take its click.
    let scroll = &ui.spacing().scroll;
    let bar =
        if height * rows.len() as f32 > max_height { scroll.bar_inner_margin + scroll.bar_width + scroll.bar_outer_margin } else { 0.0 };
    let margins = columns * 2.0 * f32::from(MARGIN) + bar.max(scroll.allocated_width());
    let share = (ui.available_width() - margins - USE - buttons).max(0.0);
    let even = share / (4 + extras) as f32;
    // With the room for it every column of data is as wide as the others (up to a limit); in a narrow dock the fit's columns keep
    // their small widths and the four cells share what is left, the coordinates, with more digits, taking most of it (#6333).
    let (length_width, bar_width, without_width, widths) = if even >= EVEN_FROM {
        let each = even.min(EVEN_UP_TO);
        (each, each, each, [each; 4])
    } else {
        let (length_width, bar_width, without_width) = (COMPACT_LENGTH, COMPACT_BAR, COMPACT_WITHOUT);
        // Their room is kept with the fit or without it, so the cells don't move when the fit lands.
        let fit = length_width
            + if wanted.offsets { 2.0 * length_width } else { 0.0 }
            + if wanted.bar { bar_width } else { 0.0 }
            + if wanted.without { without_width } else { 0.0 };
        let room = (share - fit).max(0.0);
        let pixel = (room * 0.22).min(42.0);
        let coordinate = (room / 2.0 - pixel).min(110.0);
        (length_width, bar_width, without_width, [pixel, pixel, coordinate, coordinate])
    };
    let mut table = egui_extras::TableBuilder::new(ui)
        .id_salt("wf_gcps")
        .striped(true)
        .vscroll(true)
        .max_scroll_height(max_height)
        // As wide as the dock, so the scroll bar is in the room left for it beside the columns.
        .auto_shrink([false, true])
        // Not focusable: a Tab stop on the row would come before its buttons.
        .sense(egui::Sense::CLICK)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .cell_margin(egui::Margin::symmetric(MARGIN, 0))
        .column(egui_extras::Column::exact(USE));
    if let Some(row) = scroll_to.filter(|row| *row < rows.len()) {
        table = table.scroll_to_row(row, None);
    }
    for w in widths {
        table = table.column(egui_extras::Column::exact(w));
    }
    if let Some(e) = extra {
        if e.offsets {
            table = table.column(egui_extras::Column::exact(length_width)).column(egui_extras::Column::exact(length_width));
        }
        table = table.column(egui_extras::Column::exact(length_width));
        if e.bar {
            table = table.column(egui_extras::Column::exact(bar_width));
        }
        if e.without {
            table = table.column(egui_extras::Column::exact(without_width));
        }
    }
    // The heading of each coordinate is the name of the cells under it, for a screen reader.
    let mut head_ids = Vec::new();
    let head = |ui: &mut Ui, text: &str, hint: &str| {
        ui.label(egui::RichText::new(text).small().weak()).on_hover_text(hint);
    };
    table
        .column(egui_extras::Column::exact(buttons))
        .header(height, |mut header| {
            header.col(|_| {});
            for h in heads {
                header.col(|ui| head_ids.push(ui.label(egui::RichText::new(h.as_str()).small().weak()).id));
            }
            if let Some(e) = extra {
                if e.offsets {
                    header.col(|ui| head(ui, tl!("dX"), tl!("Offset of the fit from this point along the file's columns, in pixels")));
                    header.col(|ui| head(ui, tl!("dY"), tl!("Offset of the fit from this point along the file's rows, in pixels")));
                }
                header.col(|ui| head(ui, tl!("Residual"), tl!("Residual in the file's pixels")));
                if e.bar {
                    header.col(|_| {});
                }
                if e.without {
                    header.col(|ui| head(ui, tl!("Without"), tl!("Error of this point in the fit made without it, in pixels")));
                }
            }
        })
        .body(|body| {
            body.rows(height, rows.len(), |mut row| {
                let i = row.index();
                let Some((on, cells)) = rows.get_mut(i) else { return };
                // The row of a hovered or selected mark shows as selected: its marks have their ring (#5794).
                row.set_selected(emphasis.contains(&i));
                row.col(|ui| {
                    // The point's number is beside its box, as the errors name it ("Point 3: ...").
                    let n = (i + 1).to_string();
                    let used = ui.checkbox(on, &n);
                    let name = crate::i18n::fmt("Use point {n}", &[("n", &n)]);
                    used.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *on, name.clone()));
                    used.on_hover_text(name);
                });
                // The column and row are short, narrow; the coordinates take the room.
                for (col, (cell, head)) in cells.iter_mut().zip(&head_ids).enumerate() {
                    row.col(|ui| {
                        let edit = ui.add_sized(
                            [ui.available_width(), height],
                            egui::TextEdit::singleline(cell).margin(egui::Margin::symmetric(2, 2)),
                        );
                        if edit.has_focus() {
                            typing = Some((i, col));
                        }
                        edit.labelled_by(*head);
                    });
                }
                if let (Some(residuals), Some(e)) = (residuals, extra) {
                    let on = *on;
                    let res = residuals.get(i).unwrap_or(&Value::Null);
                    let offset = georef_offset(res);
                    // A dash for a point in use that the fit can't place; nothing for one left out of the fit.
                    let dash = |ui: &mut Ui, hint: &str| {
                        ui.label(egui::RichText::new("–").small()).on_hover_text(hint);
                    };
                    let alarm = worst == Some(i);
                    let tint = |ui: &Ui| if alarm { ui.visuals().warn_fg_color } else { ui.visuals().text_color() };
                    if e.offsets {
                        for along in [offset.map(|o| o.0), offset.map(|o| o.1)] {
                            row.col(|ui| {
                                if let Some(v) = along.filter(|_| on) {
                                    ui.label(egui::RichText::new(georef_px(v, true)).small());
                                }
                            });
                        }
                    }
                    row.col(|ui| {
                        if !on {
                            return;
                        }
                        match georef_error(res) {
                            Some(px) => {
                                let label = egui::RichText::new(georef_px(px, false)).small().color(tint(ui));
                                let label = if alarm { label.strong() } else { label };
                                let shown = ui.label(label);
                                if alarm {
                                    shown.on_hover_text(tl!("The point furthest off"));
                                }
                            }
                            None => dash(ui, tl!("No residual: the fit can't map this point")),
                        }
                    });
                    if e.bar {
                        row.col(|ui| {
                            let Some(px) = georef_error(res).filter(|_| on) else { return };
                            let (rect, _) = ui.allocate_exact_size(vec2(bar_width - BAR_INSET, BAR_HEIGHT), egui::Sense::hover());
                            // Scaled to the point furthest off, so the longest bar is as wide as the cell.
                            let fraction = if longest > 0.0 { (px / longest).clamp(0.0, 1.0) as f32 } else { 0.0 };
                            let fill = if alarm { tint(ui) } else { crate::theme::Tokens::get(ui.ctx()).accent };
                            ui.painter().rect_filled(
                                egui::Rect::from_min_size(rect.min, vec2(rect.width() * fraction, rect.height())),
                                2.0,
                                fill,
                            );
                        });
                    }
                    if e.without {
                        row.col(|ui| {
                            if !on {
                                return;
                            }
                            // A point the fit can't place has its dash in the length column; here only one that is placed but whose
                            // fit without it isn't known has one.
                            match (georef_without(res), offset) {
                                (Some(px), Some(_)) => drop(ui.label(egui::RichText::new(georef_px(px, false)).small())),
                                (None, Some(_)) => dash(ui, tl!("Not known: the fit without this point isn't made here")),
                                (_, None) => {}
                            }
                        });
                    }
                }
                row.col(|ui| {
                    let name = crate::i18n::fmt("Edit point {n}", &[("n", &(i + 1).to_string())]);
                    ui.spacing_mut().item_spacing.x = ROW_ICON_GAP;
                    let button = row_icon(ui, "edit", editing == Some(i));
                    button.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, editing == Some(i), name.clone()));
                    if button.on_hover_text(tl!("Click its image point, then its place on the map, to give it again")).clicked() {
                        edit = Some(i);
                    }
                    let button = row_icon(ui, "close", false);
                    let name = crate::i18n::fmt("Remove point {n}", &[("n", &(i + 1).to_string())]);
                    button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name.clone()));
                    if button.on_hover_text(name).clicked() {
                        remove = Some(i);
                    }
                });
                if row.response().contains_pointer() {
                    hovered = Some(i);
                }
                if row.response().clicked() {
                    clicked = Some(i);
                }
            });
        });
    let remove = remove.filter(|i| *i < rows.len());
    if let Some(i) = remove {
        rows.remove(i);
    }
    TableOut { edit, removed: remove, hovered, clicked, typing }
}

/// The `transform` a choice sends for `points` control points: none for shift and scale, and for
/// Automatic what `raster.gcpFit` picks (similarity under 3 points, else affine; keep it equal to
/// `gcp_fit` in `crates/engine/src/cmd/imagery.rs`, which the pane test checks at 2 and 10 points).
fn georef_transform(choice: &str, points: usize) -> Option<&str> {
    match choice {
        "shift" => None,
        "" if points < 3 => Some("similarity"),
        "" => Some("affine"),
        id => Some(id),
    }
}

fn combo(ui: &mut Ui, id: &str, name: &str, value: &mut String, options: &[String]) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(crate::i18n::shaped(value))
        .width(180.0)
        .show_ui(ui, |ui| {
            for o in options {
                ui.selectable_value(value, o.clone(), crate::i18n::shaped(o));
            }
        })
        .response
        .on_hover_text(tl!(name));
}

/// Asks where a desktop conversion goes before starting its export worker; where the app
/// downloads, the command's file is offered instead.
fn convert_layer(app: &mut RustGisApp) -> Result<(), String> {
    let format = app.workflow.format.clone();
    let layer = app.workflow.layer.clone();
    let ext = if format == "wkt" { "csv".to_string() } else { format.clone() };
    let name = format!("{layer}.{ext}");
    let mut params = json!({"layer": layer, "format": format});
    if app.services.download.is_some() {
        app.run_offering("data.convert", &name, params, None)?;
        Ok(())
    } else {
        let owner = crate::dialogs::MapOwner::of(&app.session);
        let layer_target = app.session.map().layer_by_name(&layer).map(|l| (l.id, l.instance_id()));
        let layer = app.workflow.layer.clone();
        let format = app.workflow.format.clone();
        let section = app.workflow.section;
        app.ask_save(&name, &[ext.as_str()], tl!("Converted data"), move |app, picked| {
            let Some(path) = picked else { return Ok(Value::Null) };
            let alive = layer_target.filter(|(id, instance)| {
                owner.holds(&app.session) && app.session.map().layer(*id).is_some_and(|l| l.instance_id() == *instance)
            });
            let Some((layer_id, _)) = alive else {
                crate::stale_pick(app, crate::tl!("the project, map, layer or format"));
                return Ok(Value::Null);
            };
            if app.workflow.layer != layer || app.workflow.format != format {
                crate::stale_pick(app, crate::tl!("the project, map, layer or format"));
                return Ok(Value::Null);
            }
            params["layer"] = json!(layer_id);
            params["path"] = json!(path);
            #[cfg(not(target_arch = "wasm32"))]
            let result = crate::exportjob::start(app, "data.convert", params).map(|_| ());
            #[cfg(target_arch = "wasm32")]
            let result = app.session.run("data.convert", &params).map(|_| ());
            if let Err(e) = result {
                if app.workflow.section == section {
                    app.workflow.error = Some(e);
                } else {
                    app.session.notify(e, true);
                }
            }
            Ok(Value::Null)
        })
        .map(|_| ())
    }
}

/// Runs a workflow's command: on the desktop the slow ones on a thread of their own
/// ([`background`]), Line Of Sight over a raster read in place once its file is read on one
/// (#4597), Simulation once its points are made on one (#5622), a profile or an exploration once the
/// layer's rows are read on one (#5768), the rest here.
fn run(app: &mut RustGisApp, id: &str, p: Value) {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some((command, name)) = background(id) {
        start(app, command, name, p);
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if id == "analysis.lineOfSight" {
        // Counted also when it runs here at once: an older one still read doesn't replace it.
        app.workflow.sight_request = app.workflow.sight_request.wrapping_add(1);
        let request = app.workflow.sight_request;
        if rustgis_engine::cmd::workflows::line_of_sight_reads_ahead(&app.session, &p) {
            (app.workflow.result, app.workflow.error) = (None, None);
            // The answer here is only that it started: the section hears how it went as it lands.
            let _ = crate::readjob::run_workflow_sight(app, p, request);
            return;
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if id == "analysis.simulate" {
        let request = app.workflow.simulate_request.0.wrapping_add(1);
        app.workflow.simulate_request = (request, true);
        (app.workflow.result, app.workflow.error) = (None, None);
        // As above: the section hears how it went as it lands.
        let _ = crate::readjob::run_workflow_simulation(app, p, request);
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(command) = ["data.profile", "data.explore"].into_iter().find(|command| *command == id) {
        let request = app.workflow.rows_request.0.wrapping_add(1);
        app.workflow.rows_request = (request, Some(command));
        (app.workflow.result, app.workflow.error) = (None, None);
        // As above.
        let _ = crate::readjob::run_workflow_rows(app, command, p, request);
        return;
    }
    // A volume scans its cells and a layer read in place has its file read: neither here.
    #[cfg(not(target_arch = "wasm32"))]
    if id == "raster.measure" {
        // Counted also when it is made here at once: an older one still under way doesn't replace it.
        let request = app.workflow.measure_request.0.wrapping_add(1);
        app.workflow.measure_request = (request, false);
        if rustgis_engine::cmd::imagery::measure_reads_ahead(&app.session, &p) {
            app.workflow.measure_request.1 = true;
            (app.workflow.result, app.workflow.error) = (None, None);
            // As above.
            let _ = crate::readjob::run_workflow_measure(app, p, request);
            return;
        }
    }
    run_now(app, id, p);
}

/// Runs Simulation with the values typed. Values refused are the section's latest attempt too: how
/// an older run ends doesn't replace what is said of them.
fn run_simulation(app: &mut RustGisApp) {
    match simulate_params(&app.workflow) {
        Ok(p) => run(app, "analysis.simulate", p),
        Err(e) => {
            forget_simulation(&mut app.workflow);
            app.workflow.error = Some(e);
        }
    }
}

/// Runs a workflow's command from outside the pane (the map's menu). On the desktop a slow one runs
/// in the background, the pane opened at `section` to show its progress, Cancel and result; one
/// that can't start (another is under way) is said in the status bar too. The rest run here, a
/// failure said in the status bar.
#[cfg_attr(target_arch = "wasm32", expect(unused_variables, reason = "the browser has no background runs"))]
pub fn run_elsewhere(app: &mut RustGisApp, section: &str, id: &str, p: Value) {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some((command, name)) = background(id) {
        // Opened first: opening a section clears its last result and error.
        let _ = app.run("ui.pane.workflows", json!({"section": section}));
        start(app, command, name, p);
        if let Some(e) = app.workflow.error.clone() {
            app.session.notify(e, true);
        }
        return;
    }
    if let Err(e) = app.run(id, p) {
        app.session.notify(e, true);
    }
}

fn run_now(app: &mut RustGisApp, id: &str, p: Value) {
    let r = app.run(id, p);
    show(app, r);
}

/// Shows how a model's run from the Models section went, or why it didn't run, while that
/// section is open: in another, its result isn't that section's (a failure is said in the
/// status bar either way).
#[cfg(not(target_arch = "wasm32"))]
fn model_ran(app: &mut RustGisApp, landed: crate::Landed) {
    landed_in(app, "models", landed);
}

/// Starts what a button of the Georeference pane asks (Compare All: `raster.gcpFit`; Apply
/// and Fit To Map View: `raster.georeference`). Fits, placements and warps grow with the points or raster, so on the desktop they are
/// made on a thread of its own, with Cancel, and shown as they land ([`georef_ran`]); the browser makes them here.
fn start_georef(app: &mut RustGisApp, command: &'static str, p: Value) {
    app.workflow.georef_answered = None;
    app.workflow.georef_asked = Some(GeorefFitInputs::of(app));
    #[cfg(not(target_arch = "wasm32"))]
    {
        (app.workflow.result, app.workflow.error) = (None, None);
        // A request refused before it starts never lands: its error is shown here.
        if let Err(e) = crate::readjob::run_workflow_georef(app, command, p, app.workflow.georef_request) {
            app.workflow.error = Some(e);
        }
    }
    #[cfg(target_arch = "wasm32")]
    run(app, command, p);
}

/// A fit or a warp from the Georeference pane numbered `request` landed, or never ran: shown in its
/// section while that is open, unless the pane has had a newer attempt since (a refused one too).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn georef_ran(app: &mut RustGisApp, request: u64, landed: crate::Landed) {
    if app.workflow.georef_request == request {
        landed_in(app, "georeference", landed);
        // The points were edited while it ran: what it says of them isn't of these.
        if let Some(asked) = app.workflow.georef_asked.clone().filter(|asked| !asked.is(app)) {
            drop_stale_fit_answer(app, &asked);
        }
    } else {
        app.map.invalidate();
    }
}

/// Shows how the Line Of Sight run numbered `request` went as its read lands, unless the section
/// has run another since.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn sight_ran(app: &mut RustGisApp, request: u64, landed: crate::Landed) {
    if app.workflow.sight_request == request {
        landed_in(app, "lineOfSight", landed);
    } else {
        app.map.invalidate();
    }
}

/// Shows how the Simulation run numbered `request` went as its points land, while the section is
/// open and has run no other since. The layer added already has the map drawn again off the window's
/// thread, so it isn't invalidated here ([`route_ran`]).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn simulation_ran(app: &mut RustGisApp, request: u64, landed: crate::Landed) {
    if app.workflow.simulate_request.0 != request {
        return;
    }
    app.workflow.simulate_request.1 = false;
    if app.workflow.section != "simulation" {
        return;
    }
    let ran = match landed {
        crate::Landed::Ran(ran) => ran,
        crate::Landed::NotRun(why) => Err(why),
    };
    (app.workflow.result, app.workflow.error) = match ran {
        Ok(made) => (Some(made), None),
        Err(why) => (None, Some(why)),
    };
}

/// Shows how the `command` run numbered `request` (a profile or an exploration of a layer) went as it
/// lands, while its section is open and has run no other since. It changes no layer, so the map isn't
/// drawn again.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn rows_ran(app: &mut RustGisApp, command: &str, request: u64, landed: crate::Landed) {
    if app.workflow.rows_request.0 != request {
        return;
    }
    app.workflow.rows_request.1 = None;
    if app.workflow.section != (if command == "data.profile" { "profile" } else { "explore" }) {
        return;
    }
    let ran = match landed {
        crate::Landed::Ran(ran) => ran,
        crate::Landed::NotRun(why) => Err(why),
    };
    (app.workflow.result, app.workflow.error) = match ran {
        Ok(found) => (Some(found), None),
        Err(why) => (None, Some(why)),
    };
}

/// Shows how the measurement numbered `request` went as it lands, while the section is open and has
/// asked for no other since. It changes no layer, so the map isn't drawn again.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn measure_ran(app: &mut RustGisApp, request: u64, landed: crate::Landed) {
    if app.workflow.measure_request.0 != request {
        return;
    }
    app.workflow.measure_request.1 = false;
    if app.workflow.section != "mensuration" {
        return;
    }
    let ran = match landed {
        crate::Landed::Ran(ran) => ran,
        crate::Landed::NotRun(why) => Err(why),
    };
    (app.workflow.result, app.workflow.error) = match ran {
        Ok(measured) => (Some(measured), None),
        Err(why) => (None, Some(why)),
    };
}

/// Shows how a command run from `section` through the read queue went, or why it didn't run,
/// while that section is open.
#[cfg(not(target_arch = "wasm32"))]
fn landed_in(app: &mut RustGisApp, section: &str, landed: crate::Landed) {
    if app.workflow.section != section {
        app.map.invalidate();
        return;
    }
    match landed {
        crate::Landed::Ran(r) => show(app, r),
        crate::Landed::NotRun(why) => show(app, Err(why)),
    }
}

/// Shows how a workflow's command went, and redraws the map it may have changed.
fn show(app: &mut RustGisApp, r: Result<Value, String>) {
    match r {
        Ok(v) => {
            app.workflow.georef_answered = (app.workflow.section == "georeference").then(|| georef_answered_state(app, &v));
            app.workflow.result = Some(v);
            app.workflow.error = None;
        }
        Err(e) => {
            app.workflow.error = Some(e);
            app.workflow.result = None;
            app.workflow.georef_answered = None;
        }
    }
    app.map.invalidate();
}

/// What `cube.trend` answered when Trend Analysis ran it: a STAC collection's in the web app is
/// pending (#3883), shown as running until it lands ([`trend_landed`]); anything else at once.
#[cfg_attr(not(any(target_arch = "wasm32", test)), expect(dead_code, reason = "the desktop runs a trend on a thread"))]
pub(crate) fn trend_started(app: &mut RustGisApp, r: Result<Value, String>) {
    match &r {
        Ok(v) if v["pending"] == true && v["summary"].is_u64() => {
            app.workflow.trend.web_summary = v["summary"].as_u64();
            app.workflow.error = None;
            app.workflow.result = None;
        }
        _ => show(app, r),
    }
}

/// A trend Trend Analysis started in the web app has landed: what adding it answered, or `None`
/// when it was cancelled. A failure or a Cancel is said already, so it is only shown in the
/// section, while it is open.
pub(crate) fn trend_landed(app: &mut RustGisApp, r: Option<Result<Value, String>>) {
    match r {
        Some(r) if app.workflow.section == "trend" => show(app, r),
        _ => app.map.invalidate(),
    }
}

/// A background workflow changes only its own section's output. Its applied data redraws the
/// map either way, and failures remain visible as notices after the user changes sections.
/// `mark` is the session's notice mark taken just before the result was delivered: a failure
/// said since then (by the command that delivered it) isn't said again
/// ([`crate::panes::notify_failure_once`]).
#[cfg(not(target_arch = "wasm32"))]
fn show_job(app: &mut RustGisApp, section: &'static str, r: Result<Value, String>, mark: u64) {
    if app.workflow.section == section {
        show(app, r);
    } else {
        if let Err(error) = r {
            crate::panes::notify_failure_once(app, mark, &error);
        }
        app.map.invalidate();
    }
}

/// The workflows that run on a thread of their own on the desktop, as their command and name:
/// Zonal Statistics, and those that make a raster
/// ([`rustgis_engine::cmd::workflows::runs_in_background`]). Their work grows with the raster and
/// the points, and the parallel helpers spread it over the cores from that thread.
#[cfg(not(target_arch = "wasm32"))]
fn background(id: &str) -> Option<(&'static str, &'static str)> {
    match id {
        "gp.zonalStats" => Some(("gp.zonalStats", "Zonal Statistics")),
        _ => rustgis_engine::cmd::workflows::runs_in_background(id),
    }
}

/// Starts a command that makes a raster (`workflows::runs_in_background`) asked for outside the
/// pane through the app's dispatch (Command Search): on a thread of its own, the Workflows pane
/// opened to show its progress and Cancel, as from a section; its layer is added when it lands, a
/// failure then said in the status bar. The answer says it started; one that can't start (another
/// is under way) is an error.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn start_from_dispatch(app: &mut RustGisApp, command: &'static str, name: &'static str, p: Value) -> Result<Value, String> {
    // Its result is shown in the section the pane shows as it starts (the first, when it never
    // opened), as a run from that section's would be.
    settle_section(app);
    start(app, command, name, p);
    match &app.workflow.job {
        Some(job) if job.name == name && app.workflow.error.is_none() => {
            // Opened, not toggled: a pane already open stays so; one that didn't start doesn't open it.
            app.ui.open_right(crate::RightPane::Workflows);
            Ok(json!({"started": name}))
        }
        _ => Err(app.workflow.error.clone().unwrap_or_else(|| crate::i18n::fmt("{tool} didn't start", &[("tool", tl_raw!(name))]))),
    }
}

/// Starts `command` on a thread of its own; [`land_job`] applies what it made. One at a time: a
/// second waits for the first to finish or be cancelled.
#[cfg(not(target_arch = "wasm32"))]
fn start(app: &mut RustGisApp, command: &'static str, name: &'static str, p: Value) {
    use rustgis_engine::cmd::{gp, workflows};
    if let Some(job) = &app.workflow.job {
        app.workflow.error = Some(crate::i18n::fmt("{tool} is still running: wait for it, or cancel it.", &[("tool", tl_raw!(job.name))]));
        return;
    }
    // Cancel stops it, so it takes no work cap.
    let control = rustgis_engine::analysis::control::Control::stoppable();
    let ctl = control.clone();
    let kind = if command == "gp.zonalStats" {
        gp::tool_start(&mut app.session, "zonalStats", &p).and_then(|run| {
            let (id, slot) = (run.id, crate::Slot::default());
            let out = slot.clone();
            spawn(name, move || fill(&out, run.run(&ctl)))
                .map(|()| JobKind::Tool { id, slot })
                .inspect_err(|_| gp::tool_abandon(&mut app.session, id))
        })
    } else {
        // As the run is admitted now, a relative `path` full from the saved project's folder: its
        // completion is checked against these, which a Save As while it runs doesn't change (#4045).
        let admitted = app.session.command_paths(command, &p).into_owned();
        workflows::raster_start(&mut app.session, command, &p).and_then(|run| {
            let (id, slot) = (run.id, crate::Slot::default());
            let out = slot.clone();
            spawn(name, move || fill(&out, run.run(&ctl)))
                .map(|()| JobKind::Raster { id, command, params: p, admitted, slot })
                .inspect_err(|_| workflows::raster_abandon(&mut app.session, id))
        })
    };
    match kind {
        Ok(kind) => {
            app.workflow.job = Some(Job { name, section: app.workflow.section, control, recording: app.current_recording_gen(), kind });
            (app.workflow.result, app.workflow.error) = (None, None);
        }
        Err(e) => show(app, Err(e)),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> Result<(), String> {
    std::thread::Builder::new().name(name.into()).spawn(work).map(|_| ()).map_err(|e| e.to_string())
}

/// Fills a job's slot: even when its lock is poisoned, or the pane would wait for it forever.
#[cfg(not(target_arch = "wasm32"))]
fn fill<T>(slot: &crate::Slot<T>, v: T) {
    *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(v);
}

/// A workflow that has finished on its thread, applied (so it's in the History and can be undone):
/// called every frame, whatever pane is in view, so a run lands though the pane closed. `true`
/// while one is still running. Pane output stays in its originating section; failures still
/// reach session notices after a section change.
#[cfg(not(target_arch = "wasm32"))]
pub fn land_job(app: &mut RustGisApp) -> bool {
    use rustgis_engine::cmd::{gp, workflows};
    let Some(job) = &app.workflow.job else { return false };
    let ready = match &job.kind {
        JobKind::Tool { id, slot } => {
            // Its project was closed: stop it, as its result has nowhere to go, and say so.
            if !gp::tool_waiting(&app.session, *id) {
                job.control.cancel();
                let name = job.name;
                let section = job.section;
                app.workflow.job = None;
                dropped(app, section, name);
                return false;
            }
            filled(slot)
        }
        JobKind::Raster { id, slot, .. } => {
            // Likewise: its project was closed, so the raster it is making has nowhere to go.
            if !workflows::raster_waiting(&app.session, *id) {
                job.control.cancel();
                // Forgotten, so it holds no place among the runs kept waiting.
                workflows::raster_abandon(&mut app.session, *id);
                let name = job.name;
                let section = job.section;
                app.workflow.job = None;
                dropped(app, section, name);
                return false;
            }
            filled(slot)
        }
    };
    if !ready {
        return true;
    }
    let Some(job) = app.workflow.job.take() else { return false };
    let mark = app.session.notice_mark();
    // Cancelled once its work was done, before it landed (in the frame between): dropped, so
    // nothing is added, and a file it wrote beside its destination is removed.
    let cancelled = || {
        Err(rustgis_engine::data::error::ErrorCode::OperationCancelled
            .message(crate::i18n::fmt("{tool} was cancelled", &[("tool", tl_raw!(job.name))])))
    };
    match job.kind {
        JobKind::Tool { id, slot } if job.control.is_cancelled() => {
            drop(take(&slot));
            gp::tool_abandon(&mut app.session, id);
            show_job(app, job.section, cancelled(), mark);
        }
        JobKind::Raster { id, slot, .. } if job.control.is_cancelled() => {
            drop(take(&slot));
            workflows::raster_abandon(&mut app.session, id);
            show_job(app, job.section, cancelled(), mark);
        }
        JobKind::Tool { id, slot } => {
            let Some(done) = take(&slot) else { return false };
            let r = gp::tool_complete(&mut app.session, id, done).and_then(|_| app.finish_gp(id, job.recording));
            show_job(app, job.section, r, mark);
        }
        JobKind::Raster { id, command, params, admitted, slot } => match take(&slot) {
            // Added by its command, as if it had run here.
            Some(Ok(made)) => match workflows::raster_land(&mut app.session, id, made) {
                Ok(true) => {
                    let result = app.finish_raster(command, id, &admitted, &params, job.recording);
                    show_job(app, job.section, result, mark);
                }
                Ok(false) => dropped(app, job.section, job.name),
                Err(e) => {
                    // It can't land now: forgotten, so it holds no place among the runs kept.
                    workflows::raster_abandon(&mut app.session, id);
                    show_job(app, job.section, Err(e), mark);
                }
            },
            Some(Err(e)) => {
                workflows::raster_abandon(&mut app.session, id);
                show_job(app, job.section, Err(e), mark);
            }
            None => {}
        },
    }
    false
}

#[cfg(not(target_arch = "wasm32"))]
fn filled<T>(slot: &crate::Slot<T>) -> bool {
    slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some()
}

#[cfg(not(target_arch = "wasm32"))]
fn take<T>(slot: &crate::Slot<T>) -> Option<T> {
    slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
}

/// Says that a workflow's run was dropped: its project closed while it ran.
#[cfg(not(target_arch = "wasm32"))]
fn dropped(app: &mut RustGisApp, section: &'static str, name: &'static str) {
    let error = crate::i18n::fmt("{tool} was stopped: its project was closed while it ran.", &[("tool", tl_raw!(name))]);
    let mark = app.session.notice_mark();
    show_job(app, section, Err(error), mark);
}

/// A workflow under way: its name, progress and Cancel.
#[cfg(not(target_arch = "wasm32"))]
fn job_running(app: &RustGisApp, ui: &mut Ui) {
    let Some(job) = &app.workflow.job else { return };
    ui.add_space(8.0);
    let mut cancel = false;
    ui.horizontal(|ui| {
        ui.spinner();
        // Two labels, not one sentence put together from translated pieces.
        ui.label(egui::RichText::new(tl!("Running…")).size(12.0));
        ui.label(egui::RichText::new(tl!(job.name)).size(12.0).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            cancel = ui.add_enabled(!job.control.is_cancelled(), egui::Button::new(tl!("Cancel"))).clicked();
        });
    });
    // How far its current step has come, when it counts its work.
    if let Some((done, total)) = job.control.progress() {
        ui.add(egui::ProgressBar::new(done as f32 / total.max(1) as f32).show_percentage().desired_height(14.0));
    }
    if cancel {
        job.control.cancel();
    }
}

/// What a number field of the pane sends, as typed: a number as it is (not rounded), other text
/// as it is, for the command to refuse, naming it (`inf`, `NaN` and `1e400` parse, but aren't
/// numbers JSON holds: they'd be null). Empty: nothing, so the command takes its own default.
fn typed(text: &str) -> Option<Value> {
    match text.trim() {
        "" => None,
        t => Some(t.parse::<f64>().ok().filter(|v| v.is_finite()).map_or_else(|| json!(t), |v| json!(v))),
    }
}

/// [`typed`], but a whole number goes as an integer, so a refusal names it as typed (`blue 0`, not
/// `blue 0.0`).
fn whole_or_typed(text: &str) -> Option<Value> {
    // The largest whole number a float holds exactly (2^53).
    const EXACT: f64 = 9_007_199_254_740_992.0;
    typed(text).map(|v| match v.as_f64() {
        Some(x) if x.fract() == 0.0 && x.abs() <= EXACT => json!(x as i64),
        _ => v,
    })
}

/// The number in a box whose command would read text that isn't a number as its default: none for
/// an empty box (the command's own default), an error naming the box and what was typed for text
/// that isn't a finite number (`inf`, `NaN` and `1e400` aren't).
fn number_box(text: &str, what: &str) -> Result<Option<f64>, String> {
    match text.trim() {
        "" => Ok(None),
        t => t
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())
            .map(Some)
            .ok_or_else(|| crate::i18n::fmt("{box}: '{text}' isn't a number", &[("box", what), ("text", t)])),
    }
}

/// [`number_box`]'s number as [`whole_or_typed`] sends it (a whole number as an integer, a seed
/// past 2^53 not rounded through a float): none for an empty box.
fn number_param(text: &str, what: &str) -> Result<Option<Value>, String> {
    Ok(number_box(text, what)?.and_then(|_| whole_or_typed(text)))
}

/// A step of the Raster Functions pane: only the threshold reads its box, as a number (empty: the
/// command's own "value is required").
fn function_step(w: &Workflow) -> Result<Value, String> {
    let mut step = json!({"function": w.function, "expression": w.text});
    if w.function == "threshold"
        && let Some(v) = number_param(&w.number, tl_raw!("Value"))?
    {
        step["value"] = v;
    }
    if w.function == "slope" {
        step["units"] = json!(if w.slope_percent { "percent" } else { "degrees" });
    }
    if matches!(w.function.as_str(), "slope" | "aspect" | "hillshade") && w.terrain_ground {
        step["method"] = json!("ground");
    }
    Ok(step)
}

/// Adds the Function Editor's step to its chain, which clears an error said before; one that is
/// refused is said and leaves the chain as it was.
fn add_step(w: &mut Workflow) {
    match function_step(w) {
        Ok(step) => {
            w.chain.push(step.to_string());
            w.error = None;
        }
        Err(e) => w.error = Some(e),
    }
}

/// The Suitability Modeler's two weights (empty: the command's 1), the box that isn't a number named.
fn suitability_weights(w: &Workflow) -> Result<[Option<Value>; 2], String> {
    Ok([number_param(&w.number, tl_raw!("First weight"))?, number_param(&w.number2, tl_raw!("Second weight"))?])
}

/// The Geostatistical Wizard's parameters: cell size and power as typed (empty: the command's own).
fn interpolate_params(w: &Workflow) -> Result<Value, String> {
    let mut p = json!({"layer": w.layer, "field": w.field});
    for (key, v) in [("cellSize", number_param(&w.number, tl_raw!("Cell size"))?), ("power", number_param(&w.number2, tl_raw!("Power"))?)] {
        if let Some(v) = v {
            p[key] = v;
        }
    }
    if !w.crs.trim().is_empty() {
        p["crs"] = json!(w.crs.trim());
    }
    Ok(p)
}

/// What's near `at`: the radius box is in kilometres (empty: 100, the command has no radius of its
/// own), sent in metres; one that is a number but not a distance in metres (`1e306` km) is refused.
fn neighborhood_params(w: &Workflow, at: rustgis_engine::geom::Coord) -> Result<Value, String> {
    let km = number_box(&w.number, tl_raw!("Radius (km)"))?.unwrap_or(100.0);
    let metres = Some(km * 1000.0)
        .filter(|m| m.is_finite())
        .ok_or_else(|| crate::i18n::fmt("{box}: '{text}' is too large", &[("box", tl_raw!("Radius (km)")), ("text", w.number.trim())]))?;
    Ok(json!({"lon": at.x, "lat": at.y, "radius": metres, "select": true}))
}

/// The Simulation's parameters: points per polygon and seed as typed (empty: the command's 100 and 42).
fn simulate_params(w: &Workflow) -> Result<Value, String> {
    let mut p = json!({"layer": w.layer});
    for (key, v) in [("count", number_param(&w.number, tl_raw!("Points each"))?), ("seed", number_param(&w.number2, tl_raw!("Seed"))?)] {
        if let Some(v) = v {
            p[key] = v;
        }
    }
    Ok(p)
}

/// The Pixel Editor's parameters for the polygon `corners`: the value as typed (empty: the
/// command's own, the layer's no-data).
fn pixel_edit_params(w: &Workflow, corners: Vec<[f64; 2]>) -> Result<Value, String> {
    let mut p = json!({"layer": w.layer, "polygon": corners});
    if let Some(v) = number_param(&w.number, tl_raw!("Value"))? {
        p["value"] = v;
    }
    Ok(p)
}

/// The Classify box's parameters: the number of classes as typed, so `raster.classify` refuses 2.6
/// or `abc`; an empty box leaves it out, for the command's 5.
fn classify_params(w: &Workflow) -> Value {
    let mut params = json!({"layer": w.layer});
    if let Some(v) = whole_or_typed(&w.number) {
        params["classes"] = v;
    }
    params
}

/// The Indices box's parameters: each word of the band list as typed, in its own place (blue, green,
/// red, NIR, SWIR), so a word that isn't a band number is refused by `raster.index` and never moves
/// the ones after it; a band not given is left out, for the command's own (1 to 5).
fn index_params(w: &Workflow, idx: &str) -> Result<Value, String> {
    const BANDS: [&str; 5] = ["blue", "green", "red", "nir", "swir"];
    let words: Vec<&str> = w.text.split_whitespace().collect();
    if words.len() > BANDS.len() {
        return Err(tl!("Five bands at most: blue green red NIR SWIR").to_string());
    }
    let mut params = json!({"layer": w.layer, "index": idx});
    for (key, word) in BANDS.iter().zip(&words) {
        if let Some(v) = whole_or_typed(word) {
            params[*key] = v;
        }
    }
    Ok(params)
}

/// The viewshed's parameters from the pane, seen from `at`: an empty radius field leaves the
/// radius out, so the command takes the whole DEM.
fn viewshed_params(w: &Workflow, at: rustgis_engine::geom::Coord) -> Value {
    let mut params = json!({"layer": w.layer, "lon": at.x, "lat": at.y});
    // Empty: the command's own (1.7 m up; the whole raster).
    for (key, text) in [("height", &w.number), ("radius", &w.number2)] {
        if let Some(v) = typed(text) {
            params[key] = v;
        }
    }
    if w.nearest_heights {
        params["heights"] = json!("nearest");
    }
    params
}

/// The resample's parameters from the pane: the factor as typed, not rounded, a whole number as an
/// integer, so the app and the command line take the same value (one that isn't a whole number
/// from 2 to 64 is refused); an empty field leaves it out, for the command's 2.
fn resample_params(w: &Workflow) -> Value {
    let mut params = json!({"layer": w.layer, "operation": "resample"});
    // A whole number goes as one, so a refusal names it as typed ("factor 1", not "1.0").
    if let Some(v) = whole_or_typed(&w.number) {
        params["factor"] = v;
    }
    params
}

/// The sections of the Workflows pane: (id, title).
pub const SECTIONS: &[(&str, &str)] = &[
    ("rasterFunctions", "Raster Functions"),
    ("functionEditor", "Function Editor"),
    ("suitability", "Suitability Modeler"),
    ("zonalStats", "Zonal Statistics"),
    ("mosaic", "Mosaic Rasters"),
    ("visibility", "Visibility Analysis"),
    ("lineOfSight", "Exploratory 3D Analysis"),
    ("interpolate", "Geostatistical Wizard"),
    ("network", "Network Analysis"),
    ("neighborhood", "Neighborhood Explorer"),
    ("simulation", "Simulation"),
    ("profile", "Data Engineering"),
    ("explore", "Exploratory Analysis"),
    ("similar", "Embeddings"),
    ("interop", "Data Interop"),
    ("environments", "Environments"),
    ("models", "Model Designer"),
    ("georeference", "Georeference"),
    ("change", "Change Detection"),
    ("trend", "Trend Analysis"),
    ("spectral", "Spectral Analysis"),
    ("classify", "Classification Wizard"),
    ("supervised", "Classification Tools"),
    ("deepLearning", "Deep Learning Tools"),
    ("hosted", "Hosted Imagery"),
    ("indices", "Indices"),
    ("process", "Process"),
    ("pixels", "Pixel Editor"),
    ("mensuration", "Mensuration"),
    ("ortho", "Ortho Mapping"),
    ("reality", "Reality Mapping"),
];

/// The extension (#1752) that owns Workflows section `section`: it is hidden while that
/// extension is off.
pub fn section_extension(section: &str) -> Option<&'static str> {
    match section {
        "georeference" | "change" | "spectral" | "classify" | "supervised" | "deepLearning" | "hosted" | "indices" | "pixels"
        | "mensuration" | "ortho" | "reality" => Some(rustgis_engine::extensions::IMAGERY.id),
        _ => None,
    }
}

/// Whether Workflows section `section` shows: its extension, if it has one, is on.
pub fn section_shown(session: &rustgis_engine::Session, section: &str) -> bool {
    section_extension(section).is_none_or(|e| session.extensions().is_on(e))
}

/// Why Workflows section `section` can't open: its extension is off. `None` when it can.
pub fn section_blocked(session: &rustgis_engine::Session, section: &str) -> Option<String> {
    let e = section_extension(section).and_then(rustgis_engine::extensions::get)?;
    (!session.extensions().is_on(e.id)).then(|| {
        crate::i18n::fmt(
            "{section} is part of the {name} extension, which is off; turn it on in Plugins › Extensions",
            &[("section", tl_raw!(SECTIONS.iter().find(|s| s.0 == section).map_or(section, |s| s.1))), ("name", tl_raw!(e.name))],
        )
    })
}

/// Starts picking `needed` map points for a workflow.
fn pick_button(app: &mut RustGisApp, ui: &mut Ui, purpose: &'static str, needed: usize, label: &str) {
    // An edit of a row is a pick too, but not this button's: it shows off, and pressing it starts the pick that adds rows.
    let editing = purpose == GCP_PURPOSE && app.workflow.georef_edit.is_some();
    let active = app.workflow.pick.as_ref().is_some_and(|p| p.purpose == purpose) && !editing;
    if ui.selectable_label(active, tl!(label)).clicked() {
        app.workflow.georef_edit = None;
        if purpose == GCP_PURPOSE {
            app.workflow.georef_move = None;
        }
        app.workflow.pick = if active { None } else { Some(Pick { purpose, needed, points: Vec::new() }) };
    }
}

/// The picked points once a pick is complete (and clears it).
fn picked(app: &mut RustGisApp, purpose: &str) -> Option<Vec<rustgis_engine::geom::Coord>> {
    let done = app.workflow.pick.as_ref().is_some_and(|p| p.purpose == purpose && p.points.len() >= p.needed);
    if done { app.workflow.pick.take().map(|p| p.points) } else { None }
}

/// The section the pane shows: none yet (the pane never opened), or one whose extension was turned
/// off while it was open, is the first.
fn settle_section(app: &mut RustGisApp) {
    if app.workflow.section.is_empty() || !section_shown(&app.session, app.workflow.section) {
        // Its map pick ends with it (a pick started elsewhere, with no section open, stays).
        if !app.workflow.section.is_empty() {
            app.workflow.pick = None;
        }
        forget_similar(&mut app.workflow);
        forget_route(&mut app.workflow);
        app.workflow.section = "rasterFunctions";
    }
}

/// Asks where to save the mesh of the raster `params` names, then writes it on another thread. A
/// refusal is shown in the pane that asked, or as a notice once it shows another section.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn export_mesh(app: &mut RustGisApp, name: &str, mut params: Value) {
    let section = app.workflow.section;
    // By its id, as another raster may take its name while the file is asked for.
    if let Ok(id) = app.session.layer_id(&params) {
        params["layer"] = json!(id);
    }
    let asked = app.ask_export("imagery.mesh", params, name, ("obj", tl!("3D mesh")), move |app, ran| {
        let error = ran.as_ref().err().cloned();
        if app.workflow.section == section {
            app.workflow.error = error;
        } else if let Some(error) = error {
            app.session.notify(error, true);
        }
        ran
    });
    if app.workflow.section == section {
        app.workflow.error = asked.err();
    }
}

/// Draws the active workflow form; raster functions share their step parameters with the
/// Function Editor so Apply and Add Step honor the same choices.
pub fn workflows(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    settle_section(app);
    // Before any section's picker: the closed project's layer name goes once, and a layer picked since stays.
    forget_other_projects_points(app);
    // Follow the admitted raster before the shared picker replaces a vanished name.
    crate::spectralui::follow_rename(app);
    egui::ComboBox::from_id_salt("wf_section")
        .selected_text(tl!(SECTIONS.iter().find(|s| s.0 == app.workflow.section).map_or("", |s| s.1)))
        .width(ui.available_width() - 8.0)
        .show_ui(ui, |ui| {
            for (id, title) in SECTIONS.iter().filter(|s| section_shown(&app.session, s.0)) {
                if ui.selectable_label(app.workflow.section == *id, tl!(*title)).clicked()
                    && (app.workflow.section != "similar" || *id != "similar")
                    && (app.workflow.section != "network" || *id != "network")
                {
                    forget_similar(&mut app.workflow);
                    forget_route(&mut app.workflow);
                    app.workflow.section = id;
                    app.workflow.result = None;
                    app.workflow.georef_answered = None;
                    app.workflow.error = None;
                    app.workflow.pick = None;
                }
            }
        })
        .response
        .on_hover_text(tl!("Workflow"));
    let map = app.session.map();
    let rasters: Vec<String> = map.layers.iter().filter(|l| l.is_raster()).map(|l| l.name.clone()).collect();
    let features: Vec<String> = map.layers.iter().filter(|l| !l.is_raster() && !l.graphics).map(|l| l.name.clone()).collect();
    let by_type = |g: rustgis_engine::data::GeometryType| -> Vec<String> {
        map.layers.iter().filter(|l| !l.is_raster() && l.geometry_type() == g).map(|l| l.name.clone()).collect()
    };
    let (points, lines, polygons) = (
        by_type(rustgis_engine::data::GeometryType::Point),
        by_type(rustgis_engine::data::GeometryType::Polyline),
        by_type(rustgis_engine::data::GeometryType::Polygon),
    );
    let fields_of = |n: &str, numeric: bool| -> Vec<String> {
        map.layer_by_name(n)
            .map(|l| l.dataset.fields.iter().filter(|f| !numeric || f.ty.is_numeric()).map(|f| f.name.clone()).collect())
            .unwrap_or_default()
    };
    let numeric = fields_of(&app.workflow.layer, true);
    let w = &mut app.workflow;
    let inputs = match w.section {
        "rasterFunctions" | "functionEditor" | "suitability" | "visibility" | "lineOfSight" | "georeference" | "change" | "spectral"
        | "classify" | "supervised" | "deepLearning" | "hosted" | "indices" | "process" | "pixels" | "mensuration" | "reality"
        | "zonalStats"
        // The trend's one-layer mode takes a raster (a Zarr variable, or a raster of several bands).
        | "trend" => &rasters,
        "interpolate" => &points,
        "network" => &lines,
        "simulation" => &polygons,
        _ => &features,
    };
    if !inputs.contains(&w.layer) {
        let layer = inputs.first().cloned().unwrap_or_default();
        if (w.section == "similar" || w.section == "network") && w.layer != layer {
            forget_similar(w);
            forget_route(w);
            (w.result, w.error) = (None, None);
        }
        if matches!(w.section, "profile" | "explore") && w.layer != layer {
            forget_rows(w);
            (w.result, w.error) = (None, None);
        }
        if w.section == "georeference" && w.georef_owner.is_none() && w.layer != layer {
            forget_georef_answer(w);
        }
        w.layer = layer;
    }
    if (w.section == "zonalStats" || w.section == "process") && !polygons.contains(&w.layer2) {
        w.layer2 = polygons.first().cloned().unwrap_or_default();
    }
    ui.add_space(6.0);
    match app.workflow.section {
        "rasterFunctions" | "functionEditor" => {
            heading(ui, if app.workflow.section == "rasterFunctions" { "Apply a function to a raster" } else { "Chain functions" });
            combo(ui, "wf_r", "Layer", &mut app.workflow.layer, &rasters);
            let funcs: Vec<String> =
                ["slope", "aspect", "hillshade", "ndvi", "bandMath", "threshold"].iter().map(|s| s.to_string()).collect();
            if app.workflow.function.is_empty() {
                app.workflow.function = "hillshade".into();
            }
            ui.horizontal(|ui| {
                combo(ui, "wf_f", "Function", &mut app.workflow.function, &funcs);
                match app.workflow.function.as_str() {
                    "bandMath" => {
                        ui.add(egui::TextEdit::singleline(&mut app.workflow.text).hint_text("(b4-b3)/(b4+b3)").desired_width(120.0));
                    }
                    "threshold" => {
                        ui.add(egui::TextEdit::singleline(&mut app.workflow.number).hint_text(tl!("value")).desired_width(70.0));
                    }
                    _ => {}
                }
            });
            if app.workflow.function == "slope" {
                ui.horizontal(|ui| {
                    let label = ui.label(tl!("Slope units"));
                    egui::ComboBox::from_id_salt("wf_slope_units")
                        .selected_text(if app.workflow.slope_percent { tl!("Percent") } else { tl!("Degrees (0–90)") })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut app.workflow.slope_percent, false, tl!("Degrees (0–90)"));
                            ui.selectable_value(&mut app.workflow.slope_percent, true, tl!("Percent"));
                        })
                        .response
                        .labelled_by(label.id);
                });
            }
            if matches!(app.workflow.function.as_str(), "slope" | "aspect" | "hillshade") {
                ui.horizontal(|ui| {
                    let label = ui.label(tl!("Method"));
                    egui::ComboBox::from_id_salt("wf_terrain_method")
                        .selected_text(if app.workflow.terrain_ground { tl!("Ground") } else { tl!("Planar") })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut app.workflow.terrain_ground, false, tl!("Planar"));
                            ui.selectable_value(&mut app.workflow.terrain_ground, true, tl!("Ground"));
                        })
                        .response
                        .labelled_by(label.id);
                });
            }
            if app.workflow.section == "rasterFunctions" {
                if ui.button(tl!("Apply")).clicked() {
                    match function_step(&app.workflow) {
                        Ok(mut p) => {
                            p["layer"] = json!(app.workflow.layer);
                            run(app, "raster.function", p);
                        }
                        Err(e) => app.workflow.error = Some(e),
                    }
                }
            } else {
                ui.horizontal(|ui| {
                    if ui.button(tl!("Add Step")).clicked() {
                        add_step(&mut app.workflow);
                    }
                    if ui.button(tl!("Clear")).clicked() {
                        app.workflow.chain.clear();
                    }
                });
                for (i, st) in app.workflow.chain.iter().enumerate() {
                    let v: Value = serde_json::from_str(st).unwrap_or_default();
                    ui.label(egui::RichText::new(format!("{}. {}", i + 1, v["function"].as_str().unwrap_or(""))).small());
                }
                if !app.workflow.chain.is_empty() && ui.button(tl!("Run Chain")).clicked() {
                    let steps: Vec<Value> = app.workflow.chain.iter().filter_map(|s| serde_json::from_str(s).ok()).collect();
                    run(app, "raster.functionChain", json!({"layer": app.workflow.layer, "steps": steps}));
                }
            }
        }
        "suitability" => {
            heading(ui, "Score two rasters 1–10 and weight them");
            ui.label(egui::RichText::new(tl!("High values of the first raster and low values of the second score best.")).small().weak());
            combo(ui, "wf_s1", "First raster", &mut app.workflow.layer, &rasters);
            combo(ui, "wf_s2", "Second raster", &mut app.workflow.layer2, &rasters);
            ui.horizontal(|ui| {
                let input_label = ui.label(tl!("Weights"));
                ui.add(egui::TextEdit::singleline(&mut app.workflow.number).hint_text("1").desired_width(40.0)).labelled_by(input_label.id);
                ui.add(egui::TextEdit::singleline(&mut app.workflow.number2).hint_text("1").desired_width(40.0))
                    .labelled_by(input_label.id);
            });
            if ui.button(tl!("Run")).clicked() {
                let crit = |app: &RustGisApp, n: &str, high: bool, w: Option<Value>| -> Value {
                    let st = app
                        .session
                        .map()
                        .layer_by_name(n)
                        .and_then(|l| l.raster.as_ref())
                        .and_then(|r| r.preview_ok("listing workflow inputs"))
                        .and_then(|d| d.bands.first())
                        .map(|b| (b.stats.min, b.stats.max))
                        .unwrap_or((0.0, 1.0));
                    let step = (st.1 - st.0) / 10.0;
                    // A constant raster gives empty middle ranges: they match nothing, so leave them out.
                    let ranges: Vec<Value> = (0..10)
                        .filter_map(|i| {
                            let lo = if i == 0 { f64::MIN } else { st.0 + step * i as f64 };
                            let hi = if i == 9 { f64::MAX } else { st.0 + step * (i + 1) as f64 };
                            (lo < hi).then(|| json!([lo, hi, if high { i + 1 } else { 10 - i }]))
                        })
                        .collect();
                    let mut c = json!({"layer": n, "ranges": ranges});
                    // Empty: the command's weight of 1.
                    if let Some(w) = w {
                        c["weight"] = w;
                    }
                    c
                };
                match suitability_weights(&app.workflow) {
                    Ok([w1, w2]) => {
                        let c1 = crit(app, &app.workflow.layer, true, w1);
                        let c2 = crit(app, &app.workflow.layer2, false, w2);
                        run(app, "analysis.suitability", json!({"criteria": [c1, c2]}));
                    }
                    Err(e) => app.workflow.error = Some(e),
                }
            }
        }
        "zonalStats" => {
            heading(ui, "Calculate raster statistics per polygon");
            ui.label(egui::RichText::new(tl!("Raster layer")).small().weak());
            combo(ui, "wf_zs_raster", "Raster layer", &mut app.workflow.layer, &rasters);
            ui.label(egui::RichText::new(tl!("Polygon layer")).small().weak());
            combo(ui, "wf_zs_poly", "Polygon layer", &mut app.workflow.layer2, &polygons);
            if app.session.map().layer_by_name(&app.workflow.layer2).is_some_and(|l| !l.selection.is_empty()) {
                ui.label(egui::RichText::new(tl!("Only selected polygons will be included in the output.")).small().weak());
            }
            ui.horizontal(|ui| {
                let band_label = ui.label(tl!("Band"));
                ui.add(egui::TextEdit::singleline(&mut app.workflow.zonal_stats.bands).hint_text("1").desired_width(40.0))
                    .labelled_by(band_label.id);
                let prefix_label = ui.label(tl!("Prefix"));
                ui.add(egui::TextEdit::singleline(&mut app.workflow.zonal_stats.prefix).hint_text("elev").desired_width(70.0))
                    .labelled_by(prefix_label.id);
            });
            ui.horizontal(|ui| {
                let output_label = ui.label(tl!("Output"));
                ui.add(
                    egui::TextEdit::singleline(&mut app.workflow.zonal_stats.output)
                        .hint_text(tl!("output layer name"))
                        .desired_width(120.0),
                )
                .labelled_by(output_label.id);
            });
            let band_str = app.workflow.zonal_stats.bands.trim();
            let raster_data = app
                .session
                .map()
                .layer_by_name(&app.workflow.layer)
                .and_then(|l| l.raster.as_ref())
                .and_then(|r| r.preview_ok("showing workflow input details"));
            let total_bands = raster_data.map_or(0, |d| d.band_count());
            let raster_ready = raster_data.is_some();
            let band_res = rustgis_engine::analysis::zonal_bands(&json!(band_str), total_bands);
            let band_valid = band_res.is_ok();
            let band_err = band_res.err();
            let layers_ready = !app.workflow.layer.is_empty() && !app.workflow.layer2.is_empty();
            let can_run = layers_ready && raster_ready && band_valid;
            if !layers_ready {
                ui.label(egui::RichText::new(tl!("Add a raster and a polygon layer to calculate zonal statistics.")).small().weak());
            } else if !raster_ready {
                ui.label(egui::RichText::new(tl!("Raster data is unavailable.")).small().color(t.amber));
            } else if band_err.is_some() {
                ui.label(egui::RichText::new(tl!("Band must be a positive integer, list of bands, or 'all'.")).small().color(t.amber));
                ui.label(
                    egui::RichText::new(crate::i18n::fmt("Raster has bands 1 to {count}.", &[("count", &total_bands.to_string())]))
                        .small()
                        .color(t.amber),
                );
            }
            if ui.add_enabled(can_run, egui::Button::new(tl!("Calculate Statistics"))).clicked() {
                let mut params = json!({
                    "raster": app.workflow.layer,
                    "polygons": app.workflow.layer2,
                });
                if !band_str.is_empty() {
                    params["bands"] = json!(band_str);
                }
                if !app.workflow.zonal_stats.prefix.trim().is_empty() {
                    params["prefix"] = json!(app.workflow.zonal_stats.prefix.trim());
                }
                if !app.workflow.zonal_stats.output.trim().is_empty() {
                    params["output"] = json!(app.workflow.zonal_stats.output.trim());
                }
                run(app, "gp.zonalStats", params);
            }
        }
        "mosaic" => mosaic_section(app, ui, &rasters),
        "visibility" => {
            heading(ui, "Viewshed from a point");
            combo(ui, "wf_v", "Layer", &mut app.workflow.layer, &rasters);
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut app.workflow.number).hint_text(tl!("observer height m")).desired_width(110.0));
                ui.add(egui::TextEdit::singleline(&mut app.workflow.number2).hint_text(tl!("radius m")).desired_width(80.0));
            });
            // How the ground along each ray is read.
            ui.horizontal_wrapped(|ui| {
                let label = ui.label(tl!("Ground heights"));
                let (nearest, between) = (tl!("Nearest cell"), tl!("Between cells (bilinear)"));
                egui::ComboBox::from_id_salt("wf_v_heights")
                    .selected_text(if app.workflow.nearest_heights { nearest } else { between })
                    .width(crate::widgets::fit(ui, 180.0))
                    .truncate()
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut app.workflow.nearest_heights, false, between);
                        ui.selectable_value(&mut app.workflow.nearest_heights, true, nearest);
                    })
                    .response
                    .labelled_by(label.id)
                    .on_hover_text(tl!(
                        "How the ground between the observer and a cell is read: the cell each point falls in, or between the cells' centres. Between cells is an estimate too, but closer on ground that bulges, a hill seen from its top, where the nearest cell can hide cells just inside the horizon."
                    ));
            });
            pick_button(app, ui, "viewshed", 1, "Click the observer on the map");
            if let Some(p) = picked(app, "viewshed").and_then(|v| v.first().copied()) {
                let params = viewshed_params(&app.workflow, p);
                run(app, "analysis.viewshed", params);
            }
        }
        "lineOfSight" => {
            heading(ui, "Line of sight between two points");
            combo(ui, "wf_l", "Layer", &mut app.workflow.layer, &rasters);
            pick_button(app, ui, "los", 2, "Click the observer, then the target");
            if let Some(p) = picked(app, "los")
                && let (Some(a), Some(b)) = (p.first(), p.get(1))
            {
                run(app, "analysis.lineOfSight", json!({"layer": app.workflow.layer, "from": [a.x, a.y], "to": [b.x, b.y]}));
            }
        }
        "interpolate" => {
            heading(ui, "Interpolate a surface from points (IDW)");
            combo(ui, "wf_i", "Layer", &mut app.workflow.layer, &points);
            combo(ui, "wf_if", "Field", &mut app.workflow.field, &numeric);
            // Empty: the environment's system, else the projected one the layer holds its
            // coordinates in, else the one it was read in, else the project's, else degrees; the
            // hint shows which.
            let project = app.session.project.coordinate_system;
            let systems = app.session.map().layer_by_name(&app.workflow.layer).map(|l| (l.dataset.coord_crs(), l.dataset.crs, project));
            // The run's choice; kept for the layer's systems, so a projection isn't built every
            // frame.
            let layer_crs = match (systems, app.workflow.layer_system) {
                (Some(c), Some((seen, chosen))) if seen == c => chosen,
                (Some((held, read_in, project)), _) => {
                    use rustgis_engine::analysis::layer_raster_crs;
                    let from = if rustgis_engine::analysis::works_in(held) { Some(held) } else { read_in };
                    let chosen = match layer_raster_crs(from) {
                        Some(c) => c.ok(),
                        None => layer_raster_crs(project).and_then(Result::ok),
                    };
                    app.workflow.layer_system = Some(((held, read_in, project), chosen));
                    chosen
                }
                (None, _) => None,
            };
            let empty_crs = app.session.project.gp_env.projected.map(|g| g.crs).or(layer_crs);
            let degrees = app.workflow.crs.trim().is_empty() && empty_crs.is_none();
            ui.add(
                egui::TextEdit::singleline(&mut app.workflow.crs)
                    .hint_text(match empty_crs {
                        Some(c) => c.label(),
                        None => tl!("projected system (EPSG:32616), or degrees").to_string(),
                    })
                    .desired_width(f32::INFINITY),
            );
            // A cell size typed for one system means nothing in another: when the system the surface
            // will be made in changes (typed here, or the environment's), the size is cleared.
            let system = match app.workflow.crs.trim() {
                "" => empty_crs.map(|c| c.code()).unwrap_or_default(),
                typed => typed.to_string(),
            };
            if system != app.workflow.wizard_system {
                app.workflow.number.clear();
                app.workflow.wizard_system = system;
            }
            ui.horizontal(|ui| {
                let hint = if degrees { tl!("cell size °") } else { tl!("cell size") };
                ui.add(egui::TextEdit::singleline(&mut app.workflow.number).hint_text(hint).desired_width(80.0));
                ui.add(egui::TextEdit::singleline(&mut app.workflow.number2).hint_text(tl!("power 2")).desired_width(60.0));
            });
            if ui.button(tl!("Run")).clicked() {
                match interpolate_params(&app.workflow) {
                    Ok(p) => run(app, "analysis.interpolate", p),
                    Err(e) => app.workflow.error = Some(e),
                }
            }
        }
        "network" => {
            heading(ui, "Shortest route over a line network");
            let before = app.workflow.layer.clone();
            combo(ui, "wf_n", "Layer", &mut app.workflow.layer, &lines);
            if app.workflow.layer != before {
                forget_route(&mut app.workflow);
                (app.workflow.result, app.workflow.error) = (None, None);
            }
            let cost_fields = fields_of(&app.workflow.layer, true);
            let cost_before = app.workflow.field.clone();
            ui.horizontal(|ui| {
                ui.label(tl!("Cost"));
                let mut options = vec![String::new()];
                options.extend(cost_fields);
                combo(ui, "wf_nc", "Cost", &mut app.workflow.field, &options);
            });
            let joins_before = (app.workflow.route_ends, app.workflow.route_level.clone());
            let mut levels = vec![String::new()];
            levels.extend(fields_of(&app.workflow.layer, false));
            if !levels.contains(&app.workflow.route_level) {
                app.workflow.route_level.clear();
            }
            ui.horizontal(|ui| {
                ui.label(tl!("Connect At"));
                let (any, ends) = (tl!("Any vertex"), tl!("Line ends"));
                egui::ComboBox::from_id_salt("wf_nj")
                    .selected_text(if app.workflow.route_ends { ends } else { any })
                    .width(180.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut app.workflow.route_ends, false, any);
                        ui.selectable_value(&mut app.workflow.route_ends, true, ends);
                    })
                    .response
                    .on_hover_text(tl!("Where lines join: at any vertex they share, or only where both end."));
            });
            if !app.workflow.route_ends {
                ui.horizontal(|ui| {
                    ui.label(tl!("Level Field"));
                    combo(
                        ui,
                        "wf_nl",
                        "Lines at different levels join only where both end, so a bridge doesn't join the road beneath it.",
                        &mut app.workflow.route_level,
                        &levels,
                    );
                });
            }
            if app.workflow.field != cost_before || joins_before != (app.workflow.route_ends, app.workflow.route_level.clone()) {
                forget_route(&mut app.workflow);
                (app.workflow.result, app.workflow.error) = (None, None);
            }
            pick_button(app, ui, "route", 2, "Click the start, then the end");
            if let Some(p) = picked(app, "route")
                && let (Some(a), Some(b)) = (p.first(), p.get(1))
            {
                let mut params = json!({"layer": app.workflow.layer, "from": [a.x, a.y], "to": [b.x, b.y], "snapDistance": 50_000});
                if !app.workflow.field.is_empty() {
                    params["costField"] = json!(app.workflow.field);
                }
                if app.workflow.route_ends {
                    params["connect"] = json!("Line ends");
                } else if !app.workflow.route_level.is_empty() {
                    params["levelField"] = json!(app.workflow.route_level);
                }
                #[cfg(not(target_arch = "wasm32"))]
                start_route(app, params);
                #[cfg(target_arch = "wasm32")]
                run(app, "analysis.route", params);
            }
            #[cfg(not(target_arch = "wasm32"))]
            if app.workflow.route_request.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tl!("Running…"));
                });
            }
        }
        "neighborhood" => {
            heading(ui, "What's near a point");
            ui.add(egui::TextEdit::singleline(&mut app.workflow.number).hint_text(tl!("radius km")).desired_width(80.0));
            pick_button(app, ui, "near", 1, "Click a point on the map");
            if let Some(p) = picked(app, "near").and_then(|v| v.first().copied()) {
                // The click that finished the pick is used up, as for any workflow: a refused radius is
                // said, and the point is clicked again once the box is right.
                match neighborhood_params(&app.workflow, p) {
                    Ok(params) => run(app, "analysis.neighborhood", params),
                    Err(e) => app.workflow.error = Some(e),
                }
            }
        }
        "simulation" => {
            heading(ui, "Random points in polygons");
            combo(ui, "wf_sim", "Layer", &mut app.workflow.layer, &polygons);
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut app.workflow.number).hint_text(tl!("points each")).desired_width(80.0));
                ui.add(egui::TextEdit::singleline(&mut app.workflow.number2).hint_text(tl!("seed")).desired_width(60.0));
            });
            if ui.button(tl!("Run")).clicked() {
                run_simulation(app);
            }
            #[cfg(not(target_arch = "wasm32"))]
            if app.workflow.simulate_request.1 {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tl!("Running…"));
                });
            }
        }
        "profile" | "explore" => {
            heading(ui, if app.workflow.section == "profile" { "Profile every field" } else { "Histograms and correlations" });
            let before = app.workflow.layer.clone();
            combo(ui, "wf_p", "Layer", &mut app.workflow.layer, &features);
            if app.workflow.layer != before {
                forget_rows(&mut app.workflow);
                (app.workflow.result, app.workflow.error) = (None, None);
            }
            let cmd = if app.workflow.section == "profile" { "data.profile" } else { "data.explore" };
            if ui.button(tl!("Run")).clicked() {
                run(app, cmd, json!({"layer": app.workflow.layer}));
            }
            #[cfg(not(target_arch = "wasm32"))]
            if app.workflow.rows_request.1 == Some(cmd) {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tl!("Running…"));
                });
            }
        }
        "similar" => {
            heading(ui, "Features most like the selected one");
            let before = app.workflow.layer.clone();
            combo(ui, "wf_e", "Layer", &mut app.workflow.layer, &features);
            if app.workflow.layer != before {
                forget_similar(&mut app.workflow);
                (app.workflow.result, app.workflow.error) = (None, None);
            }
            if ui.button(tl!("Find Similar")).clicked() {
                #[cfg(not(target_arch = "wasm32"))]
                start_similar(app);
                #[cfg(target_arch = "wasm32")]
                run(app, "data.similar", json!({"layer": app.workflow.layer, "count": 10}));
            }
            #[cfg(not(target_arch = "wasm32"))]
            if app.workflow.similar_request.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tl!("Running…"));
                });
            }
        }
        "interop" => {
            heading(ui, "Convert a layer to another format");
            combo(ui, "wf_x", "Layer", &mut app.workflow.layer, &features);
            let formats: Vec<String> = ["kml", "gpx", "wkt", "geojson", "csv"].iter().map(|s| s.to_string()).collect();
            // Another section's choice (a method, a transformation) isn't a format.
            if !formats.contains(&app.workflow.format) {
                app.workflow.format = "kml".into();
            }
            combo(ui, "wf_xf", "Format", &mut app.workflow.format, &formats);
            if ui.button(tl!("Convert…")).clicked() {
                app.workflow.error = None;
                if let Err(e) = convert_layer(app) {
                    app.workflow.error = Some(e);
                }
            }
        }
        "environments" => {
            heading(ui, "Where tools work");
            let env = app.session.project.gp_env.clone();
            let shown = env
                .extent
                .map(|e| format!("{:.2}, {:.2} – {:.2}, {:.2}", e.min_x, e.min_y, e.max_x, e.max_y))
                .unwrap_or_else(|| tl!("Everywhere").to_string());
            ui.label(egui::RichText::new(crate::i18n::fmt("Extent: {extent}", &[("extent", &shown)])).small());
            ui.horizontal_wrapped(|ui| {
                for (label, v) in [("Map View", json!("view")), ("Full Extent", json!("full")), ("Everywhere", Value::Null)] {
                    if ui.button(tl!(label)).clicked() {
                        run(app, "gp.env", json!({"extent": v}));
                    }
                }
            });
            let system =
                env.projected.map(|g| g.crs.label()).unwrap_or_else(|| tl!("the layer's projected system, else degrees").to_string());
            let cells = env.cell_in(env.projected.map_or(rustgis_engine::data::raster::Crs::LonLat, |g| g.crs));
            // A size in degrees is used only for a surface in degrees: said so, also beside a system
            // with no size of its own.
            let degrees = |c: f64| crate::i18n::fmt("{c}° (in degrees only)", &[("c", &c.to_string())]);
            let cells = match (cells, env.projected) {
                (Some(c), Some(_)) => c.to_string(),
                (Some(c), None) => degrees(c),
                (None, _) => match env.cell_size {
                    Some(d) => crate::i18n::fmt("the tool's own; {d}", &[("d", &degrees(d))]),
                    None => tl!("the tool's own").to_string(),
                },
            };
            ui.label(
                egui::RichText::new(crate::i18n::fmt("Rasters: {system}, cell size {cells}", &[("system", &system), ("cells", &cells)]))
                    .small(),
            );
            ui.horizontal_wrapped(|ui| {
                let name = ui.label(tl!("Projected system"));
                let recent = app.ui.recent_crs.clone();
                let favorites = app.ui.favorite_crs.clone();
                // A row taken fills the box; Set Coordinate System applies it, since another
                // system starts without the cell size set for this one.
                let (edit, _) = crate::crspicker::crs_box(
                    ui,
                    "environment",
                    &mut app.workflow.env_crs,
                    &recent,
                    &favorites,
                    crate::crspicker::Offer::Projected,
                    130.0,
                    "EPSG:32616",
                    t,
                );
                // Named by the label beside it, for a screen reader.
                edit.labelled_by(name.id);
                // An empty box sets nothing; clearing the system is its own button, so a click never
                // clears it and its cell size by accident. Cleared, a run takes the layer's system.
                let typed = app.workflow.env_crs.trim().to_string();
                if ui.add_enabled(!typed.is_empty(), egui::Button::new(tl!("Set Coordinate System"))).clicked() {
                    let crs = crate::dialogs::typed_crs(&typed);
                    run(app, "gp.env", json!({"crs": crs}));
                    if app.workflow.error.is_none() {
                        app.remember_crs_if_listed(&crs);
                    }
                }
                if ui.add_enabled(env.projected.is_some(), egui::Button::new(tl!("Clear Coordinate System"))).clicked() {
                    run(app, "gp.env", json!({"crs": null}));
                }
            });
            ui.horizontal(|ui| {
                let hint = if env.projected.is_some() { tl!("cell size") } else { tl!("cell size °") };
                ui.add(egui::TextEdit::singleline(&mut app.workflow.env_cell).hint_text(hint).desired_width(80.0));
                if ui.button(tl!("Set Cell Size")).clicked() {
                    // Empty clears the size; text that isn't a number is refused, not taken as empty.
                    let typed = app.workflow.env_cell.trim().to_string();
                    match typed.parse::<f64>() {
                        // `inf` and `NaN` parse, but aren't sizes (and go out as null, which clears).
                        Ok(v) if v.is_finite() => run(app, "gp.env", json!({"cellSize": v})),
                        Err(_) if typed.is_empty() => run(app, "gp.env", json!({"cellSize": null})),
                        _ => {
                            app.workflow.error = Some(crate::i18n::fmt("'{size}' isn't a cell size: give a number", &[("size", &typed)]));
                        }
                    }
                }
            });
        }
        "georeference" => {
            app.workflow.georef_drawn_pass = Some(ui.ctx().cumulative_pass_nr());
            // A table hidden by the user is hidden while it has points: the first of the next ones brings it back.
            if app.workflow.georef.is_empty() {
                app.workflow.georef_table_hidden = false;
            }
            refresh_kept_fit(app);
            heading(ui, "Place a raster on the map");
            georef_claim(app);
            georef_crs_settle(app);
            georef_record(&mut app.workflow);
            georef_history_layer_chosen(app);
            let shown = app.workflow.layer.clone();
            combo(ui, "wf_g", "Layer", &mut app.workflow.layer, &rasters);
            if app.workflow.layer != shown {
                let picked = std::mem::replace(&mut app.workflow.layer, shown);
                georef_layer_picked(app, &picked);
            }
            ui.label(
                egui::RichText::new(tl!(
                    "Stretch it over the map view, or give control points: the column and row in the raster, and the coordinates where it belongs, in the system chosen below (the map's own, or WGS 84 longitude and latitude)."
                ))
                .small()
                .weak(),
            );
            // In the map's own system on a flat map, so the raster fills the view as drawn.
            if ui.button(tl!("Fit To Map View")).clicked() {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    app.workflow.georef_request = app.workflow.georef_request.wrapping_add(1);
                }
                match georef_target(app) {
                    Ok((id, _)) => start_georef(app, "raster.georeference", json!({"layer": id, "extent": "view"})),
                    Err(e) => show(app, Err(e)),
                }
            }
            georef_forget_undone(app);
            georef_crs_selector(app, ui);
            if app.workflow.georef.is_empty() {
                ui.label(egui::RichText::new(tl!("No control points yet.")).small().weak());
            }
            ui.horizontal_wrapped(|ui| {
                // A local engineering drawing's map has no longitude/latitude to pick (#1971).
                if app.session.map().projection == rustgis_engine::map::Projection::Engineering {
                    ui.add_enabled(false, egui::Button::new(tl!("Pick on Map")))
                        .on_disabled_hover_text(tl!("A local engineering drawing's map has no place on the globe to pick points on"));
                } else {
                    pick_button(app, ui, GCP_PURPOSE, 2, "Pick on Map");
                }
                // A scan laid over the map, not yet fitted, can be put nearer its place by hand first (#5876).
                if georef_scan_movable(app).is_some() {
                    let flat = georef_move_flat(app);
                    let on = app.workflow.georef_move.is_some();
                    let button = ui
                        .add_enabled(flat, egui::Button::selectable(on, tl!("Move Scan")))
                        .on_hover_text(tl!("Drag the scan over the map to move it, or a corner of it to scale it"))
                        .on_disabled_hover_text(tl!(
                            "Move Scan needs the Web Mercator map facing north and looking straight down: leave the globe or another projection, Reset North and level the tilt"
                        ));
                    if button.clicked() {
                        georef_toggle_move(app);
                    }
                    // While Move Scan is on, the angle can be typed as well as dragged (#5932): Enter applies it.
                    if georef_move_active(app).is_some() {
                        let turn_label = ui.label(tl!("Turn (°)"));
                        let shown = app.workflow.georef_turn.clone().unwrap_or_else(|| format!("{}", georef_scan_turn(app)));
                        let mut text = shown;
                        let field = ui
                            .add(egui::TextEdit::singleline(&mut text).desired_width(52.0))
                            .labelled_by(turn_label.id)
                            .on_hover_text(tl!("Degrees clockwise about the centre of the scan, or drag the round handle above it. Enter applies it"));
                        if field.changed() {
                            app.workflow.georef_turn = Some(text.clone());
                        }
                        if field.lost_focus() {
                            // Enter applies the angle typed and Esc drops it; a click away keeps it in the field until one of them.
                            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                if let Some(typed) = app.workflow.georef_turn.take() {
                                    georef_turn_typed(app, &typed);
                                }
                            } else if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                app.workflow.georef_turn = None;
                            }
                        }
                    } else {
                        // The field is gone with the mode: what was typed in it and not applied goes too.
                        app.workflow.georef_turn = None;
                    }
                }
                if ui.button(tl!("Add Row")).on_hover_text(tl!("Type the point's numbers yourself")).clicked() {
                    app.workflow.georef.push((true, Default::default()));
                }
                // The table's own history, not the project's: the tooltips say so, as Mod+Z is the project's (#6411).
                let can = georef_can_step(&app.workflow);
                let undo = ui.add_enabled(can[0], egui::Button::new(tl!("Undo Points")));
                let redo = ui.add_enabled(can[1], egui::Button::new(tl!("Redo Points")));
                let kept = crate::i18n::fmt(
                    "Undo the last change of the points table. The last {steps} changes are kept, up to {mb} MB. The project's Undo (Mod+Z) is not changed by it",
                    &[("steps", &GEOREF_HISTORY_STEPS.to_string()), ("mb", &(GEOREF_HISTORY_BYTES >> 20).to_string())],
                );
                if undo.on_hover_text(kept).clicked()
                    && let Err(e) = app.run("ui.georeference.undoPoints", json!({}))
                    && app.workflow.error.as_ref() != Some(&e)
                {
                    app.session.notify(e, true);
                }
                if redo.on_hover_text(tl!("Bring back the last change of the points table that Undo Points took back")).clicked()
                    && let Err(e) = app.run("ui.georeference.redoPoints", json!({}))
                    && app.workflow.error.as_ref() != Some(&e)
                {
                    app.session.notify(e, true);
                }
                if app.workflow.georef_history.dropped {
                    ui.label(egui::RichText::new(tl!("Older changes of the points table are no longer kept")).small().weak());
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.button(tl!("Load Points…")).clicked() {
                    georefpoints::load(app);
                }
                // A fitted scan's own points come back with one click, over an empty table only.
                if !has_typed_points(&app.workflow)
                    && georef_has_saved_points(app)
                    && ui
                        .button(tl!("Load Fit's Points"))
                        .on_hover_text(tl!("Fill the table with the points this scan was fitted with. Apply then uses the points' system, an automatic cell size and bilinear resampling (nearest for a palette image)"))
                        .clicked()
                {
                    georef_load_saved(app);
                }
                let mut format = None;
                ui.menu_button(tl!("Save Points…"), |ui| {
                    if ui.button(tl!("QGIS points (.points)")).clicked() {
                        format = Some("points");
                    }
                    if ui.button(tl!("IIIF Georeference Annotation (.json)")).clicked() {
                        format = Some("iiif");
                    }
                    if ui.button(tl!("CSV (.csv)")).clicked() {
                        format = Some("csv");
                    }
                    if format.is_some() {
                        ui.close();
                    }
                });
                if let Some(format) = format {
                    georefpoints::save(app, format);
                }
                // The table under the map can be put away, and brought back, once there are points.
                if !app.workflow.georef.is_empty() {
                    let label = if app.workflow.georef_table_hidden { tl!("Show Table") } else { tl!("Hide Table") };
                    if ui.button(label).on_hover_text(tl!("The control points' table, under the map")).clicked() {
                        app.workflow.georef_table_hidden = !app.workflow.georef_table_hidden;
                    }
                }
            });
            if app.workflow.georef_edit.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                georef_end_edit(&mut app.workflow);
            }
            georef_pick(app);
            if app.workflow.pick.as_ref().is_some_and(|p| p.purpose == GCP_PURPOSE) {
                let next = if app.workflow.georef_image.is_none() {
                    tl!("1. Click the point on the image")
                } else {
                    tl!("2. Click where it belongs on the map")
                };
                if let Some(row) = app.workflow.georef_edit {
                    let editing = crate::i18n::fmt("Editing point {n}: Esc to stop", &[("n", &(row + 1).to_string())]);
                    ui.label(egui::RichText::new(editing).small().strong());
                }
                ui.label(egui::RichText::new(next).small().weak());
            }
            // A fitted scan whose fit can't be made again draws no image points: say why, as a click on it does.
            let unmade = georef_active_raster(app)
                .and_then(|l| l.raster.as_ref()?.georef.as_ref())
                .and_then(|saved| app.workflow.georef_kept.as_ref().filter(|(_, held, _)| held == saved))
                .and_then(|(_, _, fit)| fit.as_ref().err().cloned());
            if let Some(why) = unmade {
                let note = crate::i18n::fmt("The image points are not drawn: {why}", &[("why", &why)]);
                ui.label(egui::RichText::new(note).small().weak());
            }
            let choices: Vec<String> = GEOREF_CHOICES.iter().map(|(label, _)| label.to_string()).collect();
            if !choices.contains(&app.workflow.transform) {
                // Today's behaviour until another is chosen: Apply keeps the pixels and only places the raster.
                app.workflow.transform = GEOREF_DEFAULT.into();
            }
            let transform_before = app.workflow.transform.clone();
            egui::ComboBox::from_id_salt("wf_gt")
                .selected_text(crate::i18n::shaped(&georef_label(&app.workflow.transform)))
                .width(180.0)
                .show_ui(ui, |ui| {
                    for o in &choices {
                        ui.selectable_value(&mut app.workflow.transform, o.clone(), crate::i18n::shaped(&georef_label(o)));
                    }
                })
                .response
                .on_hover_text(tl!("Transformation"));
            georef_transform_changed(app, transform_before);
            georef_autofit(app, ui);
            let choice = GEOREF_CHOICES.iter().find(|(label, _)| *label == app.workflow.transform).map_or("", |(_, id)| *id);
            ui.horizontal_wrapped(|ui| {
                let applies = ui.button(tl!("Apply Control Points")).clicked();
                let compare = ui.button(tl!("Compare All")).clicked();
                // A scan is adjusted in its own layer; once it is fitted, this makes the definitive layer from its file when the user is satisfied.
                let scan_layer =
                    georef_active_raster(app).and_then(|l| l.raster.as_ref()).is_some_and(|r| r.is_keepable_scan() && r.georef.is_some());
                let generate = scan_layer
                    && ui
                        .add_enabled(choice != "shift", egui::Button::new(tl!("Generate Result")))
                        .on_hover_text(tl!("Make the georeferenced layer from the scan's file with these points"))
                        .clicked();
                if !(applies || compare || generate) {
                    return;
                }
                // Every attempt is numbered, a refused one too: an older fit still being made doesn't land over it.
                #[cfg(not(target_arch = "wasm32"))]
                {
                    app.workflow.georef_request = app.workflow.georef_request.wrapping_add(1);
                }
                if let Some(why) = georef_entry_error(app) {
                    (app.workflow.result, app.workflow.georef_answered, app.workflow.error) = (None, None, Some(why));
                    return;
                }
                match georef_points(&app.workflow.georef) {
                    Err((point, field)) => {
                        // Refused as a start is: the answer before this attempt is not kept under its error.
                        (app.workflow.result, app.workflow.georef_answered) = (None, None);
                        let field = georef_heads(georef_entry_crs(app))[field].clone();
                        app.workflow.error =
                            Some(crate::i18n::fmt("Point {n}: {field} isn't a number", &[("n", &point.to_string()), ("field", &field)]));
                    }
                    Ok(pts) => {
                        // Automatic picks by the points in use, as `raster.gcpFit` does.
                        let transform = georef_transform(choice, app.workflow.georef.iter().filter(|r| r.0).count());
                        if compare {
                            // An older comparison doesn't show beside these points while this one is made.
                            app.workflow.result = None;
                            app.workflow.georef_fit =
                                Some((app.workflow.layer.clone(), app.workflow.transform.clone(), app.workflow.georef.clone()));
                            start_georef(app, "raster.gcpFit", json!({"points": pts, "compare": true}));
                        } else {
                            match georef_target(app) {
                                Err(e) => show(app, Err(e)),
                                Ok((id, layer_name)) => {
                                    if let Some(t) = transform {
                                        // The points are in the source's pixels, so each Apply must start from it, not
                                        // from an earlier warp. A scan keeps its file and the fit in its own layer
                                        // (`keepSource`); any other raster gets a new layer and keeps its own.
                                        let scan = app
                                            .session
                                            .map()
                                            .layer(id)
                                            .and_then(|l| l.raster.as_ref())
                                            .is_some_and(|r| r.is_keepable_scan());
                                        let mut p = json!({"layer": id, "points": pts, "transform": t});
                                        if scan && !generate {
                                            p["keepSource"] = json!(true);
                                        } else {
                                            // Data, not text of the interface: named as the engine names what it adds ("… projected").
                                            p["name"] = json!(format!("{layer_name} georeferenced"));
                                        }
                                        let crs = georef_entry_crs(app);
                                        if let Some(code) = georef_points_crs_param(crs) {
                                            p["pointsCrs"] = json!(code);
                                        }
                                        start_georef(app, "raster.georeference", p);
                                    } else {
                                        start_georef(app, "raster.georeference", json!({"layer": id, "points": pts}));
                                    }
                                }
                            }
                        }
                    }
                }
            });
            // What the fit of these points says: its RMSE and each point's error, or why there is none to see.
            let held = app.workflow.georef_auto.as_ref().filter(|a| a.holds(app)).and_then(|a| a.answer.as_ref());
            // An Apply's answer is this same fit, which it shows; Compare All's table is of every transformation, so the chosen one's
            // fit shows above it.
            let answered = app.workflow.result.as_ref().is_some_and(|r| r["residuals"].is_array());
            if let Some(why) = georef_entry_error(app) {
                ui.label(egui::RichText::new(why).small().weak());
            } else {
                match held {
                    Some(Ok(fit)) if !answered => fit_view(ui, fit),
                    // A stopped fit's hint isn't shown beside an Apply that worked: it says nothing of that.
                    Some(Err(why)) if !why.is_empty() && !answered => {
                        ui.label(egui::RichText::new(why.as_str()).small().weak());
                    }
                    _ => {}
                }
            }
        }
        "change" => {
            heading(ui, "Compare two rasters");
            combo(ui, "wf_c1", "Before", &mut app.workflow.layer, &rasters);
            combo(ui, "wf_c2", "After", &mut app.workflow.layer2, &rasters);
            let methods: Vec<String> = ["difference", "ratio", "percent"].iter().map(|s| s.to_string()).collect();
            if app.workflow.format.is_empty() || !methods.contains(&app.workflow.format) {
                app.workflow.format = "difference".into();
            }
            combo(ui, "wf_cm", "Method", &mut app.workflow.format, &methods);
            if ui.button(tl!("Run")).clicked() {
                run(
                    app,
                    "raster.change",
                    json!({"before": app.workflow.layer, "after": app.workflow.layer2, "method": app.workflow.format}),
                );
            }
        }
        "trend" => trend(app, ui, &rasters),
        "spectral" => crate::spectralui::section(app, ui, t),
        "classify" => {
            heading(ui, "Unsupervised classes (k-means)");
            combo(ui, "wf_k", "Layer", &mut app.workflow.layer, &rasters);
            ui.add(egui::TextEdit::singleline(&mut app.workflow.number).hint_text(tl!("classes")).desired_width(60.0));
            if ui.button(tl!("Classify")).clicked() {
                run(app, "raster.classify", classify_params(&app.workflow));
            }
        }
        "supervised" => {
            heading(ui, "Classify from training polygons");
            combo(ui, "wf_su", "Raster", &mut app.workflow.layer, &rasters);
            combo(ui, "wf_st", "Training polygons", &mut app.workflow.layer2, &polygons);
            let fields = fields_of(&app.workflow.layer2, false);
            combo(ui, "wf_sf", "Field", &mut app.workflow.field, &fields);
            if ui.button(tl!("Classify")).clicked() {
                run(
                    app,
                    "raster.classifySupervised",
                    json!({"layer": app.workflow.layer, "training": app.workflow.layer2, "classField": app.workflow.field}),
                );
            }
        }
        "deepLearning" => {
            heading(ui, "Train a neural network on training polygons");
            combo(ui, "wf_dl", "Raster", &mut app.workflow.layer, &rasters);
            combo(ui, "wf_dt", "Training polygons", &mut app.workflow.layer2, &polygons);
            let fields = fields_of(&app.workflow.layer2, false);
            combo(ui, "wf_df", "Field", &mut app.workflow.field, &fields);
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut app.workflow.number).hint_text(tl!("epochs")).desired_width(60.0));
                if ui.button(tl!("Train And Classify")).clicked() {
                    // A blank box is the default; what is typed goes as it is, for the command to
                    // read or refuse (a fraction or text isn't cut or replaced without a word).
                    let mut p = json!({"layer": app.workflow.layer, "training": app.workflow.layer2, "classField": app.workflow.field});
                    let typed = app.workflow.number.trim();
                    if !typed.is_empty() {
                        p["epochs"] = json!(typed);
                    }
                    run(app, "dl.classify", p);
                }
            });
            let models: Vec<(String, f64)> = app.session.project.dl_models.iter().map(|m| (m.name.clone(), m.accuracy)).collect();
            if !models.is_empty() {
                heading(ui, "Trained models");
            }
            for (m, acc) in models {
                ui.horizontal(|ui| {
                    ui.label(crate::i18n::fmt("{name} ({acc}% accurate)", &[("name", &m), ("acc", &format!("{:.0}", acc * 100.0))]));
                    if ui.small_button(tl!("Classify")).clicked() {
                        run(app, "dl.classify", json!({"layer": app.workflow.layer, "model": m}));
                    }
                    if ui.small_button(tl!("Package")).clicked() {
                        let _ = app.run("ui.saveItem", json!({"kind": "dlPackage", "model": m}));
                    }
                });
            }
            if ui.button(tl!("Import Package…")).clicked() {
                let _ = app.run("ui.openItem", json!({"kind": "dlPackage"}));
            }
        }
        "hosted" => {
            heading(ui, "Cut a raster into web map tiles");
            combo(ui, "wf_ho", "Layer", &mut app.workflow.layer, &rasters);
            if ui.button(tl!("Create Hosted Imagery…")).clicked() {
                let _ = app.run("ui.saveItem", json!({"kind": "hostedImagery", "layer": app.workflow.layer}));
            }
        }
        "indices" => {
            heading(ui, "Spectral indices");
            combo(ui, "wf_ix", "Layer", &mut app.workflow.layer, &rasters);
            let input_label = ui.label(egui::RichText::new(tl!("Bands: blue green red NIR SWIR")).small().weak());
            ui.add(egui::TextEdit::singleline(&mut app.workflow.text).hint_text("1 2 3 4 5").desired_width(120.0))
                .labelled_by(input_label.id);
            ui.horizontal_wrapped(|ui| {
                for idx in ["ndvi", "ndwi", "savi", "nbr", "ndbi", "evi", "ci", "gemi"] {
                    if ui.button(if idx == "ci" { "CIgreen".to_string() } else { idx.to_uppercase() }).clicked() {
                        match index_params(&app.workflow, idx) {
                            Ok(p) => run(app, "raster.index", p),
                            Err(e) => app.workflow.error = Some(e),
                        }
                    }
                }
            });
        }
        "process" => {
            heading(ui, "Clip or resample");
            combo(ui, "wf_pr", "Raster layer", &mut app.workflow.layer, &rasters);

            ui.add_space(4.0);
            ui.label(egui::RichText::new(tl!("Clip to polygon layer")).small().weak());
            let has_polys = !polygons.is_empty();
            if has_polys {
                let layer2_before = app.workflow.layer2.clone();
                combo(ui, "wf_pr_poly", "Polygon layer", &mut app.workflow.layer2, &polygons);
                if app.workflow.layer2 != layer2_before {
                    app.workflow.selected_only = None;
                }
                let poly_layer = app.session.map().layer_by_name(&app.workflow.layer2);
                let sel_count = poly_layer.as_ref().map_or(0, |l| l.selection.len());
                let total_features = poly_layer.as_ref().map_or(0, |l| l.dataset.features.len());

                let effective_selected_only = app.workflow.selected_only.unwrap_or(sel_count > 0);
                let mut checked = effective_selected_only;
                ui.horizontal(|ui| {
                    if ui.checkbox(&mut checked, tl!("Selected only")).changed() {
                        app.workflow.selected_only = Some(checked);
                    }
                    if sel_count > 0 {
                        let text = crate::i18n::fmt(
                            "({selected} of {total})",
                            &[("selected", &sel_count.to_string()), ("total", &total_features.to_string())],
                        );
                        ui.label(egui::RichText::new(text).small().weak());
                    }
                });

                let sel_invalid = effective_selected_only && sel_count == 0;
                let can_clip_poly = !app.workflow.layer.is_empty() && !app.workflow.layer2.is_empty() && !sel_invalid;

                if sel_invalid {
                    ui.label(egui::RichText::new(tl!("No features are selected in this layer.")).small().color(t.amber));
                }

                if ui.add_enabled(can_clip_poly, egui::Button::new(tl!("Clip To Polygon"))).clicked() {
                    let mut p = json!({
                        "layer": app.workflow.layer,
                        "operation": "clip",
                        "polygon": app.workflow.layer2,
                    });
                    p["selectedOnly"] = json!(effective_selected_only);
                    run(app, "raster.process", p);
                }
            } else {
                ui.label(egui::RichText::new(tl!("No polygon layer available in the map.")).small().weak());
            }

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(!app.workflow.layer.is_empty(), egui::Button::new(tl!("Clip To Map View"))).clicked() {
                    run(app, "raster.process", json!({"layer": app.workflow.layer, "operation": "clip"}));
                }
            });

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let factor_label = ui.label(tl!("factor"));
                ui.add(egui::TextEdit::singleline(&mut app.workflow.number).hint_text(tl!("factor")).desired_width(50.0))
                    .labelled_by(factor_label.id);
                if ui.add_enabled(!app.workflow.layer.is_empty(), egui::Button::new(tl!("Resample"))).clicked() {
                    let params = resample_params(&app.workflow);
                    run(app, "raster.process", params);
                }
            });
        }
        "pixels" => {
            heading(ui, "Set the pixels inside a polygon");
            combo(ui, "wf_px", "Layer", &mut app.workflow.layer, &rasters);
            ui.add(egui::TextEdit::singleline(&mut app.workflow.number).hint_text(tl!("value (empty: no-data)")).desired_width(140.0));
            pick_button(app, ui, "pixels", 100, "Click the polygon's corners");
            let n = app.workflow.pick.as_ref().filter(|p| p.purpose == "pixels").map_or(0, |p| p.points.len());
            if n >= 3 && ui.button(tl!("Apply")).clicked() {
                // Text that isn't a number is said before the corners are taken, so they stay for another try.
                match number_box(&app.workflow.number, tl_raw!("Value")) {
                    Ok(_) => {
                        let pts: Vec<[f64; 2]> =
                            app.workflow.pick.take().map(|p| p.points.iter().map(|c| [c.x, c.y]).collect()).unwrap_or_default();
                        match pixel_edit_params(&app.workflow, pts) {
                            Ok(p) => run(app, "raster.editPixels", p),
                            Err(e) => app.workflow.error = Some(e),
                        }
                    }
                    Err(e) => app.workflow.error = Some(e),
                }
            }
        }
        "mensuration" => {
            heading(ui, "Measure with an elevation raster");
            combo(ui, "wf_me", "Layer", &mut app.workflow.layer, &rasters);
            // Its points are longitude/latitude on the ellipsoid, which a local engineering
            // drawing's map has none of (#1971); the Measure tool measures a drawing in metres.
            let drawing = app.session.map().projection == rustgis_engine::map::Projection::Engineering;
            let buttons = ui.add_enabled_ui(!drawing, |ui| {
                ui.horizontal_wrapped(|ui| {
                    pick_button(app, ui, "m_distance", 2, "Distance");
                    pick_button(app, ui, "m_height", 2, "Height");
                    pick_button(app, ui, "m_area", 100, "Area");
                    pick_button(app, ui, "m_volume", 100, "Volume");
                });
            });
            if drawing {
                buttons.response.on_disabled_hover_text(tl!(
                    "A local engineering drawing's map has no place on the globe to measure on: the Measure tool measures it in metres"
                ));
            }
            for (purpose, kind) in [("m_distance", "distance"), ("m_height", "height")] {
                if let Some(p) = picked(app, purpose) {
                    let pts: Vec<[f64; 2]> = p.iter().map(|c| [c.x, c.y]).collect();
                    run(app, "raster.measure", json!({"layer": app.workflow.layer, "kind": kind, "points": pts}));
                }
            }
            let poly =
                app.workflow.pick.as_ref().filter(|p| matches!(p.purpose, "m_area" | "m_volume") && p.points.len() >= 3).map(|p| p.purpose);
            if let Some(purpose) = poly
                && ui.button(tl!("Finish Polygon")).clicked()
            {
                let pts: Vec<[f64; 2]> =
                    app.workflow.pick.take().map(|p| p.points.iter().map(|c| [c.x, c.y]).collect()).unwrap_or_default();
                let kind = if purpose == "m_area" { "area" } else { "volume" };
                run(app, "raster.measure", json!({"layer": app.workflow.layer, "kind": kind, "points": pts}));
            }
            #[cfg(not(target_arch = "wasm32"))]
            if app.workflow.measure_request.1 {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tl!("Running…"));
                });
            }
            // Read directly: a command each frame would mark the map changed.
            let results = app.session.measurements.clone();
            if !results.is_empty() {
                heading(ui, "Results");
                for r in results.iter().rev().take(10) {
                    ui.label(egui::RichText::new(r.to_string()).small().monospace());
                }
            }
        }
        "ortho" | "reality" => {
            let kind = app.workflow.section;
            heading(
                ui,
                if kind == "ortho" { "Mosaic images into an orthomosaic" } else { "Build a surface model and mesh from elevation rasters" },
            );
            let ws: Vec<(String, usize)> =
                app.session.project.workspaces.iter().filter(|w| w.kind == kind).map(|w| (w.name.clone(), w.images.len())).collect();
            for (n, k) in ws {
                ui.horizontal(|ui| {
                    ui.label(crate::i18n::fmt("{name} ({n} images)", &[("name", &n), ("n", &k.to_string())]));
                    if ui.small_button(tl!("Build")).clicked() {
                        run(app, "imagery.mosaic", json!({"name": n}));
                    }
                });
            }
            // The hints say the grid the workspace gets: without a system, a cell size is in
            // degrees and keeps the mosaic in degrees, as in older projects.
            // Read once as it's typed (below), not each frame.
            let degrees = app.workflow.workspace_system.is_none();
            let crs_hint = if app.workflow.number.trim().is_empty() {
                tl!("the images' projected system, else degrees")
            } else {
                tl!("degrees, as the cell size is in degrees")
            };
            let system_label = ui.label(tl!("Coordinate system"));
            let system = ui
                .add(egui::TextEdit::singleline(&mut app.workflow.workspace_crs).hint_text(crs_hint).desired_width(f32::INFINITY))
                .labelled_by(system_label.id)
                .on_hover_text(tl!("A projected system such as EPSG:32616, or EPSG:4326 for degrees"));
            // A cell size typed for another system isn't sent in this one's units: it is cleared
            // once the text reads as another system, and kept while it reads as none yet.
            // A code is read as it's typed; a definition once the box is left, as each one read takes
            // a place in the run's table of typed systems for good.
            let typed = app.workflow.workspace_crs.trim();
            if system.lost_focus() || (system.changed() && !typed.contains(['[', '+'])) {
                let now = if typed.is_empty() {
                    Some(None)
                } else {
                    rustgis_engine::data::raster::Crs::parse_typed(typed)
                        .ok()
                        .map(|c| Some(c).filter(|c| *c != rustgis_engine::data::raster::Crs::LonLat))
                };
                if let Some(now) = now
                    && now != app.workflow.workspace_system
                {
                    app.workflow.workspace_system = now;
                    app.workflow.number.clear();
                }
            }
            ui.horizontal(|ui| {
                let hint = if degrees { tl!("cell size °") } else { tl!("cell size") };
                let size_label = ui.label(tl!("Cell size"));
                ui.add(egui::TextEdit::singleline(&mut app.workflow.number).hint_text(hint).desired_width(80.0))
                    .labelled_by(size_label.id)
                    .on_hover_text(tl!("In the coordinate system's units, or degrees without one"));
            });
            // On a line of its own: beside the cell size, its label ran past the pane's edge.
            if ui.button(tl!("New Workspace From Visible Rasters")).clicked() {
                let images: Vec<String> =
                    app.session.map().layers.iter().filter(|l| l.is_raster() && l.visible).map(|l| l.name.clone()).collect();
                let mut p = json!({"kind": kind, "images": images});
                if !app.workflow.workspace_crs.trim().is_empty() {
                    p["crs"] = json!(app.workflow.workspace_crs.trim());
                }
                // Text that isn't a number goes as it is, for the command to say why.
                let size = app.workflow.number.trim();
                if !size.is_empty() {
                    p["cellSize"] = size.parse::<f64>().ok().filter(|c| c.is_finite()).map_or_else(|| json!(size), |c| json!(c));
                }
                run(app, "imagery.workspace", p);
            }
            if kind == "reality" {
                combo(ui, "wf_mesh", "Layer", &mut app.workflow.layer, &rasters);
                if ui.button(tl!("Export Mesh (OBJ)…")).clicked() {
                    let name = format!("{}.obj", app.workflow.layer);
                    let params = json!({"layer": app.workflow.layer});
                    if app.services.download.is_some() {
                        app.workflow.error = app.run_offering("imagery.mesh", &name, params, None).err();
                    } else {
                        #[cfg(not(target_arch = "wasm32"))]
                        export_mesh(app, &name, params);
                    }
                }
            }
        }
        _ => {
            heading(ui, "Models");
            let models: Vec<(String, usize)> = app.session.project.models.iter().map(|m| (m.name.clone(), m.steps.len())).collect();
            if ui
                .button(tl!("Open Model Designer"))
                .on_hover_text(tl!("Draw a model: chain tools from input layers to the results to keep"))
                .clicked()
            {
                let _ = app.run("ui.modelDesigner", Value::Null);
            }
            for (n, steps) in models {
                ui.horizontal(|ui| {
                    ui.label(crate::i18n::fmt("{name} ({n} steps)", &[("name", &n), ("n", &steps.to_string())]));
                    if ui.small_button(tl!("Open")).on_hover_text(tl!("Open in Model Designer")).clicked() {
                        let _ = app.run("ui.modelDesigner", json!({"name": n}));
                    }
                    // On the desktop its tools run on a thread of their own, the status bar
                    // showing it and Cancel; its result shows here once it lands.
                    if ui.small_button(tl!("Run")).clicked() {
                        (app.workflow.result, app.workflow.error) = (None, None);
                        #[cfg(not(target_arch = "wasm32"))]
                        let _ = crate::readjob::run_then(app, "model.run", json!({"name": n}), Some(model_ran));
                        #[cfg(target_arch = "wasm32")]
                        run_now(app, "model.run", json!({"name": n}));
                    }
                    if ui.small_button("×").clicked() {
                        run(app, "model.remove", json!({"name": n}));
                    }
                });
            }
            if ui
                .button(tl!("New Model From History"))
                .on_hover_text(tl!("Each geoprocessing run becomes a step, chained by its outputs"))
                .clicked()
            {
                match app.run("model.new", json!({"name": "Model", "fromHistory": true})) {
                    Ok(v) => {
                        let name = v["model"].as_str().unwrap_or_default().to_string();
                        let _ = app.run("ui.modelDesigner", json!({"name": name}));
                    }
                    Err(e) => app.workflow.error = Some(e),
                }
            }
        }
    }
    // The spectral profile picks on until turned off: its button shows it, with no count. A control
    // point pick says beside its button which click comes next.
    if let Some(p) = app.workflow.pick.as_ref().filter(|p| p.purpose != crate::spectralui::PURPOSE && p.purpose != GCP_PURPOSE) {
        ui.label(
            egui::RichText::new(crate::i18n::fmt(
                "Click the map: {n} of {total}",
                &[("n", &p.points.len().to_string()), ("total", &p.needed.to_string())],
            ))
            .color(t.accent),
        );
    }
    #[cfg(not(target_arch = "wasm32"))]
    job_running(app, ui);
    if let Some(e) = &app.workflow.error {
        crate::diagnosticlog::error_line(ui, e, |text| text.color(egui::Color32::from_rgb(0xC0, 0x30, 0x30)).small());
    }
    if let Some(r) = app.workflow.result.clone() {
        result_view(ui, &r, t);
    }
}

/// `raster.mosaic`'s operators (#2595), the default first.
const MOSAIC_OPERATORS: [&str; 5] = ["first", "last", "mean", "min", "max"];

/// An operator of [`MOSAIC_OPERATORS`] in the interface's language: its name and what it does.
fn mosaic_operator_text(operator: &str) -> (&'static str, &'static str) {
    match operator {
        "last" => (tl!("Last"), tl!("Where tiles overlap, the last in the list with data wins.")),
        "mean" => (tl!("Mean"), tl!("Where tiles overlap, a cell takes the mean of those with data.")),
        "min" => (tl!("Minimum"), tl!("Where tiles overlap, a cell takes the least value of those with data.")),
        "max" => (tl!("Maximum"), tl!("Where tiles overlap, a cell takes the greatest value of those with data.")),
        _ => (tl!("First"), tl!("Where tiles overlap, the first in the list with data wins.")),
    }
}

/// The Mosaic Rasters section (#2907): the rasters to join, in order, what a cell takes where they
/// overlap, the result's name, and on the
/// desktop a GeoTIFF to write or none. There it runs on a thread of its own ([`run`]), its progress
/// and Cancel below.
fn mosaic_section(app: &mut RustGisApp, ui: &mut Ui, rasters: &[String]) {
    heading(ui, "Join tiles of one grid into one raster");
    ui.label(egui::RichText::new(mosaic_operator_text(app.workflow.mosaic.operator).1).small().weak());
    let opened = (app.session.opened, app.session.map().name.to_ascii_lowercase());
    let owner = opened.clone();
    let m = &mut app.workflow.mosaic;
    // Another project opened, however it came, or another map shown (the one shown deleted, or
    // renamed, too): the list's layers were the old map's, a same-named one too, so they leave
    // it. A layer removed leaves it too. A file stays.
    if m.project.as_ref().is_some_and(|p| *p != opened) {
        m.inputs.retain(|(_, file)| *file);
    }
    m.project = Some(opened);
    m.inputs.retain(|(name, file)| *file || rasters.contains(name));
    let (count, mut change) = (m.inputs.len(), None);
    for (i, (name, file)) in m.inputs.iter().enumerate() {
        ui.horizontal(|ui| {
            let shown = if *file { std::path::Path::new(name).file_name().and_then(|f| f.to_str()).unwrap_or(name) } else { name };
            ui.label(crate::i18n::shaped(&format!("{}. {shown}", i + 1))).on_hover_text(crate::i18n::shaped(name));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("×").on_hover_text(tl!("Remove")).clicked() {
                    change = Some((i, None));
                }
                if ui.add_enabled(i + 1 < count, egui::Button::new("↓").small()).on_hover_text(tl!("Move down")).clicked() {
                    change = Some((i, Some(i + 1)));
                }
                if ui.add_enabled(i > 0, egui::Button::new("↑").small()).on_hover_text(tl!("Move up")).clicked() {
                    change = Some((i, Some(i - 1)));
                }
            });
        });
    }
    match change {
        Some((i, Some(j))) => m.inputs.swap(i, j),
        Some((i, None)) => drop(m.inputs.remove(i)),
        None => {}
    }
    // Commands find a layer by its name, case aside (`layer_by_name`), of any kind: a raster whose
    // name a listed raster, an earlier one or a vector layer before it has would be read as that
    // one, so it isn't offered, and the section says so.
    let map = app.session.map();
    let mut left: Vec<String> = Vec::new();
    let mut shared = None;
    for (i, r) in rasters.iter().enumerate() {
        if rasters[..i].iter().any(|o| o.eq_ignore_ascii_case(r)) || map.layer_by_name(r).is_some_and(|l| !l.is_raster()) {
            shared.get_or_insert(r);
        } else if !m.inputs.iter().any(|(n, f)| !f && n.eq_ignore_ascii_case(r)) {
            left.push(r.clone());
        }
    }
    if !left.contains(&m.add) {
        m.add = left.first().cloned().unwrap_or_default();
    }
    // Wrapped: Add File… goes below in a narrow pane rather than past its edge.
    #[cfg(not(target_arch = "wasm32"))]
    let mut add_file = false;
    #[cfg(target_arch = "wasm32")]
    let add_file = false;
    ui.horizontal_wrapped(|ui| {
        combo(ui, "wf_mosaic_add", "Raster layer", &mut m.add, &left);
        if ui.add_enabled(!m.add.is_empty(), egui::Button::new(tl!("Add"))).clicked() {
            m.inputs.push((std::mem::take(&mut m.add), false));
        }
        #[cfg(not(target_arch = "wasm32"))]
        if ui.button(tl!("Add File…")).on_hover_text(tl!("A raster file, read as the mosaic runs: it isn't added to the map")).clicked() {
            add_file = true;
        }
    });
    // A listed layer whose name another layer has too (renamed, or moved before it, since it was
    // added) can't be told apart by the command, which reads the first: Mosaic waits for a rename.
    let clash = m
        .inputs
        .iter()
        .find(|(n, file)| !file && map.layers.iter().filter(|l| l.name.eq_ignore_ascii_case(n)).count() > 1)
        .map(|(n, _)| n.clone());
    if let Some(name) = clash.as_ref().or(shared) {
        let text = crate::i18n::fmt(
            "{name}: another layer has this name, and the mosaic reads the first layer with it: rename one of them",
            &[("name", name.as_str())],
        );
        ui.label(egui::RichText::new(text).small().weak());
    }
    // The command's own name, unless one is typed: its first raster's (a layer renamed keeps its
    // raster's name), or a file's name.
    let named = m.inputs.first().map_or_else(String::new, |(n, file)| {
        let n = if *file {
            std::path::Path::new(n).file_stem().and_then(|f| f.to_str()).unwrap_or(n)
        } else {
            map.layer_by_name(n)
                .and_then(|l| l.raster.as_ref()?.preview_ok("showing the source name"))
                .map_or(n.as_str(), |r| r.name.as_str())
        };
        format!("{n}_mosaic")
    });
    ui.horizontal(|ui| {
        let label = ui.label(tl!("Overlap"));
        egui::ComboBox::from_id_salt("wf_mosaic_operator")
            .selected_text(mosaic_operator_text(m.operator).0)
            .show_ui(ui, |ui| {
                for operator in MOSAIC_OPERATORS {
                    let (name, does) = mosaic_operator_text(operator);
                    let chosen = mosaic_operator_text(m.operator).0 == name;
                    if ui.selectable_label(chosen, name).on_hover_text(does).clicked() {
                        m.operator = operator;
                    }
                }
            })
            .response
            .labelled_by(label.id);
    });
    ui.horizontal(|ui| {
        let label = ui.label(tl!("Name"));
        ui.add(egui::TextEdit::singleline(&mut m.name).hint_text(crate::i18n::shaped(&named)).desired_width(160.0)).labelled_by(label.id);
    });
    #[cfg(not(target_arch = "wasm32"))]
    {
        let file = format!("{}.tif", [m.name.trim(), &named].into_iter().find(|n| !n.is_empty()).unwrap_or("mosaic"));
        let path = m.path.clone();
        ui.horizontal(|ui| {
            let label = ui.label(tl!("GeoTIFF"));
            let shown = std::path::Path::new(&path).file_name().and_then(|f| f.to_str()).unwrap_or(&path);
            if path.is_empty() {
                ui.label(egui::RichText::new(tl!("None")).weak());
            } else {
                ui.label(shown).on_hover_text(path.as_str());
            }
            if ui.button(tl!("Choose…")).on_hover_text(tl!("Write the mosaic to a GeoTIFF too")).labelled_by(label.id).clicked() {
                let opened = app.session.opened;
                let before = path.clone();
                let _ = app.ask_save(&file, &["tif", "tiff"], tl!("GeoTIFF"), move |app, picked| {
                    if let Some(path) = picked {
                        if app.session.opened != opened || app.workflow.mosaic.path != before {
                            crate::stale_pick(app, crate::tl!("the project or mosaic output"));
                            return Ok(Value::Null);
                        }
                        app.workflow.mosaic.path = path;
                    }
                    Ok(Value::Null)
                });
            }
            if !path.is_empty() && ui.small_button("×").on_hover_text(tl!("Write no file")).clicked() {
                app.workflow.mosaic.path.clear();
            }
        });
    }
    let ready = app.workflow.mosaic.inputs.len() >= 2 && clash.is_none();
    let button = ui.add_enabled(ready, egui::Button::new(tl!("Mosaic")));
    let why =
        if clash.is_some() { tl!("Another layer has a listed layer's name: rename one of them") } else { tl!("Add two or more rasters") };
    if button.on_disabled_hover_text(why).clicked() {
        let mut p = json!({"inputs": app.workflow.mosaic.inputs.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>()});
        // The default is left out: the step then runs in an older RustGIS too.
        if !matches!(app.workflow.mosaic.operator, "" | "first") {
            p["operator"] = json!(app.workflow.mosaic.operator);
        }
        if !app.workflow.mosaic.name.trim().is_empty() {
            p["name"] = json!(app.workflow.mosaic.name.trim());
        }
        if !app.workflow.mosaic.path.is_empty() {
            p["path"] = json!(app.workflow.mosaic.path);
        }
        run(app, "raster.mosaic", p);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if add_file {
        let _ = app.ask_open_file(None, rustgis_engine::data::raster::READ_EXTENSIONS, Some(tl!("Rasters")), move |app, picked| {
            let Some(path) = picked else { return Ok(Value::Null) };
            if app.session.opened != owner.0 || app.session.map().name.to_ascii_lowercase() != owner.1 {
                crate::stale_pick(app, crate::tl!("the project or map"));
                return Ok(Value::Null);
            }
            if !app.workflow.mosaic.inputs.iter().any(|(n, f)| *f && *n == path) {
                app.workflow.mosaic.inputs.push((path, true));
            }
            Ok(Value::Null)
        });
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (add_file, owner);
}

/// Whether the catalog's cube `id` is a STAC collection, read where the map is (a Zarr variable is
/// read whole).
fn stac_cube(id: &str) -> bool {
    use rustgis_engine::render::rustgis_tiles::cubes;
    cubes::find(id).is_ok_and(|e| matches!(e.source, cubes::Source::Stac { .. }))
}

/// The Trend Analysis section (opengeos/RustGIS#579): a cube (raster layers a date each, a Zarr
/// variable, or a raster's bands), Sen's slope and the modified Mann–Kendall test, worked out on a
/// thread with progress and Cancel, and added as four layers.
fn trend(app: &mut RustGisApp, ui: &mut Ui, rasters: &[String]) {
    #[cfg(not(target_arch = "wasm32"))]
    if trend_running(app, ui) {
        return;
    }
    // A collection's trend the web app is reading (#3883): its progress and Cancel are the status
    // bar's, and its result comes here once it lands.
    if app.workflow.trend.web_summary.is_some_and(|n| app.session.plugin_summaries().iter().any(|r| r.id == n)) {
        heading(ui, "Trend over a series of rasters");
        ui.horizontal_wrapped(|ui| {
            ui.spinner();
            ui.label(tl!("Reading the collection's dates: the status bar shows the progress and Cancel."));
        });
        return;
    }
    heading(ui, "Trend over a series of rasters");
    let f = &mut app.workflow.trend;
    if f.test.is_empty() {
        (f.test, f.seasons, f.alpha) = ("hamedRao".into(), 12, "0.05".into());
    }
    if let Some((id, name)) = f.cube.clone() {
        // A catalog's cube (Home › Web Data › Data Cubes).
        ui.horizontal_wrapped(|ui| {
            let args = [("name", name.as_str())];
            ui.label(if stac_cube(&id) {
                crate::i18n::fmt("Data cube: {name}, where the map is", &args)
            } else {
                crate::i18n::fmt("Data cube: {name}, read whole", &args)
            });
            if ui.small_button(tl!("Use layers instead")).clicked() {
                f.cube = None;
            }
        });
    } else {
        let was_stack = f.stack;
        // One under the other: the second is too long to share a line in a narrow pane.
        ui.radio_value(&mut f.stack, true, tl!("Layers, a date each"));
        ui.radio_value(&mut f.stack, false, tl!("One layer: a Zarr variable or a raster's bands"));
        // Dates typed for one kind of series don't carry over to the other.
        if f.stack != was_stack {
            f.dates.clear();
        }
    }
    if f.cube.is_some() {
        // Read from the catalog's cube: no layers to pick.
    } else if f.stack {
        f.ticked.retain(|n| rasters.contains(n));
        ui.horizontal(|ui| {
            if ui.small_button(tl!("All")).clicked() {
                f.ticked = rasters.to_vec();
            }
            if ui.small_button(tl!("None")).clicked() {
                f.ticked.clear();
            }
        });
        egui::ScrollArea::vertical().id_salt("trend_layers").max_height(160.0).show(ui, |ui| {
            for n in rasters {
                let mut on = f.ticked.contains(n);
                let date = rustgis_engine::cmd::cube::layer_date(&app.session, n)
                    .map_or_else(|| tl_raw!("no date in the name").to_string(), |d| rustgis_engine::data::time::format(d, "YYYY-MM-DD"));
                if ui.checkbox(&mut on, crate::i18n::shaped(&format!("{n}  ({date})"))).changed() {
                    if on {
                        f.ticked.push(n.clone());
                    } else {
                        f.ticked.retain(|x| x != n);
                    }
                }
            }
        });
    } else {
        combo(ui, "wf_tr_layer", "Layer", &mut app.workflow.layer, rasters);
    }
    let f = &mut app.workflow.trend;
    egui::Grid::new("trend_grid").num_columns(2).spacing(vec2(8.0, 6.0)).show(ui, |ui| {
        // A catalog's cube takes its dates from its items or its store.
        if f.cube.is_none() {
            let input_label = ui.label(tl!("Dates"));
            ui.add(egui::TextEdit::singleline(&mut f.dates).hint_text(tl!("from the names")).desired_width(crate::widgets::fit(ui, 240.0)))
                .labelled_by(input_label.id);
            ui.end_row();
        }
        let input_label = ui.label(tl!("Test"));
        let tests = [
            ("hamedRao", "Modified Mann–Kendall (Hamed & Rao)"),
            ("yueWang", "Modified Mann–Kendall (Yue & Wang)"),
            ("seasonal", "Seasonal Mann–Kendall"),
            ("original", "Mann–Kendall"),
        ];
        let shown = tests.iter().find(|t| t.0 == f.test).map_or("", |t| t.1);
        egui::ComboBox::from_id_salt("trend_test")
            .selected_text(tl!(shown))
            .width(crate::widgets::fit(ui, 240.0))
            .truncate()
            .show_ui(ui, |ui| {
                for (code, label) in tests {
                    ui.selectable_value(&mut f.test, code.to_string(), tl!(label));
                }
            })
            .response
            .labelled_by(input_label.id);
        ui.end_row();
        if f.test == "seasonal" {
            let input_label = ui.label(tl!("Seasons a year"));
            ui.add(egui::DragValue::new(&mut f.seasons).range(2..=366)).labelled_by(input_label.id);
            ui.end_row();
        }
        let input_label = ui.label(tl!("Significance level"));
        ui.add(egui::TextEdit::singleline(&mut f.alpha).desired_width(60.0)).labelled_by(input_label.id);
        ui.end_row();
        ui.label(tl!("Slope per"));
        ui.horizontal(|ui| {
            ui.radio_value(&mut f.decade, false, tl!("year"));
            ui.radio_value(&mut f.decade, true, tl!("decade"));
        });
        ui.end_row();
        let input_label = ui.label(tl!("From"));
        ui.add(egui::TextEdit::singleline(&mut f.start).hint_text("2000-01-01").desired_width(110.0)).labelled_by(input_label.id);
        ui.end_row();
        let input_label = ui.label(tl!("To"));
        ui.add(egui::TextEdit::singleline(&mut f.end).hint_text("2024-12-31").desired_width(110.0)).labelled_by(input_label.id);
        ui.end_row();
        let input_label = ui.label(tl!("Months"));
        ui.add(egui::TextEdit::singleline(&mut f.months).hint_text("12, 1, 2").desired_width(110.0)).labelled_by(input_label.id);
        ui.end_row();
        let input_label = ui.label(tl!("Dates a cell needs"));
        ui.add(egui::TextEdit::singleline(&mut f.min_valid).hint_text(tl!("half")).desired_width(60.0)).labelled_by(input_label.id);
        ui.end_row();
    });
    ui.label(
        egui::RichText::new(tl!("Writes Sen's slope, the test's Z and p-value, and the slope where the trend is significant."))
            .weak()
            .small(),
    );
    if !ui.button(tl!("Run")).clicked() {
        return;
    }
    let mut p = json!({"test": f.test, "per": if f.decade { "decade" } else { "year" }});
    if let Some((id, _)) = &f.cube {
        // Its area is the map's (a Zarr variable is read whole), its period the one typed.
        p["cube"] = json!(id);
        if stac_cube(id) {
            p["bbox"] = json!("view");
        }
        if f.start.trim().is_empty() || f.end.trim().is_empty() {
            app.workflow.error = Some(tl!("A data cube's trend needs its period: fill in From and To").to_string());
            return;
        }
    } else if f.stack {
        // In the list's order, not the order they were ticked: the dates typed go with them in
        // that order, and the first gives the grid.
        let ticked: Vec<&String> = rasters.iter().filter(|n| f.ticked.contains(n)).collect();
        p["layers"] = json!(ticked);
    } else {
        p["layer"] = json!(app.workflow.layer);
    }
    if f.test == "seasonal" {
        p["seasons"] = json!(f.seasons);
    }
    // A field filled in but not read as a number is said, never dropped for the default.
    let mut bad: Option<String> = None;
    match f.alpha.trim() {
        "" => {}
        a => match a.parse::<f64>() {
            Ok(a) if a.is_finite() => p["alpha"] = json!(a),
            _ => bad = Some(tl!("The significance level is a number, such as 0.05").to_string()),
        },
    }
    match f.min_valid.trim() {
        "" => {}
        m => match m.parse::<u64>() {
            Ok(m) => p["minValid"] = json!(m),
            Err(_) => bad = Some(tl!("Dates a cell needs is a whole number, or empty for half").to_string()),
        },
    }
    for (k, v) in [("start", &f.start), ("end", &f.end)] {
        if !v.trim().is_empty() {
            p[k] = json!(v.trim());
        }
    }
    // Dates typed, a layer's or band's each in their order, apart by commas or semicolons (a date
    // can hold a space before its time): checked by the command, which says which it can't read.
    let typed_dates = if f.cube.is_some() { "" } else { f.dates.as_str() };
    let parts: Vec<&str> = typed_dates.split([',', ';']).map(str::trim).collect();
    // An empty one before the last would move the dates after it onto other layers; a comma at
    // the end is let be.
    if parts.iter().rev().skip(1).any(|d| d.is_empty()) {
        bad = Some(tl!("A date is missing between two commas").to_string());
    }
    let dates: Vec<&str> = parts.into_iter().filter(|d| !d.is_empty()).collect();
    if !dates.is_empty() {
        p["dates"] = json!(dates);
    }
    let typed: Vec<&str> = f.months.split([',', ' ']).map(str::trim).filter(|m| !m.is_empty()).collect();
    let months: Vec<Value> = typed.iter().filter_map(|m| m.parse::<u64>().ok()).map(|m| json!(m)).collect();
    if months.len() != typed.len() {
        bad = Some(tl!("Months are numbers from 1 to 12 (12, 1, 2 for December to February)").to_string());
    }
    if let Some(e) = bad {
        app.workflow.error = Some(e);
        return;
    }
    if !months.is_empty() {
        p["months"] = Value::Array(months);
    }
    // The web app has no threads: the run is made here, or a STAC collection's read with
    // callbacks, its layers added once it lands (#3883).
    #[cfg(target_arch = "wasm32")]
    {
        let r = app.run("cube.trend", p);
        trend_started(app, r);
    }
    #[cfg(not(target_arch = "wasm32"))]
    match rustgis_engine::cmd::cube::trend_start(&mut app.session, &p) {
        Ok(job) => {
            let id = app.session.download_started();
            let r = Trending {
                total: job.total(),
                id,
                map: app.session.map().instance_id(),
                params: p,
                cancel: Default::default(),
                done: Default::default(),
                result: Default::default(),
            };
            let (cancel, done, result) = (r.cancel.clone(), r.done.clone(), r.result.clone());
            // A panic on the thread (a hostile store) lands as an error, so the run always ends;
            // a thread the system can't start is said.
            let diagnostics = app.session.diagnostics.capture();
            // The interface's language, which is the thread's own: a bug's message is in it.
            let lang = crate::i18n::current();
            let spawned = std::thread::Builder::new().name("trend".into()).spawn(move || {
                crate::i18n::set_current(lang);
                let _diagnostics = diagnostics.enter();
                let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    job.run(&cancel, &done).map(|rasters| (rasters, job.dates()))
                }))
                .unwrap_or_else(|payload| Err(crate::bug(tl!("The trend"), payload.as_ref())));
                if let Ok(mut g) = result.lock() {
                    *g = Some(out);
                }
            });
            match spawned {
                Ok(_) => {
                    app.workflow.trend.running = Some(r);
                    app.workflow.error = None;
                }
                Err(e) => {
                    app.session.download_failed(id);
                    app.workflow.error = Some(crate::i18n::fmt("The trend couldn't start: {error}", &[("error", &e.to_string())]));
                }
            }
        }
        Err(e) => app.workflow.error = Some(e),
    }
}

/// A trend that has finished, its layers added through `cube.trend` (so it's in the History):
/// called every frame, whatever pane is in view, so a run lands though the Workflows pane
/// closed. Output stays with the Trend section; failures elsewhere become notices.
/// `true` while one is still running.
#[cfg(not(target_arch = "wasm32"))]
pub fn land_trend(app: &mut RustGisApp) -> bool {
    use std::sync::atomic::Ordering;
    let Some(r) = &app.workflow.trend.running else { return false };
    let Some(res) = r.result.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() else { return true };
    let mut p = r.params.clone();
    // A run the user cancelled stops quietly: no error for it.
    let cancelled = r.cancel.load(Ordering::Relaxed);
    // Still the project it was run in (`false` once another opened).
    let current = app.session.download_done(r.id);
    let same_map = app.session.map().instance_id() == r.map;
    app.workflow.trend.running = None;
    let mark = app.session.notice_mark();
    match res {
        // Cancelled as it finished: nothing added.
        Ok(_) if cancelled => {}
        // Another project opened meanwhile: nothing added, and said.
        Ok(_) if !current => {
            show_job(app, "trend", Err(tl!("The trend finished after another project was opened, so it wasn't added").to_string()), mark);
        }
        // Another map in view: its layers would go there. Said in Messages too, so a closed pane
        // doesn't hide it.
        Ok(_) if !same_map => {
            let said = tl!("The trend finished with another map in view, so it wasn't added").to_string();
            crate::panes::notify_failure_once(app, mark, &said);
            show_job(app, "trend", Err(said), mark);
        }
        Ok((rasters, dates)) => {
            p["ran"] = json!(rustgis_engine::cmd::cube::land(&mut app.session, rasters, dates));
            let result = app.run("cube.trend", p);
            show_job(app, "trend", result, mark);
        }
        Err(_) if cancelled => {}
        Err(e) => {
            // A bug's failure, said as it lands, so Messages keeps its details.
            if rustgis_engine::data::incident::named(&e).is_some() {
                app.session.notify(e.clone(), true);
            }
            show_job(app, "trend", Err(e), mark)
        }
    }
    false
}

/// A trend under way: its progress and Cancel (its result lands through `land_trend`). Whether
/// one is still running.
#[cfg(not(target_arch = "wasm32"))]
fn trend_running(app: &mut RustGisApp, ui: &mut Ui) -> bool {
    use std::sync::atomic::Ordering;
    if !land_trend(app) {
        return false;
    }
    let Some(r) = &app.workflow.trend.running else { return false };
    let (done, total) = (r.done.load(Ordering::Relaxed), r.total.max(1));
    heading(ui, "Trend over a series of rasters");
    ui.horizontal(|ui| {
        ui.add(egui::ProgressBar::new(done as f32 / total as f32).text(format!("{done} / {total}")).desired_width(200.0));
        if ui.button(tl!("Cancel")).clicked() {
            r.cancel.store(true, Ordering::Relaxed);
        }
    });
    true
}

/// Shows a workflow's result: profiles and histograms as tables and bars, the rest as JSON.
fn result_view(ui: &mut Ui, r: &Value, t: &Tokens) {
    ui.add_space(8.0);
    if let Some(fields) = r["fields"].as_array().filter(|f| f.first().is_some_and(|x| x.get("nulls").is_some())) {
        egui::Grid::new("wf_prof").striped(true).spacing(vec2(8.0, 2.0)).show(ui, |ui| {
            for h in ["Field", "Nulls", "Distinct", "Min", "Max", "Mean"] {
                ui.label(egui::RichText::new(tl!(h)).small().strong());
            }
            ui.end_row();
            let n = |v: &Value| v.as_f64().map(rustgis_engine::map::symbology::fmt_num).unwrap_or_default();
            for f in fields {
                ui.label(egui::RichText::new(f["field"].as_str().unwrap_or("")).small());
                ui.label(egui::RichText::new(f["nulls"].to_string()).small());
                ui.label(egui::RichText::new(f["distinct"].to_string()).small());
                ui.label(egui::RichText::new(n(&f["min"])).small());
                ui.label(egui::RichText::new(n(&f["max"])).small());
                ui.label(egui::RichText::new(n(&f["mean"])).small());
                ui.end_row();
            }
        });
        return;
    }
    if let Some(hists) = r["histograms"].as_array() {
        for h in hists {
            ui.label(egui::RichText::new(h["field"].as_str().unwrap_or("")).small().strong());
            let counts: Vec<f32> =
                h["counts"].as_array().map(|a| a.iter().filter_map(Value::as_f64).map(|v| v as f32).collect()).unwrap_or_default();
            let max = counts.iter().copied().fold(1.0_f32, f32::max);
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width().min(260.0), 40.0), egui::Sense::hover());
            let bw = rect.width() / counts.len().max(1) as f32;
            for (i, c) in counts.iter().enumerate() {
                let hgt = rect.height() * c / max;
                let bar = egui::Rect::from_min_max(
                    egui::pos2(rect.min.x + i as f32 * bw + 1.0, rect.max.y - hgt),
                    egui::pos2(rect.min.x + (i + 1) as f32 * bw - 1.0, rect.max.y),
                );
                ui.painter().rect_filled(bar, 1.0, t.accent);
            }
        }
        return;
    }
    if is_fit_answer(r) {
        fit_view(ui, r);
        return;
    }
    let text = serde_json::to_string_pretty(r).unwrap_or_default();
    let short: String = text.chars().take(3000).collect();
    ui.label(egui::RichText::new(short).monospace().small());
}

/// What `raster.gcpFit` answered: one transform's RMSE and each point's residual, or a row per
/// transform with the recommended one marked.
fn fit_view(ui: &mut Ui, r: &Value) {
    // Three significant digits: a residual in degrees is far below 0.01; a smaller one (an exact fit's) in
    // powers of ten, not a row of zeros.
    let n = |v: &Value| {
        v.as_f64().map_or(String::new(), |x| {
            if x != 0.0 && x.abs() < 1e-4 {
                return format!("{x:.1e}");
            }
            let decimals = if x == 0.0 { 0 } else { (2 - x.abs().log10().floor() as i32).clamp(0, 12) as usize };
            format!("{x:.decimals$}")
        })
    };
    let small = |s: String| egui::RichText::new(s).small();
    let pair = |v: &Value| crate::i18n::fmt("{px} px / {map}", &[("px", &n(&v["pixels"])), ("map", &n(&v["map"]))]);
    let cell = |ui: &mut Ui, v: &Value| drop(ui.label(small(pair(v))));
    // The comparison is narrow: pixels, and the map's units on hover.
    let px_cell = |ui: &mut Ui, v: &Value| {
        ui.label(small(crate::i18n::fmt("{px} px", &[("px", &n(&v["pixels"]))])))
            .on_hover_text(crate::i18n::fmt("{map} in map units", &[("map", &n(&v["map"]))]));
    };
    if let Some(rows) = r["transforms"].as_array() {
        egui::Grid::new("wf_fit_all").striped(true).spacing(vec2(8.0, 2.0)).show(ui, |ui| {
            for h in [tl!("Transformation"), tl!("RMSE"), tl!("Left out")] {
                ui.label(small(h.to_string()).strong());
            }
            ui.end_row();
            for row in rows {
                let id = row["transform"].as_str().unwrap_or("");
                let mark = if r["recommended"].as_str() == Some(id) { " ★" } else { "" };
                ui.label(small(format!("{id}{mark}")));
                match row["error"].as_str() {
                    // Why it can't be fitted is said under the table: a long text would widen it past the pane.
                    Some(_) => {
                        ui.label(small("–".into()));
                        ui.label(small("–".into()));
                    }
                    None => {
                        px_cell(ui, &row["rmse"]);
                        if row["leaveOneOut"].is_null() { drop(ui.label(small("–".into()))) } else { px_cell(ui, &row["leaveOneOut"]) }
                    }
                }
                ui.end_row();
            }
        });
        for row in rows {
            if let Some(e) = row["error"].as_str() {
                ui.add(
                    egui::Label::new(small(crate::i18n::fmt(
                        "{id}: {error}",
                        &[("id", row["transform"].as_str().unwrap_or("")), ("error", e)],
                    )))
                    .wrap(),
                );
            }
        }
        // Why a "Left out" cell is empty, once each, as the engine says it.
        let mut notes: Vec<&str> = rows.iter().filter_map(|row| row["leaveOneOutNote"].as_str()).collect();
        notes.dedup();
        for note in notes {
            ui.label(small(note.to_string()).weak());
        }
        return;
    }
    ui.label(small(crate::i18n::fmt("{id}: RMSE {rmse}", &[("id", r["transform"].as_str().unwrap_or("")), ("rmse", &pair(&r["rmse"]))])));
    // Only the rows in view are laid out: a fit of the 1000 points the engine takes has a row each.
    let height = ui.spacing().interact_size.y;
    let residuals = r["residuals"].as_array().map_or(&[][..], Vec::as_slice);
    egui_extras::TableBuilder::new(ui)
        .id_salt("wf_fit_one")
        .striped(true)
        .vscroll(true)
        .max_scroll_height(200.0)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(egui_extras::Column::exact(40.0))
        .column(egui_extras::Column::auto())
        .column(egui_extras::Column::remainder())
        .header(height, |mut header| {
            for h in [tl!("Point"), tl!("Residual"), tl!("Left out")] {
                header.col(|ui| drop(ui.label(small(h.to_string()).strong())));
            }
        })
        .body(|body| {
            body.rows(height, residuals.len(), |mut row| {
                let i = row.index();
                let res = &residuals[i];
                row.col(|ui| drop(ui.label(small((i + 1).to_string()))));
                if res.is_null() {
                    row.col(|ui| drop(ui.label(small("–".into()))));
                    row.col(|ui| drop(ui.label(small("–".into()))));
                } else {
                    // Each residual is an (x, y) offset: its length is what is shown.
                    let len =
                        |v: &Value| v.as_array().map_or(0.0, |a| a.iter().filter_map(Value::as_f64).map(|x| x * x).sum::<f64>().sqrt());
                    row.col(|ui| cell(ui, &json!({"pixels": len(&res["pixels"]), "map": len(&res["map"])})));
                    row.col(|ui| {
                        if res["leaveOneOut"].is_null() {
                            drop(ui.label(small("–".into())));
                        } else {
                            cell(ui, &res["leaveOneOut"]);
                        }
                    });
                }
            });
        });
    // Why a "Left out" cell is empty, as the engine says it.
    if let Some(note) = r["leaveOneOutNote"].as_str() {
        ui.label(small(note.to_string()).weak());
    }
}

/// The lines the Script pane's box starts with; the fewest it keeps when the pane is short.
const SCRIPT_MIN_ROWS: usize = 10;
/// The most lines a run's results take below the Script pane's buttons; more scroll there.
const SCRIPT_OUT_ROWS: f32 = 6.0;

/// The Script pane, laid out to the pane's own height, out of the right pane's scroll (as the SQL
/// and Assistant panes are): the box grows with the script down to the buttons and then scrolls
/// inside, so Run and a run's results stay in view, and its height doesn't follow a scroll of the
/// pane. Only a pane too short for the box's first lines and the buttons scrolls as a whole.
pub fn script_pane(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    start_over_in_another_project(app);
    if app.workflow.script_window.out {
        crate::scriptwindow::placeholder(app, ui);
    } else {
        script_editor(app, ui, t);
    }
}

/// The hint, the box, its buttons and the last run's results: in the pane, or in the script's own
/// window.
pub(crate) fn script_editor(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    egui::Frame::NONE.inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
        // The hint above the box (two lines, in a narrow pane), the box's first lines, the rest.
        let hint = (ui.text_style_height(&egui::TextStyle::Small) + ui.spacing().item_spacing.y) * 2.0;
        let need = hint + script_rows(ui) + script_below(app, ui);
        if ui.available_height() >= need {
            script(app, ui, t, true);
        } else {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| script(app, ui, t, false));
        }
    });
}

/// Another project replaced the Script pane's, however it came (the interface, a script, the
/// assistant, an agent): the pane starts blank, as the project does (#1511). Its script, results
/// and count were for what was closed. A run still to land from it is left by the read jobs, and
/// [`script_ran`] keeps it out of the pane; its notice stays among the session's.
pub(crate) fn start_over_in_another_project(app: &mut RustGisApp) {
    let opened = app.session.opened;
    if app.workflow.script_project.is_some_and(|p| p != opened) {
        clear_script(app);
        // The find bar too: its query and replacement were typed for what was closed.
        app.workflow.script_find = Default::default();
    }
    app.workflow.script_project = Some(opened);
}

/// The Clear button: [`clear_script`], with the script first kept as an undo step of the box and
/// the focus given to the box, so Ctrl+Z brings the script back. The box records undo steps only
/// while focused, so the step is added here, as `scriptcomplete::accept` does.
fn clear_keeping_undo(app: &mut RustGisApp, ui: &Ui, box_id: egui::Id) {
    keep_for_undo(app, ui.ctx(), box_id);
    clear_script(app);
    ui.memory_mut(|m| m.request_focus(box_id));
}

/// The Script box's script kept as an undo step of the box, its cursor at the start, before
/// something else replaces it (Clear, Open in Script Pane).
fn keep_for_undo(app: &RustGisApp, ctx: &egui::Context, box_id: egui::Id) {
    keep_for_undo_of(ctx, box_id, &app.workflow.script);
}

/// [`keep_for_undo`] for the script `script` (what the find bar replaces in).
pub(crate) fn keep_for_undo_of(ctx: &egui::Context, box_id: egui::Id, script: &str) {
    use egui::text::{CCursor, CCursorRange};
    let mut state = egui::widgets::text_edit::TextEditState::load(ctx, box_id).unwrap_or_default();
    let mut undoer = state.undoer();
    let end = CCursorRange::one(CCursor::new(script.chars().count()));
    undoer.add_undo(&(state.cursor.char_range().unwrap_or(end), script.to_string()));
    state.set_undoer(undoer);
    state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(0))));
    state.store(ctx, box_id);
}

/// Whether a Script pane run is under way or waiting: what lands from it would land in a script
/// replaced meanwhile.
pub(crate) fn script_running(app: &RustGisApp) -> bool {
    !app.workflow.script_started.is_empty()
}

/// Opens `script` in the Script pane (the session log's Open in Script Pane), in place of the
/// pane's script and results, as Clear empties them: the script that was there comes back with
/// Ctrl+Z, even one left from a project since replaced (kept first, then the pane started over,
/// so that doesn't empty it when it next shows). Nothing while a run is under way
/// ([`script_running`]).
pub(crate) fn open_script(app: &mut RustGisApp, ctx: &egui::Context, script: String) {
    if script_running(app) {
        return;
    }
    let box_id = egui::Id::unique("script_text");
    keep_for_undo(app, ctx, box_id);
    start_over_in_another_project(app);
    clear_script(app);
    app.workflow.script = script;
    app.workflow.script_window.forward = true;
    if app.workflow.script_window.out {
        // The box is the other window's, whose own pass gives it the keys.
        app.workflow.script_focus_requested = true;
    } else {
        app.ui.open_right(crate::RightPane::Script);
        ctx.memory_mut(|m| m.request_focus(box_id));
    }
}

/// Load…: a script file read into the Script pane in place of its script ([`open_script`]). In
/// the browser and on a phone the shell's picker answers later, through [`script_picked`].
fn load_script(app: &mut RustGisApp, ctx: &egui::Context) {
    if let Some(open) = &app.services.open_async {
        open("script");
        return;
    }
    let Some(path) = crate::dialogs::pick_open(&["txt"], tl!("Script")) else { return };
    open_script_path(app, ctx, path);
}

/// Opens a script file picked from the system's asynchronous picker on the desktop.
pub(crate) fn open_script_path(app: &mut RustGisApp, ctx: &egui::Context, path: String) {
    // One byte past the limit is enough to refuse it, whatever the file's size.
    let read = std::fs::File::open(&path).and_then(|file| {
        use std::io::Read;
        let mut bytes = Vec::new();
        file.take(crate::SCRIPT_FILE_MAX_BYTES as u64 + 1).read_to_end(&mut bytes).map(|_| bytes)
    });
    let name = std::path::Path::new(&path).file_name().map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
    let unread = |e: std::io::Error| crate::i18n::fmt("{path}: {error}", &[("path", &path), ("error", &e.to_string())]);
    match read.map_err(unread).and_then(|bytes| script_text(app, &name, &bytes)) {
        Ok(script) => open_script(app, ctx, script),
        Err(e) => app.session.notify(e, true),
    }
}

/// A script file the shell's picker read for Load…, kept for [`RustGisApp::logic`] to open once
/// the inbox is read. A file [`script_text`] refuses is said, and the pane's script stays.
pub(crate) fn script_picked(app: &mut RustGisApp, name: &str, bytes: &[u8]) -> Result<Value, String> {
    let script = script_text(app, name, bytes).inspect_err(|e| app.session.notify(e.clone(), true))?;
    app.workflow.script_picked = Some(script);
    Ok(Value::Null)
}

/// Script file `name`'s text for the Script pane, without the byte-order mark some editors
/// start a UTF-8 file with (it would make the first line's command unknown): refused when it is
/// over [`crate::SCRIPT_FILE_MAX_BYTES`] or isn't UTF-8 text, or while a run is under way (its
/// results would land in the replaced script).
fn script_text(app: &RustGisApp, name: &str, bytes: &[u8]) -> Result<String, String> {
    if script_running(app) {
        return Err(tl!("Wait for the run to finish").to_string());
    }
    if bytes.len() > crate::SCRIPT_FILE_MAX_BYTES {
        return Err(crate::i18n::fmt("{file} is larger than 1 MB", &[("file", name)]));
    }
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    std::str::from_utf8(bytes).map(str::to_owned).map_err(|_| crate::i18n::fmt("{file} isn't UTF-8 text", &[("file", name)]))
}

/// The Script pane emptied: its script, results and count, so the next run is `Run #1`, and the
/// Details window with the run it showed. Clear does it, and another project opening.
fn clear_script(app: &mut RustGisApp) {
    let w = &mut app.workflow;
    w.script.clear();
    w.script_out.clear();
    w.script_last = None;
    w.script_details = false;
}

/// The height of the Script box's first lines.
fn script_rows(ui: &Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Monospace) * SCRIPT_MIN_ROWS as f32
}

/// The height the Script pane needs below its box: the cursor's line and column, the buttons, the
/// last run's line, and its results (their own scroll, at most SCRIPT_OUT_ROWS lines) when there
/// are any.
fn script_below(app: &RustGisApp, ui: &Ui) -> f32 {
    let gap = ui.spacing().item_spacing.y;
    // A row: as tall as a button, whatever its text.
    let last = if app.workflow.script_last.is_none() { 0.0 } else { ui.spacing().interact_size.y + gap };
    let results = if app.workflow.script_out.is_empty() { 0.0 } else { script_out_height(ui) + gap };
    // The row that says where the cursor is (#2831).
    let cursor = script_cursor_height(ui) + gap;
    // The buttons' row: as tall as it was last drawn, which is more than a row where it wraps.
    let actions = ui.data(|d| d.get_temp::<f32>(script_actions_key())).unwrap_or(0.0).max(ui.spacing().interact_size.y);
    actions + gap * 3.0 + cursor + last + results
}

/// Where the Script pane keeps how tall its buttons' row was last drawn.
fn script_actions_key() -> egui::Id {
    egui::Id::unique("script_actions_height")
}

/// Runs the Script pane's `script`: on the desktop its tools on a thread of their own first, the
/// status bar showing it and Cancel, the results saying so until it lands ([`script_ran`]).
fn start_script(app: &mut RustGisApp, script: String) {
    // When it started and how long it took: a tool run outside the app in the browser
    // (`gp.finish`) ends later.
    let at = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    app.workflow.script_started.push_back(ScriptStart {
        at,
        asked: web_time::Instant::now(),
        opened: app.session.opened,
        script: script.clone(),
    });
    app.workflow.script_out = vec![(tl!("Running…").to_string(), false)];
    // Its error, which the mark goes with, is no longer shown.
    if let Some(last) = app.workflow.script_last.as_mut() {
        last.stopped_at = None;
    }
    app.workflow.script_asking = true;
    #[cfg(not(target_arch = "wasm32"))]
    let _ = crate::readjob::run_then(app, "script.run", json!({"script": script}), Some(script_ran));
    #[cfg(target_arch = "wasm32")]
    {
        let r = app.run("script.run", json!({"script": script}));
        script_ran(app, crate::Landed::Ran(r));
    }
    app.workflow.script_asking = false;
}

/// A Script pane run as it lands, in the pane: its number, how long it took, and each line's
/// result, or why it didn't run.
fn script_ran(app: &mut RustGisApp, landed: crate::Landed) {
    let now = web_time::Instant::now();
    let opened = app.session.opened;
    let queue = &mut app.workflow.script_started;
    let this = if std::mem::take(&mut app.workflow.script_asking) { queue.pop_back() } else { queue.pop_front() };
    let ScriptStart { at: asked_at, asked, opened: asked_in, script: ran_script } =
        this.unwrap_or_else(|| ScriptStart { at: 0, asked: now, opened, script: app.workflow.script.clone() });
    // Asked in a project since replaced and not run (left as another opened, or cancelled): the
    // pane started blank for the new one, and its notice is the session's.
    if asked_in != opened && !matches!(landed, crate::Landed::Ran(_)) {
        app.workflow.script_landed = Some(now);
        return;
    }
    // One that waited for the run before it started as that one landed.
    let started = app.workflow.script_landed.filter(|&l| l > asked).unwrap_or(asked);
    let at = if asked_at == 0 { 0 } else { asked_at.saturating_add(started.duration_since(asked).as_secs()) };
    app.workflow.script_landed = Some(now);
    // A script that opened a project itself is kept with its results, in the project it opened,
    // as its first run there.
    let n = match app.workflow.script_last.as_ref() {
        Some(r) if asked_in == opened => r.n.saturating_add(1),
        _ => 1,
    };
    app.workflow.script_project = Some(opened);
    // A run that stops is undone whole (`Session::guarded` restores the project), so its error
    // is all it has to tell.
    let (ran, error) = match landed {
        crate::Landed::Ran(Ok(mut v)) => match v.get_mut("ran").map(Value::take) {
            Some(Value::Array(a)) => (a, None),
            _ => (Vec::new(), None),
        },
        crate::Landed::Ran(Err(e)) | crate::Landed::NotRun(e) => (Vec::new(), Some(e)),
    };
    app.workflow.script_out = match &error {
        None => ran.iter().map(|r| (format!("{} → {}", r["command"].as_str().unwrap_or(""), preview(&r["result"])), false)).collect(),
        Some(e) => vec![(e.clone(), true)],
    };
    let ran = ran
        .into_iter()
        .map(|mut r| ScriptLine {
            line: r["line"].as_u64().unwrap_or(0),
            command: r["command"].as_str().unwrap_or("").to_string(),
            result: r.get_mut("result").map(Value::take).unwrap_or_default(),
            text: Vec::new(),
        })
        .collect();
    // Read in the script that ran, which the box may no longer hold: typed over meanwhile, the
    // mark waits for that text to come back (undo).
    let stopped_at =
        error.as_deref().and_then(|e| rustgis_engine::cmd::workflows::script_error_at(&ran_script, e)).map(|(line, column)| StoppedAt {
            line,
            column,
            index: stopped_index(&ran_script, line, column),
            script: egui::util::hash(&ran_script),
        });
    app.workflow.script_last = Some(ScriptRun { n, secs: now.duration_since(started).as_secs_f64(), at, ran, error, stopped_at });
    // Another still to land: the results say so first, above this one's, where their scroll
    // starts, however many lines it ran. One asked in a project this run replaced is left, not
    // run, so it isn't told.
    if app.workflow.script_started.iter().any(|s| s.opened == opened) {
        app.workflow.script_out.insert(0, (tl!("Running…").to_string(), false));
    }
    app.map.invalidate();
}

/// The most height a run's results take.
fn script_out_height(ui: &Ui) -> f32 {
    (ui.text_style_height(&egui::TextStyle::Small) + ui.spacing().item_spacing.y) * SCRIPT_OUT_ROWS
}

/// The height of the row that says where the Script box's cursor is: a line of small text.
fn script_cursor_height(ui: &Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Small)
}

/// Before the box reads the keys: a paste into it that would take the script over the
/// [`crate::SCRIPT_FILE_MAX_BYTES`] Load… accepts is taken out of the frame's events, so it is never
/// laid out, and said (#3057). Refused whole, as half a script could still run. A script already over
/// it takes a paste that doesn't make it larger. The selection a paste replaces is the one the last
/// frame left.
fn refuse_huge_paste(app: &mut RustGisApp, ui: &Ui, box_id: egui::Id) {
    if !ui.memory(|m| m.has_focus(box_id)) || !ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_)))) {
        return;
    }
    let script = &app.workflow.script;
    let mut selected: usize = crate::widgets::cursor_range(ui.ctx(), box_id).map_or(0, |r| {
        let (a, b) = (r.primary.index.0, r.secondary.index.0);
        script.chars().skip(a.min(b)).take(a.abs_diff(b)).map(char::len_utf8).sum()
    });
    let mut len = script.len();
    let mut refused = false;
    ui.input_mut(|i| {
        i.events.retain(|e| {
            // The box ignores an empty paste, selection and all.
            let egui::Event::Paste(text) = e else { return true };
            if text.is_empty() {
                return true;
            }
            let after = len.saturating_sub(selected).saturating_add(text.len());
            if after > crate::SCRIPT_FILE_MAX_BYTES && after > len {
                refused = true;
                return false;
            }
            (len, selected) = (after, 0);
            true
        });
    });
    if refused {
        let text = tl!("The paste would make the script larger than 1 MB: nothing was pasted").to_string();
        // Once while it shows: a held key repeats, and each repeat comes here. One that has had
        // its time is still listed until this frame's toasts are drawn.
        let now = ui.input(|i| i.time);
        if !app.map.toasts.iter().any(|t| t.text == text && t.live(now)) {
            app.session.notify(text, true);
        }
    }
}

/// The Script pane's content: commands typed one per line, run in order, coloured as they're typed
/// (#653). `fit`: the box grows down to the buttons (the pane's own layout); else it keeps its
/// first lines, in a pane that scrolls as a whole.
fn script(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, fit: bool) {
    ui.label(egui::RichText::new(tl!("One command per line: id {json}. Lines starting with # are comments.")).small().weak());
    let unknown = crate::scriptcolor::unknown_ids_cached(ui, &app.session, &app.workflow.script);
    let palette = crate::scriptcolor::Palette::of(t);
    // The box grows with the script down to what the buttons and results leave (the pane's own
    // layout: `available_height` is what's left of the pane), then scrolls inside it.
    let min = script_rows(ui);
    let room = if fit { (ui.available_height() - script_below(app, ui)).max(min) } else { min };
    let out_h = script_out_height(ui);
    // One id whether the pane scrolls as a whole or not, so resizing it across that keeps the
    // box's focus, cursor and selection.
    let box_id = egui::Id::unique("script_text");
    refuse_huge_paste(app, ui, box_id);
    // Ctrl+Enter (⌘+Enter) runs the script (#773), taken before the box sees it, so it runs rather
    // than breaking the line; once a press, not again for each repeat of a key held down. The box
    // keeps the focus, so the list closes, as Escape closes it.
    let ctrl_enter = ui.memory(|m| m.has_focus(box_id))
        && ui.input_mut(|i| {
            let mut run = false;
            i.events.retain(|e| match e {
                egui::Event::Key { key: egui::Key::Enter, pressed: true, repeat, modifiers, .. }
                    if modifiers.matches_logically(egui::Modifiers::COMMAND) =>
                {
                    run |= !repeat;
                    false
                }
                _ => true,
            });
            run
        });
    if ctrl_enter {
        crate::scriptcomplete::close(ui, box_id);
    }
    // The suggestion list's keys (#662), taken before the box sees them.
    if let Some((offer, item)) = crate::scriptcomplete::keys(ui, box_id, &app.workflow.script) {
        crate::scriptcomplete::accept(ui, box_id, &mut app.workflow.script, &offer, &item, &app.session);
    }
    // Braces, brackets and quotes closing themselves (#662): what the box does with the keys,
    // followed through after it.
    let stopped = stopped_at(app);
    // The find bar (#2996), above the box: Ctrl+F opens it; a replace changes the script here.
    let running = script_running(app);
    crate::scriptfind::keys(ui, box_id, &app.workflow.script, &mut app.workflow.script_find);
    let before = crate::completion::before(ui, box_id, &app.workflow.script);
    // With the find bar open the box keeps Escape too, to close it, rather than drop the focus.
    let mut filter = crate::scriptcomplete::filter(ui, box_id);
    filter.escape |= app.workflow.script_find.is_open();
    // Long lines as one row, if asked: which stay whole is read before the box lays them out.
    let collapse = app.workflow.script_collapse;
    let open = if collapse {
        crate::scriptcollapse::open_lines(ui.ctx(), box_id, &app.workflow.script, &mut app.workflow.script_find)
    } else {
        Vec::new()
    };
    let collapsed = std::cell::RefCell::new(crate::scriptcollapse::Collapsed::default());
    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap: f32| {
        if collapse {
            collapsed.replace(crate::scriptcollapse::measure(ui, buf.as_str(), wrap, &open));
        }
        crate::scriptcolor::layout(ui, buf.as_str(), &unknown, palette, wrap, &collapsed.borrow().ranges)
    };
    // In a window of its own the lines are numbered, as a run's error names them.
    let detached = app.workflow.script_window.out;
    let numbers = if detached { crate::scriptwindow::numbers_width(ui, &app.workflow.script) } else { 0 };
    let out = egui::ScrollArea::vertical().id_salt("script_box").max_height(room).auto_shrink([false, true]).show(ui, |ui| {
        let out = egui::TextEdit::multiline(&mut app.workflow.script)
            .id(box_id)
            .code_editor()
            .event_filter(filter)
            .layouter(&mut layouter)
            .desired_rows(SCRIPT_MIN_ROWS)
            .desired_width(f32::INFINITY)
            .margin(egui::Margin { left: numbers.max(4), right: 4, top: 2, bottom: 2 })
            .hint_text("map.goToXY {\"lon\": 2.35, \"lat\": 48.85, \"scale\": 5000000}\nselect.byAttributes {\"layer\": \"Cities\", \"where\": \"pop_max > 1000000\"}")
            .show(ui);
        crate::scriptcollapse::paint(ui, &out, &collapsed.borrow());
        crate::scriptcollapse::follow(ui, box_id, &out);
        crate::scriptcollapse::beside(ui, box_id, &out, &collapsed.borrow());
        crate::scriptfind::paint(ui, &out, &app.workflow.script, &mut app.workflow.script_find);
        if numbers > 0 {
            crate::scriptwindow::paint_numbers(ui, &out, f32::from(numbers));
        }
        // Asked by a click on the error, taken every frame: one that doesn't show the stop (a key
        // typed) drops it, rather than leaving it for a later stop.
        let go = ui.data_mut(|d| d.remove_temp::<bool>(box_id.with("go_to_stopped"))).is_some();
        // Not in the frame of a key: `stopped` was read from the text before it.
        if let Some(at) = stopped.filter(|_| !out.response.changed()) {
            paint_stopped(ui, &out, at);
            // Once, inside this scroll, which takes it as it ends. The box scrolls to its cursor
            // only when the cursor moves within it.
            if go {
                let origin = crate::widgets::text_origin(&out);
                let cursor = out.galley.pos_from_cursor(stopped_cursor(at.index)).translate(origin);
                ui.scroll_to_rect(cursor, Some(egui::Align::Center));
            }
        }
        out
    });
    if std::mem::take(&mut app.workflow.script_focus_requested) {
        out.inner.response.request_focus();
        ui.ctx().request_repaint();
    }
    // The same for its error's click (see the mark's paint above).
    let stopped = stopped.filter(|_| !out.inner.response.changed());
    let clicked = crate::scriptcomplete::show(ui, box_id, &out.inner, out.inner_rect, &app.workflow.script, &app.session);
    crate::scriptcomplete::hint(ui, box_id, &out.inner, out.inner_rect, &app.workflow.script, &app.session);
    if let Some((offer, item)) = clicked {
        crate::scriptcomplete::accept(ui, box_id, &mut app.workflow.script, &offer, &item, &app.session);
    } else {
        crate::scriptcomplete::braces(ui, before, &out.inner, &mut app.workflow.script);
    }
    // Over the box's top right, once it is laid out; a replace it makes comes after the box's own
    // keys, so it is not read as what a key did.
    let w = &mut app.workflow;
    for cut in crate::scriptfind::show(ui, box_id, &mut w.script, running, out.inner_rect, &mut w.script_find) {
        app.session.notify(cut, false);
    }
    // The box was laid out with the lines open before its own keys and clicks.
    if collapse {
        crate::scriptcollapse::settle(ui.ctx(), box_id, &app.workflow.script, &mut app.workflow.script_find, &open);
    }
    // Where the box's cursor is (#2831), focused or not, on the right of a row of its own: the
    // row of buttons has no room for it in a narrow pane. The row is there before the box has a
    // cursor too, so nothing below moves when it gets one. Read from the box's state as it is
    // now, not from `out`: a suggestion accepted from the list moves the cursor after the box, and
    // `out.cursor_range` is None while the box isn't focused.
    let size = vec2(ui.available_width(), script_cursor_height(ui));
    ui.allocate_ui_with_layout(size, egui::Layout::right_to_left(egui::Align::Center), |ui| {
        // An empty row takes no height: without this the buttons below move when the first cursor
        // appears.
        ui.set_min_height(size.y);
        if let Some(range) = crate::widgets::cursor_range(ui.ctx(), box_id) {
            let (line, col) = line_col(&app.workflow.script, range.primary.index.0);
            let selected = range.primary.index.0.abs_diff(range.secondary.index.0);
            let (line, col, n) = (line.to_string(), col.to_string(), selected.to_string());
            let place = if selected > 0 {
                crate::i18n::fmt("Ln {line}, Col {col} ({n} selected)", &[("line", &line), ("col", &col), ("n", &n)])
            } else {
                crate::i18n::fmt("Ln {line}, Col {col}", &[("line", &line), ("col", &col)])
            };
            ui.label(egui::RichText::new(place).small().weak())
                .on_hover_text(tl!("The cursor's line and column, and how many characters are selected"));
        }
    });
    let actions = ui.horizontal_wrapped(|ui| {
        // As egui reads the keys: ⌘ on a Mac, the browser's too (from its user agent).
        let mac = ui.ctx().os().is_mac();
        let shortcut = if mac { "⌘+Enter" } else { "Ctrl+Enter" };
        let run = ui.button(tl!("Run")).on_hover_text(crate::i18n::fmt("Run the script ({keys})", &[("keys", shortcut)])).clicked();
        if run || ctrl_enter {
            let script = app.workflow.script.clone();
            start_script(app, script);
        }
        if ui.button(tl!("Commands…")).on_hover_text(tl!("Search every command and its parameters")).clicked() {
            let _ = app.run("ui.commandSearch", Value::Null);
        }
        // Not while a run is under way: its results would land in the replaced or emptied pane.
        let running = script_running(app);
        let undo = if mac { "⌘+Z" } else { "Ctrl+Z" };
        let mut load = ui
            .add_enabled(!running, egui::Button::new(tl!("Load…")))
            .on_hover_text(crate::i18n::fmt("Read a script from a file in place of this one ({keys} brings it back)", &[("keys", undo)]));
        if running {
            load = load.on_disabled_hover_text(tl!("Wait for the run to finish"));
        }
        if load.clicked() {
            load_script(app, ui.ctx());
        }
        let w = &app.workflow;
        let anything = !w.script.is_empty() || !w.script_out.is_empty() || w.script_last.is_some();
        let mut clear = ui
            .add_enabled(anything && !running, egui::Button::new(tl!("Clear")))
            .on_hover_text(crate::i18n::fmt("Empty the script and its results ({keys} brings the script back)", &[("keys", undo)]));
        if running {
            clear = clear.on_disabled_hover_text(tl!("Wait for the run to finish"));
        }
        if clear.clicked() {
            clear_keeping_undo(app, ui, box_id);
        }
        // In its window, the way back; Detach is on the side pane's header, as for the other panes.
        if detached && ui.button(tl!("Attach")).on_hover_text(tl!("Put the editor back in the side pane")).clicked() {
            let _ = app.run("ui.script.window", serde_json::json!({"detached": false}));
        }
        ui.checkbox(&mut app.workflow.script_collapse, tl!("Collapse long lines"))
            .on_hover_text(tl!("Show each line that doesn't fit one row as its beginning and …, except the one with the cursor"));
    });
    // How tall the buttons' row was: it wraps in a narrow pane, and the box leaves it room.
    ui.data_mut(|d| d.insert_temp(script_actions_key(), actions.response.rect.height()));
    // Above the results' scroll, so it stays in view: its number and how long it took, and on
    // the right when it started, as the Geoprocessing History tells it (UTC: the app has no time
    // zone).
    let mut details = false;
    if let Some(r) = &app.workflow.script_last {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(run_line(r)).small().strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                details = ui.small_button(tl!("Details…")).on_hover_text(tl!("Each line's whole result, to read or copy")).clicked();
                if let Some(time) = run_time(r) {
                    ui.label(egui::RichText::new(time).small().weak());
                }
            });
        });
    }
    app.workflow.script_details |= details;
    // In a scroll of their own, so a long error (it wraps) can't push them out of the pane. A
    // result is cut here; Details… shows it whole.
    egui::ScrollArea::vertical().id_salt("script_out").max_height(out_h).auto_shrink([false, true]).show(ui, |ui| {
        for (line, err) in &app.workflow.script_out {
            let c = if *err { SCRIPT_ERROR } else { ui.visuals().text_color() };
            // A coded error says its cause; Details… keeps the code with the whole message.
            let shown = err.then(|| crate::diagnosticlog::plain_cause(line)).flatten().map(|cause| crate::i18n::shaped(&cause));
            let shown = shown.as_deref().unwrap_or(line);
            let text = egui::RichText::new(shown.chars().take(SCRIPT_PREVIEW).collect::<String>()).monospace().small().color(c);
            // The error, while the box holds the script that stopped, goes to where it did.
            match stopped.filter(|_| *err) {
                Some(at) => {
                    let go = ui
                        .add(egui::Label::new(text).sense(egui::Sense::click()))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(crate::i18n::fmt("Go to line {line}", &[("line", &at.line.to_string())]));
                    if go.clicked() {
                        go_to_stopped(ui, box_id, at.index);
                    }
                }
                None => {
                    ui.label(text);
                }
            }
        }
    });
}

/// Where the last run stopped, while the box holds the script it ran: a hash of the script each
/// frame, only after a run that stopped (the colours' cache hashes it every frame already).
fn stopped_at(app: &RustGisApp) -> Option<StoppedAt> {
    let at = app.workflow.script_last.as_ref()?.stopped_at?;
    (at.script == egui::util::hash(&app.workflow.script)).then_some(at)
}

/// The box's cursor index (in characters) of `line`'s `column` in `script` (1-based), else of the
/// line's start.
fn stopped_index(script: &str, line: usize, column: Option<usize>) -> usize {
    let before: usize = script.split_inclusive('\n').take(line.saturating_sub(1)).map(|l| l.chars().count()).sum();
    before + column.map_or(0, |c| c.saturating_sub(1))
}

/// The line and column (1-based, in characters) of the box's cursor `index` in `script`: the
/// script's lines, a line that wraps being one, as a run's error names them ([`stopped_index`]
/// the other way). An index past the end, left from a text since replaced, counts to the end. The
/// `\r` of a Windows line end, which a script loaded from a file keeps, has no column of its own.
/// Counted each frame, up to the cursor: less than the colours' cache, which hashes the whole
/// script each frame.
fn line_col(script: &str, index: usize) -> (usize, usize) {
    script.chars().take(index).fold((1, 1), |(line, col), c| match c {
        '\n' => (line + 1, 1),
        '\r' => (line, col),
        _ => (line, col + 1),
    })
}

/// Where the last run stopped, marked in the box (#2815): its line's rows tinted red across the
/// box, and for JSON that doesn't read, its column underlined. Over the text, translucent: the box
/// paints its own background over anything drawn before it.
fn paint_stopped(ui: &Ui, out: &egui::text_edit::TextEditOutput, at: StoppedAt) {
    let galley = &out.galley;
    let origin = crate::widgets::text_origin(out);
    let clip = out.text_clip_rect;
    let painter = ui.painter().with_clip_rect(clip.intersect(ui.clip_rect()));
    let mut line = 1;
    for row in &galley.rows {
        if line == at.line {
            let y = row.rect().translate(origin).y_range();
            painter.rect_filled(egui::Rect::from_x_y_ranges(clip.x_range(), y), 0.0, SCRIPT_ERROR.gamma_multiply(0.2));
        }
        line += usize::from(row.ends_with_newline);
        if line > at.line {
            break;
        }
    }
    if at.column.is_some() {
        use egui::text::CCursor;
        let a = galley.pos_from_cursor(stopped_cursor(at.index)).translate(origin);
        let b = galley.pos_from_cursor(CCursor::new(at.index + 1)).translate(origin);
        // The next character on the same row, else a character's width.
        let width = if b.min.y == a.min.y && b.min.x > a.min.x { b.min.x - a.min.x } else { a.height() * 0.5 };
        let y = a.bottom() - 1.0;
        painter.line_segment([egui::pos2(a.min.x, y), egui::pos2(a.min.x + width, y)], egui::Stroke::new(2.0, SCRIPT_ERROR));
    }
}

/// The cursor at a stop's `index`: a column at the start of a wrapped row is that row's, not the
/// end of the row above (the default when a cursor sits on the break).
fn stopped_cursor(index: usize) -> egui::text::CCursor {
    egui::text::CCursor { prefer_next_row: true, ..egui::text::CCursor::new(index) }
}

/// The box's cursor put where the last run stopped, the box focused, and asked to scroll there
/// on the next frame (as it lays the box out: [`paint_stopped`]'s caller).
fn go_to_stopped(ui: &Ui, box_id: egui::Id, index: usize) {
    use egui::text::CCursorRange;
    crate::widgets::set_cursor_range(ui.ctx(), box_id, CCursorRange::one(stopped_cursor(index)));
    ui.memory_mut(|m| m.request_focus(box_id));
    // The scroll waits for the next frame; without this, for the next event.
    ui.ctx().request_repaint();
    ui.data_mut(|d| d.insert_temp(box_id.with("go_to_stopped"), true));
}

/// The colour of a Script pane run's error.
const SCRIPT_ERROR: egui::Color32 = egui::Color32::from_rgb(0xC0, 0x30, 0x30);

/// A run's number and how long it took: `Run #2 (0.84 s)`.
fn run_line(r: &ScriptRun) -> String {
    crate::i18n::fmt("Run #{n} ({secs} s)", &[("n", &r.n.to_string()), ("secs", &format!("{:.2}", r.secs))])
}

/// When a run started, in UTC (the app has no time zone), if the clock could tell.
fn run_time(r: &ScriptRun) -> Option<String> {
    (r.at > 0).then(|| crate::i18n::fmt("{time} UTC", &[("time", &rustgis_engine::map::graphics::civil(r.at).1)]))
}

/// The most rows a result shows at once in the Details window; a longer one scrolls.
const SCRIPT_DETAILS_ROWS: f32 = 24.0;

/// The most characters of a result, or of an error, the pane shows: a line of the results.
const SCRIPT_PREVIEW: usize = 400;

/// The most characters in a row of the Details window: a longer line is split into rows.
const SCRIPT_ROW_CHARS: usize = 200;

/// A result laid out to read: indented JSON, a key a line.
fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

/// A result as the pane shows it: its JSON on one line, written no further than the pane shows
/// (SCRIPT_PREVIEW characters), so a long one (an export's text) isn't written out whole only to
/// be cut.
fn preview(v: &Value) -> String {
    /// Takes bytes until it holds enough for SCRIPT_PREVIEW characters (at most 4 bytes each),
    /// then refuses the rest, which stops the writing.
    struct Capped(Vec<u8>);
    impl std::io::Write for Capped {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let room = (SCRIPT_PREVIEW * 4).saturating_sub(self.0.len());
            if room == 0 {
                return Err(std::io::ErrorKind::WriteZero.into());
            }
            let taken = bytes.get(..bytes.len().min(room)).unwrap_or_default();
            self.0.extend_from_slice(taken);
            Ok(taken.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut out = Capped(Vec::new());
    // Stopped by Capped once it's full: what was written is the preview.
    let _ = serde_json::to_writer(&mut out, v);
    // A character cut at the end lies past the SCRIPT_PREVIEW kept.
    String::from_utf8_lossy(&out.0).chars().take(SCRIPT_PREVIEW).collect()
}

/// A result's text as the Details window's rows: a line of the indented JSON a row, and a line
/// longer than SCRIPT_ROW_CHARS (a long string, such as an export's text, which JSON keeps on one
/// line) split into rows of that many characters, so no row in view is long to lay out.
fn rows(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut chars = line.chars().peekable();
        if chars.peek().is_none() {
            out.push(String::new());
        }
        while chars.peek().is_some() {
            out.push(chars.by_ref().take(SCRIPT_ROW_CHARS).collect());
        }
    }
    out
}

/// A run's line as the Details window heads it: `line 3: raster.gcpFit`.
fn line_head(l: &ScriptLine) -> String {
    crate::i18n::fmt("line {n}: {command}", &[("n", &l.line.to_string()), ("command", &l.command)])
}

/// The whole of a run as Copy All gives it: its line, then each line's head and result, then why
/// it stopped.
fn run_text(r: &ScriptRun) -> String {
    let mut out = run_line(r);
    if let Some(time) = run_time(r) {
        out.push(' ');
        out.push_str(&time);
    }
    for l in &r.ran {
        out.push_str("\n\n");
        out.push_str(&line_head(l));
        out.push('\n');
        out.push_str(&pretty(&l.result));
    }
    if let Some(e) = &r.error {
        out.push_str("\n\n");
        out.push_str(e);
    }
    out
}

/// The Script pane's last run in a window of its own (Details…), as View Details in ArcGIS Pro's
/// Geoprocessing History: each line's whole result laid out to read, to copy one or all, where
/// the pane cuts each to a line.
pub fn script_details(app: &mut RustGisApp, ctx: &egui::Context) {
    // Shown with the Script pane hidden too: another project's run isn't this one's.
    start_over_in_another_project(app);
    if !app.workflow.script_details {
        return;
    }
    let Some(r) = app.workflow.script_last.as_mut() else {
        app.workflow.script_details = false;
        return;
    };
    let mut open = true;
    egui::Window::new(tl!("Script Results"))
        .id(egui::Id::unique("script_details"))
        .open(&mut open)
        .resizable(true)
        .default_size(vec2(560.0, 420.0))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(run_line(r)).strong());
                if let Some(time) = run_time(r) {
                    ui.label(egui::RichText::new(time).weak());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(tl!("Copy All")).clicked() {
                        ui.ctx().copy_text(run_text(r));
                    }
                });
            });
            ui.separator();
            let n = r.n;
            let row = ui.text_style_height(&egui::TextStyle::Monospace);
            egui::ScrollArea::vertical().id_salt("script_details_scroll").auto_shrink([false, false]).show(ui, |ui| {
                for (i, l) in r.ran.iter_mut().enumerate() {
                    // Folded, one line each, a click opening one; a run of its own each time, so
                    // what was opened in the last one folds again.
                    egui::CollapsingHeader::new(egui::RichText::new(line_head(l)).monospace())
                        .id_salt(("script_details_line", n, i))
                        .default_open(false)
                        .show(ui, |ui| {
                            if l.text.is_empty() {
                                l.text = rows(&pretty(&l.result));
                            }
                            // The result as it is, not its rows: a long line isn't split.
                            if ui.small_button(tl!("Copy")).clicked() {
                                ui.ctx().copy_text(pretty(&l.result));
                            }
                            // Only the rows in view are laid out, each short, however long the
                            // result: in a scroll of its own, at most SCRIPT_DETAILS_ROWS rows tall.
                            egui::ScrollArea::both()
                                .id_salt(("script_details_result", n, i))
                                .max_height(row * SCRIPT_DETAILS_ROWS)
                                .auto_shrink([false, true])
                                .show_rows(ui, row, l.text.len(), |ui, rows| {
                                    for text in l.text.get(rows).unwrap_or_default() {
                                        ui.add(egui::Label::new(egui::RichText::new(text).monospace()).extend());
                                    }
                                });
                        });
                }
                if let Some(e) = &r.error {
                    crate::diagnosticlog::error_line(ui, e, |text| text.monospace().color(SCRIPT_ERROR));
                } else if r.ran.is_empty() {
                    // A script of comments or blank lines only.
                    ui.label(egui::RichText::new(tl!("Nothing ran: the script has no commands.")).weak());
                }
            });
        });
    if !open {
        app.workflow.script_details = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;

    /// A workflow that fails while the pane shows another section is said once: a failure its
    /// command already said as it landed gets no second notice, and one nothing said gets one.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_workflow_failing_under_another_section_is_said_once() {
        let said = "[error.memory-budget-exceeded] the zones hold too many cells";
        let unsaid = "the run was dropped";
        let mut app = RustGisApp::with_sample();
        app.workflow.section = "trend";
        let mark = app.session.notice_mark();
        app.session.notify(said, true);
        show_job(&mut app, "zonalStats", Err(said.to_string()), mark);
        show_job(&mut app, "zonalStats", Err(unsaid.to_string()), mark);
        let errors: Vec<_> = app.session.notices_since(mark).iter().filter(|n| n.error).map(|n| n.text.as_str()).collect();
        assert_eq!(errors, [said, unsaid]);
        assert!(app.workflow.error.is_none(), "not in the other section");
    }

    /// #4714: the control points table gives a row of four numbers and its switch; a row whose cell isn't
    /// a number (a blank one too, switched off or not) is named by its point and its column.
    #[test]
    fn georef_points_reads_the_table_and_names_the_cell_that_isnt_a_number() {
        let row = |on: bool, c: [&str; 4]| (on, c.map(String::from));
        assert_eq!(
            georef_points(&[row(true, ["1", "2", "3", "4"]), row(false, [" 5 ", "6", "7", "8.5"])]),
            Ok(vec![json!([1.0, 2.0, 3.0, 4.0, true]), json!([5.0, 6.0, 7.0, 8.5, false])])
        );
        assert_eq!(georef_points(&[row(true, ["1", "2", "3", "4"]), row(true, ["1", "2", "", "4"])]), Err((2, 2)));
        assert_eq!(georef_points(&[row(true, ["1", "2", "3", "x"])]), Err((1, 3)));
        assert_eq!(georef_points(&[row(true, ["nan", "2", "3", "4"])]), Err((1, 0)));
        assert_eq!(georef_points(&[row(true, ["1", "inf", "3", "4"])]), Err((1, 1)));
        assert_eq!(georef_points(&[]), Ok(Vec::new()));
    }

    /// #4714: a fit or a warp that lands after the pane has had a newer attempt (a refused one, which starts
    /// nothing, too) leaves that attempt's error and result as they are; the latest attempt's answer is shown.
    #[test]
    fn an_older_georeference_answer_does_not_replace_a_newer_attempts_error() {
        let mut app = RustGisApp::with_sample();
        app.workflow.section = "georeference";
        // Attempt 1 is still being made when attempt 2 is refused for a cell that isn't a number.
        app.workflow.georef_request = 2;
        app.workflow.error = Some("Point 1: Lon isn't a number".into());
        georef_ran(&mut app, 1, crate::Landed::Ran(Ok(json!({"transform": "affine"}))));
        assert_eq!(app.workflow.error.as_deref(), Some("Point 1: Lon isn't a number"), "the newer error stays");
        assert!(app.workflow.result.is_none(), "the older answer isn't shown");
        // The latest attempt's answer is shown as before.
        georef_ran(&mut app, 2, crate::Landed::Ran(Ok(json!({"transform": "affine"}))));
        assert!(app.workflow.error.is_none());
        assert_eq!(app.workflow.result.as_ref().unwrap()["transform"], "affine");
    }

    fn two_rasters(app: &mut RustGisApp) -> (u32, u32) {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let mut add = |name: &str| {
            let r = Raster::new(name, 2, 2, vec![vec![0.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
            app.session.map_mut().add_raster(name, rustgis_engine::map::RasterLayer::from_path(r, "x.tif"))
        };
        (add("scan A"), add("scan B"))
    }

    /// The (map, layer) instance pair of layer `id`: what the pane records.
    fn key_of(app: &RustGisApp, id: u32) -> (u64, u64) {
        let map = app.session.map();
        (map.instance_id(), map.layer(id).unwrap().instance_id())
    }

    /// Points typed in the table, for the layer the section is on, as the pane claims them.
    fn type_points(app: &mut RustGisApp) {
        app.workflow.georef.push((true, ["1".into(), "2".into(), "3".into(), "4".into()]));
        georef_claim(app);
    }

    /// The question's dialog alone, with the fonts its title needs installed on the first frame.
    fn question(app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut fonts = false;
        egui_kittest::Harness::builder().with_size(vec2(900.0, 800.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                confirm_georeference(app, ui.ctx());
            },
            app,
        )
    }

    /// #5301: the workspace's system: a code is read as it's typed, WKT once the box is left, as each one read takes a place in
    /// the run's table of typed systems.
    #[test]
    fn a_workspaces_wkt_is_read_when_its_box_is_left() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable as _;
        use rustgis_engine::data::raster::Crs;
        let mut app = RustGisApp::with_sample();
        app.workflow.section = "ortho";
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(900.0, 800.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                workflows(app, ui, &Tokens::light());
            },
            app,
        );
        h.run();
        let wkt = r#"PROJCS["Workspace",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",11.53],PARAMETER["scale_factor",0.9996],PARAMETER["false_easting",530153],PARAMETER["false_northing",0],UNIT["metre",1]]"#;
        let system = |h: &egui_kittest::Harness<'_, RustGisApp>| h.state().workflow.workspace_system;
        h.get_by_role_and_label(Role::TextInput, "Coordinate system").focus();
        h.run();
        h.get_by_role_and_label(Role::TextInput, "Coordinate system").type_text(wkt);
        h.run();
        assert_eq!((h.state().workflow.workspace_crs.as_str(), system(&h)), (wkt, None), "not read while the box has the focus");
        h.get_by_role_and_label(Role::TextInput, "Cell size").focus();
        h.run();
        assert!(matches!(system(&h), Some(Crs::Custom(_))), "{:?}", system(&h));
        h.state_mut().workflow.workspace_crs.clear();
        h.get_by_role_and_label(Role::TextInput, "Coordinate system").focus();
        h.run();
        h.get_by_role_and_label(Role::TextInput, "Coordinate system").type_text("EPSG:32616");
        h.run();
        assert_eq!(system(&h), Some(Crs::Epsg(32616)), "a code as it's typed");
    }

    /// #5147: Georeference… on a raster opens the section on it; a feature layer, an unknown or a missing one is refused
    /// and opens nothing.
    #[test]
    fn georeference_opens_the_section_on_a_raster_layer_only() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        let cities = app.session.map().layer_by_name("Cities").unwrap().id;
        // Without a layer the active one is taken, as `ui.pane.labeling` does: here a feature layer.
        app.session.run("layer.select", &json!({"layer": cities})).unwrap();
        for p in [json!({"layer": cities}), json!({"layer": 99_999}), json!({}), json!({"layer": null}), json!({"layer": {}})] {
            assert!(app.run_ui("ui.georeference", &p).is_err(), "{p}");
            assert_ne!(app.workflow.section, "georeference", "{p}");
        }
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        assert_eq!((app.workflow.section, app.workflow.layer.as_str()), ("georeference", "scan A"));
        assert!(app.workflow.georef_replace.is_none());
    }

    /// #5324: the table's rows are marks on the map while the Georeference section shows, and nowhere else.
    #[test]
    fn the_rows_are_marked_on_the_map_only_while_the_georeference_section_shows() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        type_points(&mut app);
        app.workflow.georef.push((true, ["0.5", "0.5", "5", "6"].map(String::from)));
        assert_eq!(georef_marks(&app).iter().map(|m| m.number).collect::<Vec<_>>(), [1, 2]);
        app.workflow.section = "similar";
        assert!(georef_marks(&app).is_empty());
    }

    /// #5324: a grid stored from 0 to 360° is drawn west of Greenwich past 180°, so an image point clicked there is
    /// marked where it was clicked, not a turn away.
    #[test]
    fn an_image_point_on_a_grid_past_180_degrees_is_marked_where_it_was_clicked() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut app = RustGisApp::with_sample();
        let gt = GeoTransform { origin_x: 0.0, origin_y: 90.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("globe", 360, 180, vec![vec![0.0; 360 * 180]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let id = app.session.map_mut().add_raster("globe", rustgis_engine::map::RasterLayer::from_path(r, "x.tif"));
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        // Column 300 is 300° east, which is 60° west.
        app.workflow.georef.push((true, ["300.5", "90.5", "1", "2"].map(String::from)));
        let at = georef_marks(&app)[0].image.expect("the point is on the image");
        assert!((at.x + 59.5).abs() < 1e-9, "{at:?}");
    }

    /// A fitted scan holds the warp's pixels: its image points are not drawn from them, and a click on them is taken
    /// back through the fit (a layer that holds no fit the engine can use is refused with a reason), so only the map
    /// points show.
    #[test]
    fn a_fitted_scan_is_not_marked_on_its_warped_pixels_and_its_click_needs_a_fit() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        type_points(&mut app);
        assert_eq!(georef_marks(&app).iter().filter(|m| m.image.is_some()).count(), 1);
        let layer = app.session.map_mut().layer_mut(a).unwrap();
        layer.raster.as_mut().unwrap().georef = Some(json!({"transform": "affine"}));
        assert_eq!(georef_marks(&app).iter().filter(|m| m.image.is_some()).count(), 0);
        assert!(georef_marks(&app)[0].map.is_some(), "the map points stay");
        app.workflow.pick = Some(Pick { purpose: GCP_PURPOSE, needed: 2, points: vec![rustgis_engine::geom::Coord::new(0.25, 0.75)] });
        georef_pick(&mut app);
        assert!(app.workflow.georef_image.is_none(), "no image point is taken from the warped pixels");
        assert!(app.workflow.error.as_deref().is_some_and(|e| e.contains("doesn't say the size")), "{:?}", app.workflow.error);
    }

    /// A 40 × 20 scan from a file, fitted in its own layer (`keepSource`) with its corners a hundredth of a degree a pixel
    /// apart from (10, 50): the app, the layer's id and the folder to remove at the end.
    fn fitted_plate(tag: &str) -> (RustGisApp, u32, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("rustgis-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let png = dir.join("plate.png");
        image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(40, 20, |x, y| image::Rgb([x as u8, y as u8, 9])))
            .save_with_format(&png, image::ImageFormat::Png)
            .unwrap();
        let mut app = RustGisApp::with_sample();
        let id = app.session.run("layer.addData", &json!({"path": png.display().to_string()})).unwrap()["layer"].as_u64().unwrap() as u32;
        // Points in degrees: a pixel is a hundredth of a degree wide and tall.
        let corner = |c: f64, r: f64| json!([c, r, 10.0 + 0.01 * c, 50.0 - 0.01 * r]);
        let points = json!([corner(0.0, 0.0), corner(40.0, 0.0), corner(0.0, 20.0), corner(40.0, 20.0)]);
        let name = app.session.map().layer(id).unwrap().name.clone();
        app.session
            .run("raster.georeference", &json!({"layer": name, "transform": "affine", "points": points, "keepSource": true}))
            .unwrap();
        (app, id, dir)
    }

    /// One frame of the pane's automatic fit at the time `t`, as the section draws it.
    fn autofit_at(app: &mut RustGisApp, t: f64) {
        let ctx = egui::Context::default();
        let raw = egui::RawInput { time: Some(t), ..Default::default() };
        let mut out = ctx.run_ui(raw, |ui| georef_autofit(app, ui));
        out.textures_delta.clear();
    }

    /// The automatic fit as if it had been made of the pane's inputs now, with `fit` as its answer.
    fn held_fit(app: &mut RustGisApp, fit: Value) {
        app.workflow.georef_auto = Some(GeorefAuto { inputs: GeorefFitInputs::of(app), answer: Some(Ok(fit)), stopped: false });
    }

    fn four_points(app: &mut RustGisApp) {
        let row = |c: &str, r: &str, x: &str, y: &str| (true, [c.to_string(), r.to_string(), x.to_string(), y.to_string()]);
        app.workflow.georef = vec![
            row("0", "0", "10.0", "50.0"),
            row("40", "0", "10.4", "50.0"),
            row("0", "20", "10.0", "49.8"),
            row("40", "20", "10.4", "49.8"),
        ];
        app.workflow.transform = "Affine".into();
    }

    /// #6267: the points are fitted by themselves once they have been still for the settle time; a cell edited meanwhile
    /// starts the wait again, so typing makes one fit.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_points_are_fitted_once_they_have_been_still() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        four_points(&mut app);
        autofit_at(&mut app, 10.0);
        autofit_at(&mut app, 10.2);
        assert!(app.workflow.georef_auto.is_none(), "0.2 s is not still");
        app.workflow.georef[0].1[2] = "10.01".into();
        autofit_at(&mut app, 10.3);
        autofit_at(&mut app, 10.6);
        assert!(app.workflow.georef_auto.is_none(), "the edit at 10.3 starts the wait again: 0.3 s");
        assert_eq!(app.reads.georef_fits_live(), 0);
        autofit_at(&mut app, 10.8);
        assert_eq!(app.reads.georef_fits_live(), 1, "one fit, asked once");
        assert!(app.workflow.georef_auto.as_ref().is_some_and(|a| a.answer.is_none()), "under way");
        autofit_at(&mut app, 11.5);
        assert_eq!(app.workflow.georef_auto_request, 1, "the same points are not fitted again");
    }

    /// #6267: no fit is asked, and no job is made, of what can't be fitted; the pane says why unless there is nothing to say.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn what_cannot_be_fitted_asks_for_no_fit() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let settled = |app: &mut RustGisApp, t: f64| {
            app.workflow.georef_auto = None;
            app.workflow.georef_seen = None;
            autofit_at(app, t);
            autofit_at(app, t + 1.0);
            app.workflow.georef_auto.as_ref().and_then(|a| a.answer.clone())
        };
        four_points(&mut app);
        app.workflow.georef[1].1[0] = "forty".into();
        let said = settled(&mut app, 10.0);
        assert!(said.is_some_and(|a| a.is_err_and(|why| why.starts_with("Point 2"))), "a cell that isn't a number");
        four_points(&mut app);
        for row in app.workflow.georef.iter_mut().skip(1) {
            row.0 = false;
        }
        assert!(settled(&mut app, 20.0).is_some_and(|a| a.is_err_and(|why| !why.is_empty())), "one point switched on");
        four_points(&mut app);
        app.workflow.transform = "Shift and scale only".into();
        assert_eq!(settled(&mut app, 30.0), Some(Err(String::new())), "Shift and scale fits nothing, and says nothing");
        app.workflow.georef.clear();
        app.workflow.transform = "Affine".into();
        assert_eq!(settled(&mut app, 40.0), Some(Err(String::new())), "no points, nothing to say");
        assert_eq!(app.reads.georef_fits_live(), 0, "no fit was asked of any of them");
    }

    /// #6267: a spline of more points than its leave-one-out is made for is left to Compare All and Apply: no fit is asked by itself.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_big_spline_asks_for_no_fit_by_itself() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let most = rustgis_engine::analysis::georef::MAX_SPLINE_LEAVE_ONE_OUT;
        app.workflow.georef = (0..=most)
            .map(|i| (true, [i.to_string(), (i * 7 % 13).to_string(), format!("{}", 10.0 + i as f64 * 0.01), "50.0".into()]))
            .collect();
        app.workflow.transform = "Thin Plate Spline".into();
        autofit_at(&mut app, 10.0);
        autofit_at(&mut app, 11.0);
        let said = app.workflow.georef_auto.as_ref().and_then(|a| a.answer.clone());
        assert!(said.is_some_and(|a| a.is_err_and(|why| why.contains("250"))), "it says why");
        assert_eq!(app.reads.georef_fits_live(), 0, "and no fit was asked");
        app.workflow.georef.truncate(most);
        autofit_at(&mut app, 12.0);
        autofit_at(&mut app, 13.0);
        assert_eq!(app.reads.georef_fits_live(), 1, "250 points are fitted by itself");
    }

    /// #6267: an edit cancels the fit under way at once, not after the settle, and an edit undone within the settle is fitted again.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_edit_cancels_the_fit_under_way_at_once() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        four_points(&mut app);
        autofit_at(&mut app, 10.0);
        autofit_at(&mut app, 11.0);
        assert_eq!(app.reads.georef_fits_live(), 1);
        let was = app.workflow.georef[0].1[2].clone();
        app.workflow.georef[0].1[2] = "10.01".into();
        autofit_at(&mut app, 11.1);
        assert_eq!(app.reads.georef_fits_live(), 0, "the edit cancels the older fit before the settle");
        assert!(app.workflow.georef_auto.is_none());
        app.workflow.georef[0].1[2] = was;
        autofit_at(&mut app, 11.2);
        autofit_at(&mut app, 11.7);
        assert_eq!(app.workflow.georef_auto_request, 2, "the points as they were are fitted again");
        assert_eq!(app.reads.georef_fits_live(), 1);
    }

    /// #6267: a fit left running by `forget_georef_answer` (a change of the points' system, say) is cancelled on the pane's next frame.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_edit_cancels_a_fit_the_pane_forgot() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        four_points(&mut app);
        autofit_at(&mut app, 10.0);
        autofit_at(&mut app, 11.0);
        assert_eq!(app.reads.georef_fits_live(), 1);
        forget_georef_answer(&mut app.workflow);
        app.workflow.georef[0].1[2] = "10.01".into();
        autofit_at(&mut app, 11.1);
        assert_eq!(app.reads.georef_fits_live(), 0, "the orphaned fit is cancelled at the edit");
    }

    /// #6267: a worker that can't start leaves the fit stopped, with a hint that doesn't tell the user to retry a command.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_worker_that_cannot_start_stops_the_fit_without_a_retry_hint() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        app.reads.fail_spawn = true;
        four_points(&mut app);
        autofit_at(&mut app, 10.0);
        autofit_at(&mut app, 11.0);
        let said = app.workflow.georef_auto.as_ref().and_then(|a| a.answer.clone()).and_then(Result::err).unwrap_or_default();
        assert!(said.contains("worker could not start") && said.contains("change a point"), "{said}");
        assert!(!said.contains("Retry the command"), "the pane's fit is no command to retry: {said}");
        assert!(app.workflow.georef_auto.as_ref().is_some_and(|a| a.stopped));
        let request = app.workflow.georef_auto_request;
        autofit_at(&mut app, 12.0);
        autofit_at(&mut app, 13.0);
        assert_eq!(app.workflow.georef_auto_request, request, "no fit is asked again at every frame");
    }

    /// #6267: a transformation that needs more points than are switched on is not asked of the engine, which would refuse it
    /// (and say so) at every pause in the typing.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_transformation_with_too_few_points_asks_for_no_fit() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        four_points(&mut app);
        app.workflow.georef.truncate(3);
        app.workflow.transform = "Projective".into();
        autofit_at(&mut app, 10.0);
        autofit_at(&mut app, 11.0);
        let said = app.workflow.georef_auto.as_ref().and_then(|a| a.answer.clone());
        assert!(said.is_some_and(|a| a.is_err_and(|why| why.contains('4'))), "it says how many points it needs");
        assert_eq!(app.reads.georef_fits_live(), 0, "no fit was asked");
        assert!(app.session.notices.iter().all(|n| !n.error), "and no failure was said");
    }

    /// #6267: points the engine can't fit (on a line) are said under the buttons, not as a failure toast at every pause.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_refusal_of_the_engine_is_said_in_the_pane_and_not_as_a_toast() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = false;
        let row = |c: &str, x: &str| (true, [c.to_string(), "0".to_string(), x.to_string(), "50.0".to_string()]);
        app.workflow.georef = vec![row("0", "10.0"), row("10", "10.1"), row("20", "10.2"), row("30", "10.3")];
        app.workflow.transform = "Affine".into();
        autofit_at(&mut app, 10.0);
        autofit_at(&mut app, 11.0);
        let said = app.workflow.georef_auto.as_ref().and_then(|a| a.answer.clone());
        assert!(said.is_some_and(|a| a.is_err_and(|why| !why.is_empty())), "the refusal is kept for the pane");
        assert!(app.session.notices.iter().all(|n| !n.error), "and no failure was said");
    }

    /// #6267: Shift and scale only over points already in WGS 84 is an ordinary change of transformation: a stopped fit stays stopped.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn shift_and_scale_over_degree_points_keeps_a_stopped_fit() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        four_points(&mut app);
        app.workflow.georef_table_crs = Some(Crs::LonLat);
        autofit_at(&mut app, 10.0);
        autofit_at(&mut app, 11.0);
        let request = app.workflow.georef_auto_request;
        georef_fit_ran(&mut app, request, crate::Landed::NotRun("Control Point Fit was cancelled".into()));
        georef_transform_changed_to(&mut app, "Shift and scale only");
        georef_transform_changed_to(&mut app, "Affine");
        autofit_at(&mut app, 12.0);
        autofit_at(&mut app, 13.0);
        assert!(app.workflow.georef_auto.as_ref().is_some_and(|a| a.stopped && a.holds(&app)), "still stopped");
        assert_eq!(app.workflow.georef_auto_request, request, "no new fit: no point changed");
    }

    /// The whole dock as a frame draws it: the Georeference section, when `section` says so, then the dock under it, as `panes::show`
    /// and `table::show` come one after the other.
    fn dock_window(app: RustGisApp, section: std::rc::Rc<std::cell::Cell<bool>>) -> egui_kittest::Harness<'static, RustGisApp> {
        dock_window_of(app, section, vec2(1000.0, 800.0))
    }

    fn dock_window_of(
        app: RustGisApp,
        section: std::rc::Rc<std::cell::Cell<bool>>,
        size: egui::Vec2,
    ) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut fonts = false;
        egui_kittest::Harness::builder().with_size(size).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                if section.get() {
                    workflows(app, ui, &Tokens::light());
                }
                crate::table::show(app, ui);
            },
            app,
        )
    }

    fn dock_app() -> RustGisApp {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        four_points(&mut app);
        app
    }

    /// #6340: the control points are in the dock only in the frames in which the Georeference section is drawn.
    #[test]
    fn the_points_are_in_the_dock_only_while_the_section_is_drawn() {
        use egui_kittest::kittest::Queryable as _;
        let drawn = std::rc::Rc::new(std::cell::Cell::new(true));
        let mut h = dock_window(dock_app(), drawn.clone());
        h.run_steps(3);
        assert!(h.query_by_label("Use point 1").is_some(), "the points are in the dock");
        assert!(h.state().table.points_seen);
        h.state_mut().workflow.georef_hover_row = Some(1);
        drawn.set(false);
        h.run_steps(3);
        assert!(h.query_by_label("Use point 1").is_none(), "the section is gone, and the points with it");
        assert!(!h.state().table.points_seen);
        assert_eq!(h.state().workflow.georef_hover_row, None, "no mark keeps the emphasis of a row nobody hovers");
    }

    /// #6340: an empty table of points takes no room from the map: the dock appears with the first point and goes with the last.
    #[test]
    fn the_dock_appears_with_the_first_point_and_goes_with_the_last() {
        use egui_kittest::kittest::Queryable as _;
        let mut app = dock_app();
        app.workflow.georef.clear();
        let mut h = dock_window(app, std::rc::Rc::new(std::cell::Cell::new(true)));
        h.run_steps(3);
        assert!(!h.state().table.points_seen, "no points, no dock");
        assert!(h.query_by_label("Add Row").is_some(), "the buttons that give the points are in the section");
        h.get_by_label("Add Row").click();
        h.run_steps(3);
        assert!(h.state().table.points_seen, "the first point brings the dock");
        assert!(h.query_by_label("Use point 1").is_some());
        h.state_mut().workflow.georef.clear();
        h.run_steps(3);
        assert!(!h.state().table.points_seen, "the last point takes it away");
        assert!(h.query_by_label("Use point 1").is_none());
    }

    /// #6340: the table under the map can be hidden and shown again with a button, points or not.
    #[test]
    fn the_table_under_the_map_is_hidden_and_shown_by_a_button() {
        use egui_kittest::kittest::Queryable as _;
        let mut h = dock_window(dock_app(), std::rc::Rc::new(std::cell::Cell::new(true)));
        h.run_steps(3);
        assert!(h.state().table.points_seen);
        h.get_by_label("Hide Table").click();
        h.run_steps(3);
        assert!(!h.state().table.points_seen, "hidden: no dock, and the points are still there");
        assert_eq!(h.state().workflow.georef.len(), 4);
        h.get_by_label("Show Table").click();
        h.run_steps(3);
        assert!(h.state().table.points_seen, "shown again");
        // Hidden, and then emptied (another layer, every point removed): the first point of the next ones brings the table back.
        h.get_by_label("Hide Table").click();
        h.run_steps(3);
        h.state_mut().workflow.georef.clear();
        h.run_steps(3);
        h.state_mut().workflow.georef.push((true, Default::default()));
        h.run_steps(3);
        assert!(h.state().table.points_seen, "a hidden table doesn't outlive its points");
    }

    /// #6340: the attribute table keeps its tab, and comes back when the points leave; opening a table brings it in front.
    #[test]
    fn the_attribute_table_keeps_a_tab_and_comes_back() {
        use egui_kittest::kittest::Queryable as _;
        let mut app = dock_app();
        app.run("table.open", json!({"layer": "Cities"})).unwrap();
        let open = app.session.table_layer;
        assert!(open.is_some());
        let drawn = std::rc::Rc::new(std::cell::Cell::new(true));
        let mut h = dock_window(app, drawn.clone());
        h.run_steps(3);
        assert!(h.query_by_label("Use point 1").is_some(), "the points arrive in front");
        assert!(h.query_by_label("Attribute table").is_some(), "the table is a tab away");
        h.get_by_label("Attribute table").click();
        h.run_steps(3);
        assert_eq!(h.state().table.dock_front, crate::table::DockFront::Table);
        // A row that was under the pointer as the table came in front: its mark goes back to rest at the next frame.
        h.state_mut().workflow.georef_hover_row = Some(1);
        h.run_steps(2);
        assert_eq!(h.state().workflow.georef_hover_row, None, "no mark keeps the emphasis of a row the table in front has hidden");
        assert!(h.query_by_label("Use point 1").is_none(), "the table is in front");
        drawn.set(false);
        h.run_steps(3);
        assert_eq!(h.state().session.table_layer, open, "the table was never closed");
        assert!(h.query_by_label("Control points").is_none(), "no tab without the points");
        drawn.set(true);
        h.run_steps(3);
        assert_eq!(h.state().table.dock_front, crate::table::DockFront::Points, "the points come in front as they arrive again");
        h.state_mut().run("table.open", json!({"layer": "Cities"})).unwrap();
        h.run_steps(3);
        assert_eq!(h.state().table.dock_front, crate::table::DockFront::Table, "opening a table brings it in front");
        assert!(h.query_by_label("Use point 1").is_none());
    }

    /// #6340: another table shown while the points are in the dock comes in front, however it was opened (a click in the Contents pane
    /// sets it directly, with no command).
    #[test]
    fn a_table_shown_by_a_click_comes_in_front_of_the_points() {
        let mut app = dock_app();
        app.run("table.open", json!({"layer": "Cities"})).unwrap();
        let mut h = dock_window(app, std::rc::Rc::new(std::cell::Cell::new(true)));
        h.run_steps(3);
        assert_eq!(h.state().table.dock_front, crate::table::DockFront::Points);
        let rivers = h.state().session.map().layer_by_name("Rivers").unwrap().id;
        h.state_mut().session.table_layer = Some(rivers);
        h.run_steps(3);
        assert_eq!(h.state().table.dock_front, crate::table::DockFront::Table, "the table that was asked for is the one in front");
    }

    /// #6340: a table in a window of its own stays there, and the dock shows the points alone.
    #[test]
    fn a_table_in_its_own_window_leaves_the_dock_to_the_points() {
        use egui_kittest::kittest::Queryable as _;
        let mut app = dock_app();
        app.run("table.open", json!({"layer": "Cities"})).unwrap();
        app.table.window.out = true;
        let mut h = dock_window(app, std::rc::Rc::new(std::cell::Cell::new(true)));
        h.run_steps(3);
        assert!(h.query_by_label("Use point 1").is_some(), "the points are in the dock");
        assert!(h.query_by_label("Attribute table").is_none(), "no tab: the table is out in its window");
        assert!(h.state().table.window.out);
    }

    /// #6340 (#6333): in a dock only 360 points wide the row buttons are in view, with the coordinates taking what is left, in English
    /// and in German (whose Edit is longer than the column the table once gave it).
    #[test]
    fn the_row_buttons_are_in_view_in_a_narrow_dock_in_english_and_german() {
        use egui_kittest::kittest::Queryable as _;
        for code in ["en", "de"] {
            let mut app = dock_app();
            app.run("ui.language", json!({"code": code})).unwrap();
            let mut h = dock_window_of(app, std::rc::Rc::new(std::cell::Cell::new(true)), vec2(360.0, 800.0));
            h.run_steps(4);
            let frame = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(360.0, 800.0));
            for name in [crate::i18n::fmt("Remove point {n}", &[("n", "1")]), crate::i18n::fmt("Edit point {n}", &[("n", "1")])] {
                let button = h.get_by_label(&name);
                assert!(frame.contains_rect(button.rect()), "{code}: {name} is in view: {:?}", button.rect());
            }
        }
        crate::i18n::set_current(crate::i18n::Lang::EN);
    }

    /// #6267: choosing a transformation after Compare All keeps its table (it is of the points), while editing a point drops it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn compare_alls_table_survives_choosing_a_transformation_but_not_an_edit() {
        let mut app = RustGisApp::with_sample();
        four_points(&mut app);
        app.workflow.section = "georeference";
        autofit_at(&mut app, 10.0);
        app.workflow.result = Some(json!({"transforms": [{"transform": "affine", "rmse": 1.0}]}));
        app.workflow.transform = "Similarity".into();
        autofit_at(&mut app, 10.1);
        assert!(app.workflow.result.is_some(), "a table of the points stays when only the transformation changes");
        app.workflow.georef[0].1[2] = "10.01".into();
        autofit_at(&mut app, 10.2);
        assert!(app.workflow.result.is_none(), "and goes when a point changes");
    }

    /// #6267: the map's body is read live: on a body the points can't be placed on no fit is asked and the fit made on the Earth isn't
    /// shown, and back on the Earth the fit of the same points shows again (made if it never was).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_fit_follows_the_maps_body_both_ways() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = false;
        four_points(&mut app);
        app.workflow.georef_table_crs = Some(Crs::Epsg(32613));
        app.session.map_mut().body = "mars".into();
        assert!(georef_entry_error(&app).is_some());
        autofit_at(&mut app, 10.0);
        autofit_at(&mut app, 11.0);
        assert!(app.workflow.georef_auto.is_none(), "nothing is fitted, or kept as a refusal, on another body");
        app.session.map_mut().body = "earth".into();
        autofit_at(&mut app, 12.0);
        autofit_at(&mut app, 13.0);
        assert!(georef_residuals(&app).is_some(), "back on the Earth the points are fitted");
        app.session.map_mut().body = "mars".into();
        autofit_at(&mut app, 14.0);
        assert!(georef_residuals(&app).is_none(), "the fit of the Earth isn't shown beside a refusal of the points");
    }

    /// #6267: a stopped fit waits for a point (or the layer or the points' system), not for another transformation.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_stopped_fit_waits_for_a_point_and_not_for_the_transformation() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        four_points(&mut app);
        autofit_at(&mut app, 10.0);
        autofit_at(&mut app, 11.0);
        let request = app.workflow.georef_auto_request;
        georef_fit_ran(&mut app, request, crate::Landed::NotRun("Control Point Fit was cancelled".into()));
        app.workflow.transform = "Similarity".into();
        autofit_at(&mut app, 12.0);
        autofit_at(&mut app, 13.0);
        assert_eq!(app.workflow.georef_auto_request, request, "another transformation asks for no new fit");
        assert!(app.workflow.georef_auto.as_ref().is_some_and(|a| a.holds(&app)), "and the hint stays");
        let layer = std::mem::replace(&mut app.workflow.layer, "another layer".into());
        assert!(app.workflow.georef_auto.as_ref().is_some_and(|a| !a.holds(&app)), "another layer is not what it was stopped for");
        app.workflow.layer = layer;
        app.workflow.georef[0].1[2] = "10.01".into();
        autofit_at(&mut app, 14.0);
        autofit_at(&mut app, 15.0);
        assert_eq!(app.workflow.georef_auto_request, request + 1, "a point asks for it again");
    }

    /// #6267: beside Compare All's table (of every transformation) the chosen one's fit shows; an Apply's answer is that same fit.
    #[test]
    fn the_automatic_fit_shows_beside_compare_alls_table() {
        use egui_kittest::kittest::Queryable as _;
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        four_points(&mut app);
        let one = json!({"pixels": [0.5, 0.5], "map": [0.1, 0.1]});
        held_fit(&mut app, json!({"transform": "affine", "rmse": [1.0, 0.1], "residuals": [one, one, one, one]}));
        app.workflow.result = Some(json!({"transforms": [], "recommended": "affine"}));
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(500.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                workflows(app, ui, &Tokens::light());
            },
            app,
        );
        h.input_mut().time = Some(100.0);
        h.run();
        let shown = |h: &egui_kittest::Harness<'_, RustGisApp>| h.query_all_by_label_contains("affine: RMSE").count();
        assert_eq!(shown(&h), 1, "the chosen transformation's fit shows above Compare All's table");
        h.state_mut().workflow.result = Some(json!({"transform": "affine", "residuals": [one, one, one, one]}));
        h.run();
        assert_eq!(shown(&h), 1, "an Apply's answer is that fit: shown once, by the answer, not again by the automatic fit");
    }

    /// #6267: an Apply or Compare All that lands after the points were edited leaves no RMSE of the old points beside the new.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_answer_landing_after_an_edit_is_not_shown() {
        let mut app = RustGisApp::with_sample();
        four_points(&mut app);
        app.workflow.section = "georeference";
        app.workflow.georef_asked = Some(GeorefFitInputs::of(&app));
        app.workflow.georef[0].1[2] = "10.01".into();
        let request = app.workflow.georef_request;
        georef_ran(&mut app, request, crate::Landed::Ran(Ok(json!({"residuals": [], "rmse": 1.0}))));
        assert!(app.workflow.result.is_none(), "an answer of the old points is dropped");
        app.workflow.georef_asked = Some(GeorefFitInputs::of(&app));
        georef_ran(&mut app, request, crate::Landed::Ran(Ok(json!({"residuals": [], "rmse": 1.0}))));
        assert!(app.workflow.result.is_some(), "one of these points is kept");
    }

    /// #6267: a newer fit takes the place of an older one, and an Apply asked between doesn't drop the fit that is under way.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_newer_fit_replaces_an_older_one_and_an_apply_does_not_drop_it() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        four_points(&mut app);
        autofit_at(&mut app, 10.0);
        autofit_at(&mut app, 11.0);
        assert_eq!(app.workflow.georef_auto_request, 1);
        app.workflow.georef[3].1[3] = "49.79".into();
        autofit_at(&mut app, 12.0);
        autofit_at(&mut app, 13.0);
        assert_eq!(app.workflow.georef_auto_request, 2, "the edit asked a newer fit");
        assert_eq!(app.reads.georef_fits_live(), 1, "the older fit is cancelled, only the newer is to be made");
        // An Apply (or Fit To Map View) is numbered by its own counter.
        app.workflow.georef_request = app.workflow.georef_request.wrapping_add(1);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while crate::readjob::land(&mut app) {
            assert!(std::time::Instant::now() < end, "the fit never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: await the fit worker's real frame delivery
        }
        // The older fit's points fit exactly; the newer's last point is off: its answer is the one held.
        let worst = georef_residuals(&app)
            .and_then(|r| r.iter().filter_map(|r| r["pixels"][1].as_f64()).map(f64::abs).max_by(f64::total_cmp))
            .unwrap_or_default();
        assert!(worst > 1e-3, "the newer fit's residuals, for the points it was made of: {worst}");
        assert!(
            app.session.notices.iter().all(|n| !n.text.contains("cancelled")),
            "a fit taken over says nothing: {:?}",
            app.session.notices
        );
    }

    /// A dock of `width` points holding the table of the four points, with the fit `fit` held for them.
    fn error_dock(width: f32, off: &[usize], fit: Value) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        four_points(&mut app);
        for i in off {
            app.workflow.georef[*i].0 = false;
        }
        held_fit(&mut app, fit);
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(width, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                workflows(app, ui, &Tokens::light());
                crate::table::show(app, ui);
            },
            app,
        );
        h.run();
        h
    }

    fn off_by(x: f64, y: f64, without: Value) -> Value {
        json!({"pixels": [x, y], "map": [0.0, 0.0], "leaveOneOut": without})
    }

    /// #6381: each point's offsets, error, and error without it are in its row; a point left out has none and an unknown one a dash.
    #[test]
    fn the_table_shows_each_points_offsets_and_error_without_it() {
        use egui_kittest::kittest::Queryable as _;
        let exact = || off_by(0.0, 0.0, json!({"pixels": 0.0, "map": 0.0}));
        let fit = json!({"transform": "affine", "residuals": [
            off_by(0.3, -0.4, json!({"pixels": 0.75, "map": 0.0})), exact(), off_by(3.0, 4.0, Value::Null), exact()]});
        let h = error_dock(1100.0, &[], fit);
        let count = |h: &egui_kittest::Harness<'_, RustGisApp>, text: &str| h.query_all_by_label(text).count();
        assert_eq!(count(&h, "+0.30"), 1, "dX with its sign");
        assert_eq!(count(&h, "-0.40"), 1, "dY with its sign");
        assert_eq!(count(&h, "0.50"), 1, "the length of the offset");
        assert_eq!(count(&h, "0.75"), 1, "the error of the fit made without the point");
        assert_eq!(count(&h, "5.00"), 1, "a third point's length");
        let row_y = h.get_by_label("5.00").rect().center().y;
        let dash_in_row = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.query_all_by_label("–").filter(|d| (d.rect().center().y - row_y).abs() < 4.0).count()
        };
        assert_eq!(dash_in_row(&h), 1, "the point whose error without it is unknown shows a dash, not a zero");
        let h = error_dock(1100.0, &[0], h.state().workflow.georef_auto.as_ref().and_then(|a| a.answer.clone()).unwrap().unwrap());
        assert_eq!(count(&h, "+0.30") + count(&h, "0.50") + count(&h, "0.75"), 0, "a point left out has no errors");
        assert_eq!(count(&h, "5.00"), 1, "the others keep theirs");
    }

    /// #6381: a point in use that the fit can't place has one dash, in its length; the other cells of its row are blank.
    #[test]
    fn a_point_the_fit_cannot_place_has_one_dash() {
        use egui_kittest::kittest::Queryable as _;
        let ok = || off_by(0.3, -0.4, json!({"pixels": 0.75, "map": 0.0}));
        let h = error_dock(1100.0, &[], json!({"transform": "affine", "residuals": [ok(), ok(), Value::Null, ok()]}));
        let row_y = h.get_by_label("Remove point 3").rect().center().y;
        let dashes = h.query_all_by_label("–").filter(|d| (d.rect().center().y - row_y).abs() < 4.0).count();
        assert_eq!(dashes, 1, "one dash for the point the fit can't place");
    }

    /// #6381: the dock gives up columns as it narrows, the length of the error last.
    #[test]
    fn the_error_columns_drop_as_the_dock_narrows() {
        use egui_kittest::kittest::Queryable as _;
        let fit = json!({"transform": "affine", "residuals": [
            off_by(0.3, -0.4, json!({"pixels": 0.75, "map": 0.0})), off_by(0.0, 0.0, Value::Null), off_by(0.0, 0.0, Value::Null), off_by(0.0, 0.0, Value::Null)]});
        let shown = |width: f32| {
            let h = error_dock(width, &[], fit.clone());
            let n = |t: &str| h.query_all_by_label(t).count();
            (n("0.75"), n("+0.30"), n("0.50"))
        };
        assert_eq!(shown(1100.0), (1, 1, 1), "all");
        assert_eq!(shown(640.0), (0, 1, 1), "without the error without the point");
        assert_eq!(shown(540.0), (0, 0, 1), "without the offsets");
        assert_eq!(georef_error_columns(520.0), ErrorColumns { bar: true, offsets: false, without: false });
        assert_eq!(georef_error_columns(450.0), ErrorColumns { bar: false, offsets: false, without: false });
        assert_eq!(shown(450.0), (0, 0, 1), "the length stays at any width");
    }

    /// #6381: a wide dock gives its room to the columns, and every column of data is as wide as the others.
    #[test]
    fn a_wide_dock_gives_its_room_to_the_columns_all_as_wide() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable as _;
        let fit = json!({"transform": "affine", "residuals": vec![off_by(0.3, -0.4, json!({"pixels": 0.75, "map": 0.0})); 4]});
        let table = |width: f32| {
            let h = error_dock(width, &[], fit.clone());
            let cells: Vec<f32> = h.query_all_by_role(Role::TextInput).take(4).map(|c| c.rect().width()).collect();
            let end = h.get_by_label("Remove point 1").rect().right();
            (cells, end)
        };
        let (narrow, narrow_end) = table(760.0);
        let (wide, wide_end) = table(2000.0);
        assert!(narrow[2] > narrow[0] * 1.5, "a narrow dock keeps the coordinates wider than the column and row: {narrow:?}");
        assert!(wide.iter().all(|w| (w - wide[0]).abs() < 3.0), "a wide dock has the four cells as wide as each other: {wide:?}");
        assert!(
            wide[0] > 100.0 && wide_end > 1200.0 && wide_end > narrow_end * 1.5,
            "the table spans the dock: {narrow_end} then {wide_end}"
        );
    }

    /// #6381: an offset is written with its sign, and what rounds to nothing as +0, never -0.
    #[test]
    fn an_offset_that_rounds_to_nothing_is_not_negative() {
        assert_eq!(georef_px(-0.004, true), "+0.00");
        assert_eq!(georef_px(0.004, true), "+0.00");
        assert_eq!(georef_px(-0.3, true), "-0.30");
        assert_eq!(georef_px(1234.4, true), "+1234");
        assert_eq!(georef_px(-0.3, false), "-0.30");
    }

    /// #6381: in a wide dock the cells have the width they will have with the fit, so they don't move when the fit lands.
    #[test]
    fn the_cells_do_not_move_when_the_fit_lands() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable as _;
        for width in [1100.0, 760.0, 640.0, 540.0, 450.0, 380.0, 330.0] {
            let widths = |fit: Value| {
                let h = error_dock(width, &[], fit);
                h.query_all_by_role(Role::TextInput).take(4).map(|c| c.rect().width()).collect::<Vec<f32>>()
            };
            let with = widths(json!({"transform": "affine", "residuals": vec![off_by(0.3, -0.4, Value::Null); 4]}));
            let without = widths(json!({}));
            assert_eq!(with, without, "{width} wide: the four cells have the same width with and without the fit");
        }
    }

    /// #6381: the worst point is the furthest off of those in use; equals give the first; an exact fit has none.
    #[test]
    fn the_worst_point_is_the_furthest_off_of_those_in_use() {
        let rows = |on: [bool; 4]| -> GeorefRows { on.iter().map(|on| (*on, Default::default())).collect() };
        let fit = vec![off_by(1.0, 0.0, Value::Null), off_by(3.0, 4.0, Value::Null), off_by(0.0, 5.0, Value::Null), Value::Null];
        assert_eq!(georef_worst(&rows([true; 4]), &fit), Some(1), "the first of equals");
        assert_eq!(georef_worst(&rows([true, false, true, true]), &fit), Some(2), "a point left out is not the worst");
        let exact = vec![off_by(0.0, 0.0, Value::Null); 4];
        assert_eq!(georef_worst(&rows([true; 4]), &exact), None, "an exact fit has no worst point");
        let reads_zero = vec![off_by(0.003, 0.0, Value::Null), off_by(0.0, 0.004, Value::Null), Value::Null, Value::Null];
        assert_eq!(georef_worst(&rows([true; 4]), &reads_zero), None, "points that read 0.00 are not flagged");
        let one_shows = vec![off_by(0.003, 0.0, Value::Null), off_by(0.0, 0.006, Value::Null), Value::Null, Value::Null];
        assert_eq!(georef_worst(&rows([true; 4]), &one_shows), Some(1), "a point that reads 0.01 is");
        assert_eq!(georef_worst(&rows([true; 4]), &[]), None);
        assert_eq!(georef_error(&json!({"pixels": [null, 1.0]})), None, "a missing number is no offset");
        assert_eq!(georef_error(&json!({"pixels": [1.5e308, 1.5e308]})), None, "a length that overflows is no length");
    }

    /// #6381: a click on a mark while the table is away doesn't scroll it when it comes back.
    #[test]
    fn a_click_on_a_mark_with_the_table_hidden_scrolls_nothing_later() {
        let mut h = error_dock(1100.0, &[], json!({"transform": "affine", "residuals": vec![off_by(0.3, -0.4, Value::Null); 4]}));
        h.state_mut().workflow.georef_table_hidden = true;
        h.run();
        assert!(georef_click_mark(h.state_mut(), Some((3, false))));
        h.run();
        assert!(!h.state().workflow.georef_scroll_to_selected, "nobody drew the table: the request is dropped");
        h.state_mut().workflow.georef_table_hidden = false;
        h.run();
        assert!(!h.state().workflow.georef_scroll_to_selected);
    }

    /// #6381: the row of a click is selected; a click on a mark asks the table to bring its row in view, once.
    #[test]
    fn a_click_on_a_row_selects_it_and_a_click_on_a_mark_scrolls_to_its_row_once() {
        use egui_kittest::kittest::Queryable as _;
        let mut h = error_dock(1100.0, &[], json!({"transform": "affine", "residuals": vec![off_by(0.3, -0.4, Value::Null); 4]}));
        assert_eq!(h.state().workflow.georef_selected, None);
        // Beside the number, in the room of its cell: no widget takes the click there.
        let at = h.get_all_by_label("+0.30").nth(2).unwrap().rect().right_center() + vec2(8.0, 0.0);
        h.hover_at(at);
        h.run();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            h.run();
        }
        assert_eq!(h.state().workflow.georef_selected, Some(2), "the click on a row selects it");
        let app = h.state_mut();
        assert!(georef_click_mark(app, Some((3, false))));
        assert!(app.workflow.georef_scroll_to_selected, "the mark asks for its row");
        h.run();
        assert!(!h.state().workflow.georef_scroll_to_selected, "the table took the request when it drew");
        assert_eq!(h.state().workflow.georef_selected, Some(3));
    }

    /// The section and the dock over four points, no fit: what the Undo and Redo of the points are clicked on (#6411).
    fn history_dock() -> egui_kittest::Harness<'static, RustGisApp> {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        four_points(&mut app);
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1100.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                workflows(app, ui, &Tokens::light());
                crate::table::show(app, ui);
            },
            app,
        );
        h.run();
        h
    }

    /// A table settled at four points, its history started, as the section leaves it after a frame.
    fn settled_app() -> RustGisApp {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        four_points(&mut app);
        georef_claim(&mut app);
        georef_crs_settle(&mut app);
        georef_record(&mut app.workflow);
        app
    }

    /// A change of the rows as the section sees it a frame later.
    fn changed(app: &mut RustGisApp, change: impl FnOnce(&mut GeorefRows)) {
        change(&mut app.workflow.georef);
        georef_claim(app);
        georef_crs_settle(app);
        georef_record(&mut app.workflow);
    }

    /// #6411: a point removed from the table comes back with Undo and goes again with Redo.
    #[test]
    fn a_removed_point_comes_back_with_undo_and_goes_again_with_redo() {
        use egui_kittest::kittest::{NodeT as _, Queryable as _};
        let mut h = history_dock();
        let before = h.state().workflow.georef.clone();
        assert!(h.get_by_label("Undo Points").accesskit_node().is_disabled(), "nothing to undo yet");
        h.get_by_label("Remove point 2").click();
        h.run();
        assert_eq!(h.state().workflow.georef.len(), 3);
        h.get_by_label("Undo Points").click();
        h.run();
        assert_eq!(h.state().workflow.georef, before, "the row is back with its numbers");
        assert!(h.get_by_label("Undo Points").accesskit_node().is_disabled());
        h.get_by_label("Redo Points").click();
        h.run();
        assert_eq!(h.state().workflow.georef.len(), 3, "removed again");
    }

    /// #6411: what is typed in a cell is one step, taken when the cell lets go.
    #[test]
    fn what_is_typed_in_a_cell_is_one_step_taken_when_it_lets_go() {
        let mut app = settled_app();
        let before = app.workflow.georef.clone();
        app.workflow.georef_typing = Some((0, 2));
        for typed in ["1", "10", "10.0", "10.01"] {
            changed(&mut app, |rows| rows[0].1[2] = typed.into());
        }
        assert!(app.workflow.georef_history.undo.is_empty(), "typing isn't over");
        app.workflow.georef_typing = None;
        changed(&mut app, |_| {});
        assert_eq!(app.workflow.georef_history.undo.len(), 1, "one step for the whole word");
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef, before);
    }

    /// #6411: Tab from one cell straight to the next ends the first cell's edit: two Undo, one cell each.
    #[test]
    fn a_direct_move_from_cell_to_cell_makes_two_steps() {
        let mut app = settled_app();
        let before = app.workflow.georef.clone();
        app.workflow.georef_typing = Some((0, 0));
        changed(&mut app, |rows| rows[0].1[0] = "9".into());
        app.workflow.georef_typing = Some((0, 1));
        changed(&mut app, |_| {});
        assert_eq!(app.workflow.georef_history.undo.len(), 1, "the first cell's edit is over when the next one has the keyboard");
        changed(&mut app, |rows| rows[0].1[1] = "8".into());
        app.workflow.georef_typing = None;
        changed(&mut app, |_| {});
        assert_eq!(app.workflow.georef_history.undo.len(), 2);
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef[0].1[..2], ["9", &before[0].1[1]], "the second cell is back, the first stays");
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef, before);
    }

    /// #6411: a key typed in the frame the keyboard moves on still keeps the first cell's edit as a step of its own.
    #[test]
    fn typing_and_a_move_to_the_next_cell_in_one_frame_keep_the_first_edit_apart() {
        let mut app = settled_app();
        let before = app.workflow.georef.clone();
        app.workflow.georef_typing = Some((0, 0));
        changed(&mut app, |rows| rows[0].1[0] = "9".into());
        app.workflow.georef_typing = Some((0, 1));
        changed(&mut app, |rows| rows[0].1[1] = "8".into());
        changed(&mut app, |rows| rows[0].1[1] = "85".into());
        app.workflow.georef_typing = None;
        changed(&mut app, |_| {});
        assert_eq!(app.workflow.georef_history.undo.len(), 2, "the edit of the first cell is a step, the second's another");
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef[0].1[..2], ["9", &before[0].1[1]], "all of the second cell's edit goes, the first stays");
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef, before);
    }

    /// #6411: Add Row or Remove clicked in the cell's own frame ends the typing as a step before the action's.
    #[test]
    fn typing_then_a_row_action_makes_two_steps() {
        let mut app = settled_app();
        let before = app.workflow.georef.clone();
        app.workflow.georef_typing = Some((1, 2));
        changed(&mut app, |rows| rows[1].1[2] = "11.5".into());
        changed(&mut app, |rows| rows.push((true, Default::default())));
        assert_eq!(app.workflow.georef_history.undo.len(), 2, "the typing and the new row are two steps");
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef.len(), 4, "the row added goes");
        assert_eq!(app.workflow.georef[1].1[2], "11.5", "what was typed stays");
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef, before);
    }

    /// #6411: the first edit of a blank table, then Add Row at once: the edit's step has the system the text was typed in.
    #[test]
    fn the_first_edit_of_a_blank_table_then_add_row_keeps_its_system() {
        let mut app = settled_app();
        app.workflow.georef = vec![(true, Default::default())];
        app.workflow.georef_table_crs = None;
        app.workflow.georef_history = GeorefHistory::default();
        georef_claim(&mut app);
        georef_crs_settle(&mut app);
        georef_record(&mut app.workflow);
        app.workflow.georef_typing = Some((0, 2));
        changed(&mut app, |rows| rows[0].1[2] = "10".into());
        let typed_in = app.workflow.georef_table_crs;
        assert!(typed_in.is_some(), "typing a number gives the table its system");
        changed(&mut app, |rows| rows.push((true, Default::default())));
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef.len(), 1);
        assert_eq!(app.workflow.georef[0].1[2], "10");
        assert_eq!(app.workflow.georef_table_crs, typed_in, "the text is read in the system it was typed in");
    }

    /// #6411: a cell that held the keyboard and was not changed is no step.
    #[test]
    fn a_cell_that_had_the_keyboard_and_was_not_changed_is_no_step() {
        let mut app = settled_app();
        app.workflow.georef_typing = Some((0, 0));
        changed(&mut app, |_| {});
        app.workflow.georef_typing = None;
        changed(&mut app, |_| {});
        assert!(app.workflow.georef_history.undo.is_empty());
    }

    /// #6411: the real Tab of the table moves the keyboard from a cell to the next, and each edit is a step.
    #[test]
    fn tab_between_two_cells_of_the_table_makes_two_steps() {
        let mut h = history_dock();
        let before = h.state().workflow.georef.clone();
        let cells = |h: &egui_kittest::Harness<'static, RustGisApp>| h.get_all_by_role(egui::accesskit::Role::TextInput).count();
        assert!(cells(&h) >= 2);
        h.get_all_by_role(egui::accesskit::Role::TextInput).next().unwrap().click();
        h.run();
        h.get_all_by_role(egui::accesskit::Role::TextInput).next().unwrap().type_text("7");
        h.run();
        h.key_press(egui::Key::Tab);
        h.run();
        h.get_all_by_role(egui::accesskit::Role::TextInput).nth(1).unwrap().type_text("8");
        h.run();
        h.get_all_by_role(egui::accesskit::Role::TextInput).nth(1).unwrap().type_text("9");
        h.run();
        h.key_press(egui::Key::Escape);
        h.run();
        let w = &h.state().workflow;
        assert_eq!((w.georef[0].1[0].as_str(), w.georef[0].1[1].as_str()), ("07", "089"), "typed into the two cells: {:?}", w.georef[0]);
        h.get_by_label("Undo Points").click();
        h.run();
        let w = &h.state().workflow;
        assert_eq!((w.georef[0].1[0].as_str(), w.georef[0].1[1].as_str()), ("07", before[0].1[1].as_str()), "one cell back");
        h.get_by_label("Undo Points").click();
        h.run();
        assert_eq!(h.state().workflow.georef, before);
    }

    /// #6411: a transformation chosen on its own is not undone with a row: Undo of a removal keeps the one chosen since.
    #[test]
    fn a_transformation_chosen_after_a_removal_is_not_undone_with_it() {
        let mut app = settled_app();
        changed(&mut app, |rows| drop(rows.remove(1)));
        app.workflow.transform = "Projective".into();
        georef_record(&mut app.workflow);
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef.len(), 4);
        assert_eq!(app.workflow.transform, "Projective", "the removal comes back, the choice since stays");
        georef_step_back(&mut app, true);
        assert_eq!(app.workflow.georef.len(), 3);
        assert_eq!(app.workflow.transform, "Projective");
    }

    /// #6411: Keep Numbers over points typed ends the history: the steps' numbers were read in the other system.
    #[test]
    fn keep_numbers_over_typed_points_ends_the_history() {
        let mut app = settled_app();
        app.workflow.georef_table_crs = Some(Crs::LonLat);
        georef_record(&mut app.workflow);
        changed(&mut app, |rows| rows[0].1[2] = "11".into());
        assert_eq!(app.workflow.georef_history.undo.len(), 1);
        app.workflow.georef_table_crs = Some(Crs::Epsg(32613));
        georef_record(&mut app.workflow);
        let h = &app.workflow.georef_history;
        assert!(h.undo.is_empty() && h.redo.is_empty(), "nothing before the choice comes back");
        assert_eq!(app.workflow.georef[0].1[2], "11", "the points stay as they are");
    }

    /// #6411: Convert Points, then Keep Numbers in a third system: Undo can't put the first system over the one chosen.
    #[test]
    fn undo_does_not_put_the_system_before_a_conversion_over_the_one_kept() {
        let mut app = settled_app();
        app.workflow.georef_table_crs = Some(Crs::LonLat);
        georef_record(&mut app.workflow);
        let converted = app.workflow.georef.clone();
        georef_crs_apply(&mut app, CrsChange { to: Crs::Epsg(3857), follow: false, then_transform: None }, Some(converted));
        georef_record(&mut app.workflow);
        assert_eq!(app.workflow.georef_history.undo.len(), 1);
        app.workflow.georef_table_crs = Some(Crs::Epsg(32613));
        georef_record(&mut app.workflow);
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef_table_crs, Some(Crs::Epsg(32613)), "the system chosen stays");
    }

    /// #6411: Convert Points is a step with its system: Undo and Redo bring the rows and the system, together.
    #[test]
    fn convert_points_is_one_step_with_its_system_both_ways() {
        let mut app = settled_app();
        app.workflow.georef_table_crs = Some(Crs::LonLat);
        georef_record(&mut app.workflow);
        let before = app.workflow.georef.clone();
        let mut converted = before.clone();
        converted[0].1[2] = "1113194.9".into();
        georef_crs_apply(&mut app, CrsChange { to: Crs::Epsg(3857), follow: false, then_transform: None }, Some(converted.clone()));
        georef_record(&mut app.workflow);
        assert_eq!(app.workflow.georef_history.undo.len(), 1);
        georef_step_back(&mut app, false);
        assert_eq!((app.workflow.georef.clone(), app.workflow.georef_table_crs), (before, Some(Crs::LonLat)));
        georef_step_back(&mut app, true);
        assert_eq!((app.workflow.georef.clone(), app.workflow.georef_table_crs), (converted, Some(Crs::Epsg(3857))));
    }

    /// #6411: a load of the same points with another transformation, or Convert Points over rows with no coordinates to change,
    /// is a step although no row changed.
    #[test]
    fn a_load_or_conversion_that_changes_no_row_is_still_a_step() {
        let mut app = settled_app();
        let rows = app.workflow.georef.clone();
        app.workflow.transform = "Affine".into();
        georef_record(&mut app.workflow);
        let to = app.workflow.georef_table_crs.unwrap_or(Crs::LonLat);
        georef_crs_apply(&mut app, CrsChange { to, follow: false, then_transform: Some("Projective".into()) }, Some(rows));
        georef_record(&mut app.workflow);
        assert_eq!(app.workflow.georef_history.undo.len(), 1, "the load took the transformation");
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.transform, "Affine");
        georef_step_back(&mut app, true);
        assert_eq!(app.workflow.transform, "Projective");
    }

    /// #6411: emptying the table moves its system to none, and a transformation chosen since stays through Undo.
    #[test]
    fn undoing_an_emptied_table_keeps_the_transformation_chosen_since() {
        let mut app = settled_app();
        app.workflow.georef_table_crs = Some(Crs::LonLat);
        georef_record(&mut app.workflow);
        changed(&mut app, |rows| rows.clear());
        app.workflow.transform = "Projective".into();
        georef_record(&mut app.workflow);
        georef_step_back(&mut app, false);
        assert_eq!((app.workflow.georef.len(), app.workflow.georef_table_crs), (4, Some(Crs::LonLat)));
        assert_eq!(app.workflow.transform, "Projective");
    }

    /// #6411: the steps hold the rows that changed, not the table: a table past what the fit takes, and fifty edits of one cell.
    #[test]
    fn the_steps_of_a_big_table_share_the_rows_that_did_not_change() {
        let mut app = settled_app();
        changed(&mut app, |rows| *rows = (0..1500).map(|i| (true, [i.to_string(), "1".into(), "2".into(), "3".into()])).collect());
        for n in 0..GEOREF_HISTORY_STEPS {
            changed(&mut app, |rows| rows[700].1[2] = format!("v{n}"));
        }
        let h = &app.workflow.georef_history;
        assert_eq!(h.undo.len(), GEOREF_HISTORY_STEPS);
        let (a, b) = (&h.undo[10], &h.undo[11]);
        let same = a.rows.iter().zip(&b.rows).filter(|(x, y)| std::sync::Arc::ptr_eq(x, y)).count();
        assert_eq!(same, 1499, "all but the edited row are the same rows");
        assert!(h.bytes() < (GEOREF_HISTORY_BYTES / 4), "the steps cost {} bytes", h.bytes());
    }

    /// #6411: a value pasted into a cell that is larger than the budget leaves the history inside it, says so, and the table
    /// stays usable: the next change is a step Undo takes back.
    #[test]
    fn a_long_pasted_value_keeps_the_history_inside_its_budget_and_says_so() {
        let mut app = settled_app();
        changed(&mut app, |rows| rows[0].1[3] = "9".repeat(GEOREF_HISTORY_BYTES + 1));
        assert_eq!(app.workflow.georef_history.undo.len(), 1, "the table before the paste is a step; the paste is the table, not a copy");
        changed(&mut app, |rows| rows[0].1[3] = "9".into());
        let h = &app.workflow.georef_history;
        assert!(h.bytes() <= GEOREF_HISTORY_BYTES, "{} bytes", h.bytes());
        assert!(h.dropped, "steps were let go and the pane says so");
        assert!(h.undo.is_empty(), "the step that held the value went with it");
        changed(&mut app, |rows| rows[1].1[3] = "1".into());
        assert_eq!(app.workflow.georef_history.undo.len(), 1);
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef[1].1[3], "50.0");
    }

    /// #6411: a value over the budget that stays in the live table is the table's, not the history's: a change of another row
    /// is a step that stays.
    #[test]
    fn a_big_value_that_stays_in_the_table_is_not_charged_to_the_history() {
        let mut app = settled_app();
        changed(&mut app, |rows| rows[0].1[3] = "9".repeat(GEOREF_HISTORY_BYTES + 1));
        changed(&mut app, |rows| rows[1].1[3] = "1".into());
        assert!(!app.workflow.georef_history.dropped, "nothing was let go");
        assert_eq!(app.workflow.georef_history.undo.len(), 2);
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef[1].1[3], "50.0", "the small edit is undone, the big value stays");
        assert_eq!(app.workflow.georef[0].1[3].len(), GEOREF_HISTORY_BYTES + 1);
        georef_step_back(&mut app, true);
        assert_eq!(app.workflow.georef[1].1[3], "1", "and Redo brings it back");
    }

    /// #6411: the last cell of a row typed empty leaves the table with no system, and Undo brings the row back in its own.
    #[test]
    fn typing_a_table_empty_keeps_its_system_through_undo() {
        let mut app = settled_app();
        app.workflow.georef = vec![(true, ["5".into(), String::new(), String::new(), String::new()])];
        app.workflow.georef_table_crs = Some(Crs::Epsg(32613));
        georef_record(&mut app.workflow);
        app.workflow.georef_typing = Some((0, 0));
        changed(&mut app, |rows| rows[0].1[0] = String::new());
        app.workflow.georef_table_crs = None;
        app.workflow.georef_typing = None;
        georef_record(&mut app.workflow);
        georef_step_back(&mut app, false);
        assert_eq!((app.workflow.georef[0].1[0].as_str(), app.workflow.georef_table_crs), ("5", Some(Crs::Epsg(32613))));
    }

    /// #6411: a cell edit that starts with Tab, in the frame the first cell's edit closes, ends Redo as any change does.
    #[test]
    fn a_cell_edit_started_with_tab_ends_redo() {
        let mut app = settled_app();
        changed(&mut app, |rows| drop(rows.pop()));
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef_history.redo.len(), 1);
        app.workflow.georef_typing = Some((0, 0));
        changed(&mut app, |rows| rows[0].1[0] = "9".into());
        app.workflow.georef_typing = Some((0, 1));
        changed(&mut app, |rows| rows[0].1[1] = "8".into());
        assert!(app.workflow.georef_history.redo.is_empty(), "the future of the table before the typing is gone");
    }

    /// #6411: a transformation chosen after a load stays through Undo and through Redo of it.
    #[test]
    fn a_transformation_chosen_after_a_load_stays_through_undo_and_redo() {
        let mut app = settled_app();
        let rows = app.workflow.georef.clone();
        app.workflow.transform = "Similarity".into();
        georef_record(&mut app.workflow);
        georef_crs_apply(&mut app, CrsChange { to: Crs::LonLat, follow: false, then_transform: Some("Affine".into()) }, Some(rows));
        georef_record(&mut app.workflow);
        app.workflow.transform = "Projective".into();
        georef_record(&mut app.workflow);
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.transform, "Projective", "Undo of the load leaves the choice made since");
        app.workflow.transform = "Similarity".into();
        georef_record(&mut app.workflow);
        georef_step_back(&mut app, true);
        assert_eq!(app.workflow.transform, "Similarity", "and so does Redo");
    }

    /// #6411: points of a projected system aren't brought back under Shift and scale only, which takes degrees.
    #[test]
    fn projected_points_are_not_brought_back_under_shift_and_scale() {
        let mut app = settled_app();
        app.workflow.transform = "Affine".into();
        app.workflow.georef_table_crs = Some(Crs::Epsg(3857));
        georef_record(&mut app.workflow);
        let rows = app.workflow.georef.clone();
        georef_crs_apply(&mut app, CrsChange { to: Crs::LonLat, follow: false, then_transform: None }, Some(rows));
        georef_record(&mut app.workflow);
        assert_eq!(app.workflow.georef_history.undo.len(), 1, "Convert Points is a step");
        app.workflow.transform = "Shift and scale only".into();
        georef_record(&mut app.workflow);
        let before = app.workflow.georef.clone();
        let refused = app.run("ui.georeference.undoPoints", json!({})).unwrap_err();
        assert!(refused.contains("Shift and scale only"), "the command says why: {refused}");
        assert_eq!(app.workflow.error.as_deref(), Some(refused.as_str()), "and the pane says the same");
        assert_eq!((app.workflow.georef.clone(), app.workflow.georef_table_crs), (before, Some(Crs::LonLat)), "and nothing moved");
        assert_eq!(app.workflow.georef_history.undo.len(), 1, "the step stays");
    }

    /// #6411: Undo of a load brings back the system the user had chosen for points to come, not the file's.
    #[test]
    fn undo_of_a_load_brings_back_the_points_system_choice() {
        let mut app = settled_app();
        app.workflow.georef.clear();
        georef_claim(&mut app);
        georef_record(&mut app.workflow);
        assert_eq!(app.workflow.georef_crs_pref, None);
        let rows = vec![(true, ["1".to_string(), "2".to_string(), "3".to_string(), "4".to_string()])];
        app.workflow.georef_crs_pref = Some(Crs::Epsg(32613));
        georef_crs_apply(&mut app, CrsChange { to: Crs::Epsg(32613), follow: false, then_transform: None }, Some(rows));
        georef_claim(&mut app);
        georef_crs_settle(&mut app);
        georef_record(&mut app.workflow);
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef_crs_pref, None, "the selector reads as before the load");
    }

    /// #6411: past the byte limit the step that holds the big row goes, not the ones before it that hold none of it.
    #[test]
    fn the_step_that_holds_the_big_row_goes_not_the_ones_that_do_not() {
        let mut app = settled_app();
        for n in 0..5 {
            changed(&mut app, |rows| rows[0].1[2] = format!("v{n}"));
        }
        changed(&mut app, |rows| rows[1].1[3] = "9".repeat(GEOREF_HISTORY_BYTES + 1));
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef_history.undo.len(), 5, "the five small steps stay");
        assert!(app.workflow.georef_history.redo.is_empty(), "the one that held the big row went");
        assert!(app.workflow.georef_history.dropped);
    }

    /// #6411: a step that holds only rows the table holds frees nothing, so the byte limit lets go of the step that holds the
    /// big rows of its own, whichever stack it is in.
    #[test]
    fn the_byte_limit_does_not_count_the_tables_rows_as_a_steps_own() {
        let mut app = settled_app();
        let w = &mut app.workflow;
        let small = w.georef[0].1[3].clone();
        w.georef[0].1[3] = "a".repeat(10 << 20);
        let table = GeorefStep::of(w, &[]);
        w.georef[0].1[3] = small;
        w.georef[1].1[3] = "b".repeat(9 << 20);
        let own = GeorefStep::of(w, &[]);
        let mut h = GeorefHistory { base: Some(table.clone()), undo: vec![table], redo: vec![own], ..GeorefHistory::default() };
        h.fit();
        assert_eq!((h.undo.len(), h.redo.len()), (1, 0), "only the step that held rows of its own went");
        assert!(h.dropped);
    }

    /// #6411: a change ends Redo before the byte limit counts the steps, so Redo's bytes don't push out Undo steps.
    #[test]
    fn a_change_ends_redo_before_the_byte_limit_counts() {
        let mut app = settled_app();
        changed(&mut app, |rows| rows[0].1[3] = "a".repeat(2 << 20));
        changed(&mut app, |rows| rows[1].1[3] = "b".repeat(13 << 19));
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef_history.redo.len(), 1);
        changed(&mut app, |rows| rows[0].1[3] = "1".into());
        assert_eq!(app.workflow.georef_history.undo.len(), 2, "no Undo step was let go for a future that is gone");
        assert!(!app.workflow.georef_history.dropped);
    }

    /// #6411: Undo takes the mark a hand still holds out of it: the row it named is another point now.
    #[test]
    fn undo_ends_the_drag_of_a_mark() {
        let mut app = settled_app();
        changed(&mut app, |rows| drop(rows.remove(0)));
        crate::mapview::georef_mark_drag_begin_for_test(&mut app, 0);
        assert!(crate::mapview::georef_mark_dragging_for_test(&app));
        georef_step_back(&mut app, false);
        assert!(!crate::mapview::georef_mark_dragging_for_test(&app), "the release would have moved the restored point");
    }

    /// #6411: the last point removed leaves the table with no system; Undo brings the system back with the point.
    #[test]
    fn undoing_the_removal_of_the_last_point_brings_back_its_system() {
        let mut app = settled_app();
        app.workflow.georef_table_crs = Some(georef_default_crs(&app));
        georef_record(&mut app.workflow);
        let crs = app.workflow.georef_table_crs;
        assert!(crs.is_some());
        changed(&mut app, |rows| rows.clear());
        assert_eq!(app.workflow.georef_table_crs, None, "an empty table is in no system");
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef.len(), 4);
        assert_eq!(app.workflow.georef_table_crs, crs, "the numbers are read in the system they were typed in");
    }

    /// #6411: points moved to another layer end the history; a table emptied and filled again keeps it.
    #[test]
    fn points_moved_to_another_layer_end_the_history() {
        let mut app = settled_app();
        changed(&mut app, |rows| drop(rows.pop()));
        assert_eq!(app.workflow.georef_history.undo.len(), 1);
        let (a, b) = (app.workflow.georef_owner, Some((7, 8)));
        georef_set_owner(&mut app.workflow, None);
        assert_eq!(app.workflow.georef_history.undo.len(), 1, "no owner is a table emptied, not moved");
        georef_set_owner(&mut app.workflow, a);
        georef_set_owner(&mut app.workflow, b);
        assert!(app.workflow.georef_history.undo.is_empty() && app.workflow.georef_history.redo.is_empty());
    }

    /// #6411: a table with no owner (blank rows after its layer left) given to another layer ends the history, as one with an owner.
    #[test]
    fn points_given_to_another_layer_from_no_owner_end_the_history() {
        let mut app = settled_app();
        changed(&mut app, |rows| drop(rows.pop()));
        let b = Some((7, 8));
        app.workflow.georef_owner = None;
        georef_set_owner(&mut app.workflow, b);
        assert!(app.workflow.georef_history.undo.is_empty() && app.workflow.georef_history.redo.is_empty());
    }

    /// #6411: a load that finds no baseline (the history just ended) is in the baseline, and leaves no flag for a later choice of
    /// the transformation alone to be taken for a load.
    #[test]
    fn a_load_with_no_baseline_leaves_no_flag_for_a_later_transformation_choice() {
        let mut app = settled_app();
        app.workflow.georef_history = GeorefHistory::default();
        let rows = app.workflow.georef.clone();
        georef_crs_apply(&mut app, CrsChange { to: Crs::LonLat, follow: false, then_transform: Some("Affine".into()) }, Some(rows));
        georef_record(&mut app.workflow);
        app.workflow.transform = "Projective".into();
        georef_record(&mut app.workflow);
        assert!(app.workflow.georef_history.undo.is_empty(), "a transformation chosen on its own is no step");
    }

    /// #6411: Undo Points and Redo Points are `ui.*` commands: the buttons run them, and a surface with no button can.
    #[test]
    fn undo_and_redo_of_the_points_are_ui_commands_with_the_buttons_guard() {
        let mut app = settled_app();
        let before = app.workflow.georef.clone();
        assert!(app.run("ui.georeference.undoPoints", json!({})).is_err(), "nothing to undo yet");
        changed(&mut app, |rows| drop(rows.remove(1)));
        app.workflow.georef_replace = Some((1, 2));
        let refused = app.run("ui.georeference.undoPoints", json!({})).unwrap_err();
        assert!(refused.contains("question"), "a question is up, and it says so: {refused}");
        assert_eq!(app.workflow.georef.len(), 3, "and nothing moved");
        app.workflow.georef_replace = None;
        app.run("ui.georeference.undoPoints", json!({})).unwrap();
        assert_eq!(app.workflow.georef, before);
        assert!(app.run("ui.georeference.undoPoints", json!({})).is_err());
        app.run("ui.georeference.redoPoints", json!({})).unwrap();
        assert_eq!(app.workflow.georef.len(), 3);
        assert!(app.run("ui.georeference.redoPoints", json!({})).is_err(), "nothing more to redo");
    }

    /// #6411: with the Imagery extension off the section is hidden and its commands are refused, history and table kept; on again,
    /// the same step is there.
    #[test]
    fn the_points_commands_wait_while_imagery_is_off() {
        let mut app = settled_app();
        let before = app.workflow.georef.clone();
        changed(&mut app, |rows| drop(rows.remove(1)));
        app.run("extension.enable", json!({"id": "imagery", "enabled": false})).unwrap();
        for id in ["ui.georeference.undoPoints", "ui.georeference.redoPoints"] {
            let refused = app.run(id, json!({})).unwrap_err();
            assert!(refused.contains("extension, which is off"), "{refused}");
        }
        assert_eq!((app.workflow.georef.len(), app.workflow.georef_history.undo.len()), (3, 1), "nothing moved");
        app.run("extension.enable", json!({"id": "imagery", "enabled": true})).unwrap();
        app.run("ui.georeference.undoPoints", json!({})).unwrap();
        assert_eq!(app.workflow.georef, before, "the same step was there");
    }

    /// #6411: the system chosen for points to come, on its own, stays through Undo of a step before it.
    #[test]
    fn a_points_system_chosen_after_a_step_stays_through_undo_and_redo() {
        let mut app = settled_app();
        changed(&mut app, |rows| drop(rows.remove(1)));
        app.workflow.georef_crs_pref = Some(Crs::Epsg(32613));
        georef_record(&mut app.workflow);
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef.len(), 4);
        assert_eq!(app.workflow.georef_crs_pref, Some(Crs::Epsg(32613)), "the choice made since stays");
        georef_step_back(&mut app, true);
        assert_eq!(app.workflow.georef_crs_pref, Some(Crs::Epsg(32613)));
    }

    /// #6411: the system chosen for points to come after a load stays through Undo of the load, which took the file's.
    #[test]
    fn a_points_system_chosen_after_a_load_stays_through_undo_of_it() {
        let mut app = settled_app();
        app.workflow.georef.clear();
        georef_claim(&mut app);
        georef_record(&mut app.workflow);
        let rows = vec![(true, ["1".to_string(), "2".to_string(), "3".to_string(), "4".to_string()])];
        app.workflow.georef_crs_pref = Some(Crs::Epsg(32613));
        georef_crs_apply(&mut app, CrsChange { to: Crs::Epsg(32613), follow: false, then_transform: None }, Some(rows));
        georef_claim(&mut app);
        georef_crs_settle(&mut app);
        georef_record(&mut app.workflow);
        app.workflow.georef_crs_pref = Some(Crs::Epsg(3857));
        georef_record(&mut app.workflow);
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef_crs_pref, Some(Crs::Epsg(3857)), "the choice made after the load stays");
    }

    /// #6411: a table with no owner given back to the layer its steps were typed for keeps the history (the same raster again).
    #[test]
    fn points_given_back_to_the_same_layer_from_no_owner_keep_the_history() {
        let mut app = settled_app();
        changed(&mut app, |rows| drop(rows.pop()));
        let a = app.workflow.georef_owner;
        assert!(a.is_some(), "the points belong to a layer");
        app.workflow.georef_owner = None;
        georef_set_owner(&mut app.workflow, a);
        assert_eq!(app.workflow.georef_history.undo.len(), 1, "the steps are that layer's");
    }

    /// #6411: points typed for another layer after the table was emptied end the history: Undo would switch back over them.
    #[test]
    fn points_typed_for_another_layer_after_an_emptied_table_end_the_history() {
        let mut app = settled_app();
        changed(&mut app, |rows| rows.clear());
        assert_eq!(app.workflow.georef_owner, None);
        assert_eq!(app.workflow.georef_history.undo.len(), 1, "the emptied table is a step of its layer");
        app.workflow.georef.push((true, ["5".into(), "6".into(), "7".into(), "8".into()]));
        app.workflow.georef_owner = Some((7, 8));
        georef_record(&mut app.workflow);
        assert!(app.workflow.georef_history.undo.is_empty() && app.workflow.georef_history.redo.is_empty());
        assert_eq!(app.workflow.georef.len(), 1, "the new points are untouched");
    }

    /// #6411: another project's table has none of this one's history.
    #[test]
    fn another_project_has_none_of_the_history() {
        let mut app = settled_app();
        changed(&mut app, |rows| drop(rows.pop()));
        app.workflow.georef_project = Some(app.session.opened.wrapping_add(1));
        georef_claim(&mut app);
        assert!(app.workflow.georef.is_empty());
        assert!(app.workflow.georef_history.undo.is_empty());
    }

    /// #6411: the row a pencil edit was giving its points may be another after Undo: the edit ends, with its pick, and the
    /// selection.
    #[test]
    fn undo_ends_a_pencil_edit_and_the_selection() {
        let mut app = settled_app();
        changed(&mut app, |rows| drop(rows.remove(0)));
        app.workflow.georef_edit = Some(1);
        app.workflow.georef_selected = Some(2);
        app.workflow.pick = Some(Pick { purpose: GCP_PURPOSE, needed: 2, points: Vec::new() });
        georef_step_back(&mut app, false);
        assert_eq!((app.workflow.georef_edit, app.workflow.georef_selected), (None, None));
        assert!(app.workflow.pick.is_none(), "the pick that gave the edit's points ends with it");
    }

    /// #6411: a step whose layer is gone stays where it is, with the reason.
    #[test]
    fn a_step_whose_layer_is_gone_is_not_brought_back() {
        let mut app = settled_app();
        changed(&mut app, |rows| rows.clear());
        app.workflow.georef_history.undo.last_mut().unwrap().owner = Some((u64::MAX, u64::MAX));
        let refused = app.run("ui.georeference.undoPoints", json!({})).unwrap_err();
        assert!(refused.contains("is gone"), "the command says why: {refused}");
        assert!(app.workflow.georef.is_empty(), "the points aren't given to nothing");
        assert_eq!(app.workflow.georef_history.undo.len(), 1);
        assert_eq!(app.workflow.error.as_deref(), Some(refused.as_str()), "and the pane says the same");
    }

    /// #6411: Georeference… on the layer of a table that was emptied keeps its history: Undo brings the points back.
    #[test]
    fn georeference_on_the_layer_of_an_emptied_table_keeps_the_history() {
        let mut app = settled_app();
        changed(&mut app, |rows| rows.clear());
        assert_eq!(app.workflow.georef_owner, None);
        let id = app.session.map().layer_by_name("scan A").unwrap().id;
        let key = key_of(&app, id);
        show_georeference(&mut app, key).unwrap();
        assert_eq!(app.workflow.georef_history.undo.len(), 1);
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef.len(), 4);
    }

    /// #6411: a layer other than the steps' chosen over an emptied table ends the history; the same layer keeps it.
    #[test]
    fn choosing_another_layer_over_an_emptied_table_ends_the_history() {
        let mut app = settled_app();
        changed(&mut app, |rows| rows.clear());
        assert_eq!(app.workflow.georef_owner, None);
        georef_history_layer_chosen(&mut app);
        assert_eq!(app.workflow.georef_history.undo.len(), 1, "the layer of the points is still the one shown");
        app.workflow.layer = "scan B".into();
        georef_history_layer_chosen(&mut app);
        assert!(app.workflow.georef_history.undo.is_empty() && app.workflow.georef_history.redo.is_empty());
    }

    /// #6411: a layer on another map of the project is not gone: its points come back, as the table keeps them meanwhile.
    #[test]
    fn a_step_whose_layer_is_on_another_map_is_brought_back() {
        let mut app = settled_app();
        changed(&mut app, |rows| rows.clear());
        app.session.run("map.new", &json!({"name": "Second"})).unwrap();
        app.session.run("map.activate", &json!({"name": "Second"})).unwrap();
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef.len(), 4, "{:?}", app.workflow.error);
        assert!(app.workflow.error.is_none());
    }

    /// #6411: a load that changes the transformation takes it back with the rows; a transformation changed alone is no step.
    #[test]
    fn a_load_takes_the_transformation_back_and_a_change_of_it_alone_is_no_step() {
        let mut app = settled_app();
        app.workflow.transform = "Similarity".into();
        georef_record(&mut app.workflow);
        assert!(app.workflow.georef_history.undo.is_empty(), "no step for the transformation alone");
        app.workflow.transform = "Affine".into();
        changed(&mut app, |rows| rows.truncate(2));
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.transform, "Similarity", "the transformation as it was just before the load");
        assert_eq!(app.workflow.georef.len(), 4);
        georef_step_back(&mut app, true);
        assert_eq!((app.workflow.transform.as_str(), app.workflow.georef.len()), ("Affine", 2));
    }

    /// #6411: the history is bounded, its oldest step goes first, and a new change ends Redo.
    #[test]
    fn the_history_is_bounded_and_a_new_change_ends_redo() {
        let mut app = settled_app();
        for n in 0..GEOREF_HISTORY_STEPS + 10 {
            changed(&mut app, |rows| rows[0].1[0] = n.to_string());
        }
        assert_eq!(app.workflow.georef_history.undo.len(), GEOREF_HISTORY_STEPS);
        assert_eq!(app.workflow.georef_history.undo[0].rows[0].1[0], "9", "the first ten went");
        georef_step_back(&mut app, false);
        assert_eq!(app.workflow.georef_history.redo.len(), 1);
        changed(&mut app, |rows| rows[1].1[0] = "new".into());
        assert!(app.workflow.georef_history.redo.is_empty());
    }

    /// #6411: a cell being typed in has a change not taken yet, and taking it ends Redo: Redo isn't offered meanwhile.
    #[test]
    fn redo_is_not_offered_while_a_cell_is_being_typed_in() {
        use egui_kittest::kittest::{NodeT as _, Queryable as _};
        let mut h = history_dock();
        h.get_by_label("Remove point 2").click();
        h.run();
        h.get_by_label("Undo Points").click();
        h.run();
        assert!(!h.get_by_label("Redo Points").accesskit_node().is_disabled());
        let cell = h.get_all_by_role(egui::accesskit::Role::TextInput).next().unwrap();
        cell.click();
        h.run();
        h.get_all_by_role(egui::accesskit::Role::TextInput).next().unwrap().type_text("7");
        h.run();
        assert!(h.get_by_label("Redo Points").accesskit_node().is_disabled(), "typing ends Redo, so it isn't offered");
        assert_eq!(h.state().workflow.georef_history.redo.len(), 1, "nothing was lost by looking at it");
    }

    /// #6411: while a question is up the buttons do nothing.
    #[test]
    fn the_buttons_wait_while_a_question_is_up() {
        use egui_kittest::kittest::{NodeT as _, Queryable as _};
        let mut h = history_dock();
        h.get_by_label("Remove point 2").click();
        h.run();
        assert!(!h.get_by_label("Undo Points").accesskit_node().is_disabled());
        h.state_mut().workflow.georef_replace = Some((1, 2));
        h.run();
        assert!(h.get_by_label("Undo Points").accesskit_node().is_disabled());
    }

    /// #4800: a residual that isn't a number is not shown as a perfect fit, and a point left out has no dash.
    #[test]
    fn a_residual_that_is_not_a_number_is_not_shown_as_a_perfect_fit() {
        use egui_kittest::kittest::Queryable as _;
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        four_points(&mut app);
        let ok = || json!({"pixels": [0.0, 0.0], "map": [0.0, 0.0]});
        let fit = |first: Value, last: Value| json!({"transform": "affine", "rmse": ok(), "residuals": [first, ok(), ok(), last]});
        held_fit(&mut app, fit(ok(), ok()));
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(500.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                workflows(app, ui, &Tokens::light());
                // The points are in the dock under the map.
                crate::table::show(app, ui);
            },
            app,
        );
        h.run();
        let set = |h: &mut egui_kittest::Harness<'_, RustGisApp>, answer: Value| {
            h.state_mut().workflow.georef_auto.as_mut().unwrap().answer = Some(Ok(answer));
            h.run();
        };
        let shown = |h: &egui_kittest::Harness<'_, RustGisApp>| h.query_all_by_label("0.00").count();
        let dashes = |h: &egui_kittest::Harness<'_, RustGisApp>| h.query_all_by_label("–").count();
        let (all, none) = (shown(&h), dashes(&h));
        assert!(all > 0, "the residuals are shown");
        let nan = json!({"pixels": [null, null], "map": [0.0, 0.0]});
        set(&mut h, fit(nan.clone(), ok()));
        assert_eq!(shown(&h), all - 1, "a residual that isn't a number isn't a zero");
        // A point in use the fit can't place shows a dash.
        assert_eq!(dashes(&h), none + 1);
        // One left out of the fit has none, whatever its residual says.
        h.state_mut().workflow.georef[3].0 = false;
        h.state_mut().workflow.georef_auto = None;
        held_fit(h.state_mut(), fit(ok(), nan));
        h.run();
        assert_eq!(dashes(&h), none, "no dash for the point left out");
    }

    /// #6267: points that can't be fitted take the place of the fit under way too: its answer is of other points.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn points_that_cannot_be_fitted_cancel_the_fit_under_way() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        four_points(&mut app);
        autofit_at(&mut app, 10.0);
        autofit_at(&mut app, 11.0);
        assert_eq!(app.reads.georef_fits_live(), 1);
        app.workflow.georef[0].1[0] = "x".into();
        autofit_at(&mut app, 12.0);
        autofit_at(&mut app, 13.0);
        assert_eq!(app.reads.georef_fits_live(), 0, "a cell that isn't a number cancels the older fit");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while crate::readjob::land(&mut app) {
            assert!(std::time::Instant::now() < end, "the fit never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: await the fit worker's real frame delivery
        }
        assert!(georef_residuals(&app).is_none(), "the cancelled fit's answer is not shown beside the new points");
    }

    /// #6267: what an Apply or Compare All said of the points as they were isn't shown beside points changed since, and a fit
    /// that was stopped says how to fit again.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_old_answer_goes_with_the_points_it_was_of_and_a_stopped_fit_says_how_to_go_on() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        four_points(&mut app);
        autofit_at(&mut app, 10.0);
        app.workflow.result = Some(json!({"transforms": [], "recommended": "affine"}));
        autofit_at(&mut app, 10.1);
        assert!(app.workflow.result.is_some(), "the points are as they were");
        app.workflow.georef[0].1[2] = "10.01".into();
        autofit_at(&mut app, 10.2);
        assert!(app.workflow.result.is_none(), "an answer of the points as they were is not shown beside these");
        // A fit stopped before it landed keeps the reason and how to go on.
        autofit_at(&mut app, 11.0);
        let request = app.workflow.georef_auto_request;
        georef_fit_ran(&mut app, request, crate::Landed::NotRun("Control Point Fit was cancelled".into()));
        let said = app.workflow.georef_auto.as_ref().and_then(|a| a.answer.clone());
        assert_eq!(said, Some(Err("Control Point Fit was cancelled (change a point to fit again)".to_string())));
    }

    /// #6267: the table's column of residuals goes the frame the points change, before the new fit is made.
    #[test]
    fn the_residual_column_goes_with_the_points_it_was_of() {
        use egui_kittest::kittest::Queryable as _;
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        four_points(&mut app);
        let one = json!({"pixels": [0.5, 0.5], "map": [0.1, 0.1]});
        held_fit(&mut app, json!({"transform": "affine", "residuals": [one, one, one, one]}));
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(500.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                workflows(app, ui, &Tokens::light());
                // The points are in the dock under the map.
                crate::table::show(app, ui);
            },
            app,
        );
        // The clock stays where it is: no fit is made while the points are looked at.
        h.input_mut().time = Some(100.0);
        h.run();
        let labels = |h: &egui_kittest::Harness<'_, RustGisApp>| h.query_all_by_label("Residual").count();
        let with = labels(&h);
        assert!(with >= 2, "the fit's table and the column are drawn: {with}");
        h.state_mut().workflow.georef[0].1[2] = "10.01".into();
        h.run();
        // The fit's own table and the points' column both: neither stays beside points they weren't made of.
        assert_eq!(labels(&h), with - 2, "the column of the old fit is gone: {with} -> {}", labels(&h));
    }

    /// #6053: after Undo of a second Apply, the undone fit's residuals and RMSE don't stay shown.
    #[test]
    fn undo_drops_the_undone_fits_answer() {
        let (mut app, id, dir) = fitted_plate("undo-residuals");
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        let points = json!([[0, 0, 11.0, 50.0], [40, 0, 11.4, 50.0], [0, 20, 11.0, 49.8], [40, 20, 11.4, 49.8]]);
        let name = app.session.map().layer(id).unwrap().name.clone();
        let p = json!({"layer": name, "transform": "affine", "points": points, "keepSource": true});
        let answer = app.session.run("raster.georeference", &p).unwrap();
        show(&mut app, Ok(answer));
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(500.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                workflows(app, ui, &Tokens::light());
            },
            app,
        );
        h.run();
        assert!(h.state().workflow.result.is_some(), "the fit is the layer's");
        h.run();
        assert!(h.state().workflow.result.is_some(), "unchanged fit survives a redraw");
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        h.run();
        assert!(h.state().workflow.result.is_none(), "{:?}", h.state().workflow.result);
        assert!(h.state().workflow.georef_fit.is_none());
        drop(h);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// #6053: undoing an Apply (non-scan or Generate Result) that adds a new layer also drops the
    /// undone fit's answer and residuals.
    #[test]
    fn undo_drops_a_new_layer_georeference_answer() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        let points = json!([[0, 0, 10.0, 50.0], [2, 0, 11.0, 50.0], [0, 2, 10.0, 49.0], [2, 2, 11.0, 49.0]]);
        let p = json!({"layer": a, "transform": "affine", "points": points, "name": "scan A georeferenced"});
        let answer = app.session.run("raster.georeference", &p).unwrap();
        show(&mut app, Ok(answer));
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(500.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                workflows(app, ui, &Tokens::light());
            },
            app,
        );
        h.run();
        assert!(h.state().workflow.result.is_some(), "the new layer exists");
        h.run();
        assert!(h.state().workflow.result.is_some(), "unchanged new layer survives a redraw");
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        h.run();
        assert!(h.state().workflow.result.is_none(), "{:?}", h.state().workflow.result);
        assert!(h.state().workflow.georef_fit.is_none());
    }

    /// The pane's own fit is not an Apply's answer: Undo of the earlier Apply while the fit of the points is still made
    /// leaves it be, and its residuals show beside the points once it lands (#6267).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn undo_while_the_automatic_fit_is_pending_keeps_it() {
        let (mut app, id, dir) = fitted_plate("undo-pending-check");
        app.reads_off_frame = true;
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        let points = json!([[0, 0, 11.0, 50.0], [40, 0, 11.4, 50.0], [0, 20, 11.0, 49.8], [40, 20, 11.4, 49.8]]);
        let name = app.session.map().layer(id).unwrap().name.clone();
        let p = json!({"layer": name, "transform": "affine", "points": points, "keepSource": true});
        let answer = app.session.run("raster.georeference", &p).unwrap();
        show(&mut app, Ok(answer));
        app.workflow.georef = vec![
            (true, ["0".into(), "0".into(), "11.0".into(), "50.0".into()]),
            (true, ["40".into(), "0".into(), "11.4".into(), "50.0".into()]),
            (true, ["0".into(), "20".into(), "11.0".into(), "49.8".into()]),
            (true, ["40".into(), "20".into(), "11.4".into(), "49.8".into()]),
        ];
        app.workflow.transform = "Affine".into();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(500.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                workflows(app, ui, &Tokens::light());
            },
            app,
        );
        // The points stay as they are: the fit starts by itself, while the old Apply is still on the layer.
        h.step();
        assert!(h.state().workflow.result.is_some());
        assert!(h.state().workflow.georef_auto.as_ref().is_some_and(|a| a.answer.is_none()), "the fit is under way");
        // Undo the earlier Apply while the fit is still in flight, then redraw.
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        h.run();
        assert!(h.state().workflow.georef_auto.is_some(), "the pending fit survives Undo");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while crate::readjob::land(h.state_mut()) {
            assert!(std::time::Instant::now() < end, "the fit never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: await the fit worker's real frame delivery
        }
        h.run();
        assert!(georef_residuals(h.state()).is_some_and(|r| r.len() == 4), "the fit's residuals are attached to the table");
        drop(h);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// #5493: a click on a fitted scan is a place on the warped pixels, so the row it adds holds the file's pixel under
    /// it: the one the fit maps to that place. A click off the image adds nothing and says so.
    #[test]
    fn a_click_on_a_fitted_scan_adds_the_files_pixel() {
        let (mut app, id, dir) = fitted_plate("pick-fitted");
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        let click = |app: &mut RustGisApp, x: f64, y: f64| {
            app.workflow.pick = Some(Pick {
                purpose: GCP_PURPOSE,
                needed: 2,
                points: vec![rustgis_engine::geom::Coord::new(x, y), rustgis_engine::geom::Coord::new(11.0, 51.0)],
            });
            georef_pick(app);
        };
        // The place of pixel (10, 5).
        click(&mut app, 10.1, 49.95);
        assert!(app.workflow.error.is_none(), "{:?}", app.workflow.error);
        let row = app.workflow.georef.last().expect("a row is added");
        let (col, line): (f64, f64) = (row.1[0].parse().unwrap(), row.1[1].parse().unwrap());
        assert!((col - 10.0).abs() < 0.05 && (line - 5.0).abs() < 0.05, "{row:?}");
        // Beside the image: nothing is added.
        let rows = app.workflow.georef.len();
        click(&mut app, 12.0, 49.95);
        assert_eq!(app.workflow.georef.len(), rows);
        assert!(app.workflow.error.as_deref().is_some_and(|e| e.contains("outside the image")), "{:?}", app.workflow.error);
        // Its image point let go on another place of the warped image moves to the file's pixel there; off the image the
        // row stays as it was.
        georef_move_mark(&mut app, 0, rustgis_engine::geom::Coord::new(10.2, 49.9));
        let cells = app.workflow.georef[0].1.clone();
        assert_eq!((cells[0].as_str(), cells[1].as_str()), ("20", "10"), "{cells:?}");
        georef_move_mark(&mut app, 0, rustgis_engine::geom::Coord::new(12.0, 49.9));
        assert_eq!(app.workflow.georef[0].1, cells);
        assert!(app.workflow.error.is_some());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// #5493: the Edit button of a row makes the next two map clicks give that row its points again, and adds no row; Esc,
    /// the button again, the row going away or Pick on Map end it.
    #[test]
    fn editing_a_row_rewrites_it_with_two_clicks_and_adds_no_row() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        type_points(&mut app);
        app.workflow.georef.push((true, ["0.5".into(), "0.5".into(), "5".into(), "6".into()]));
        let c = |x, y| rustgis_engine::geom::Coord::new(x, y);
        // The middle of pixel (1, 1) of this 2 × 2 scan, at (1.5, 1.5) in file coordinates, is at (0.75, 0.25); the map point is wherever the second click is.
        georef_toggle_edit(&mut app.workflow, 1);
        assert_eq!(app.workflow.georef_edit, Some(1));
        assert!(app.workflow.pick.as_ref().is_some_and(|p| p.purpose == GCP_PURPOSE), "an edit is a pick");
        app.workflow.pick.as_mut().unwrap().points.push(c(0.75, 0.25));
        georef_pick(&mut app);
        assert_eq!(app.workflow.georef_edit, Some(1), "it waits for the map point");
        assert_eq!(app.workflow.georef.len(), 2);
        app.workflow.pick.as_mut().unwrap().points.push(c(2.0, 3.0));
        georef_pick(&mut app);
        assert!(app.workflow.error.is_none(), "{:?}", app.workflow.error);
        assert_eq!(app.workflow.georef.len(), 2, "no row is added");
        let cells = app.workflow.georef[1].1.clone();
        assert!(
            (cells[0].parse::<f64>().unwrap() - 1.5).abs() < 0.01 && (cells[1].parse::<f64>().unwrap() - 1.5).abs() < 0.01,
            "{cells:?}"
        );
        let want = crate::georefcrs::click_cells(georef_entry_crs(&app), c(2.0, 3.0)).unwrap();
        assert_eq!(cells[2..], want, "the map point is where the second click was, in the table's system");
        assert_eq!(app.workflow.georef[0].1, ["1", "2", "3", "4"].map(String::from), "the other rows stay");
        assert!(app.workflow.georef_edit.is_none() && app.workflow.pick.is_none(), "it ends when the row is given");
        // The button again ends it; so does the row it is on going away, and one before it moves it up.
        georef_toggle_edit(&mut app.workflow, 0);
        georef_toggle_edit(&mut app.workflow, 0);
        assert!(app.workflow.georef_edit.is_none() && app.workflow.pick.is_none());
        georef_toggle_edit(&mut app.workflow, 1);
        app.workflow.georef.truncate(1);
        georef_pick(&mut app);
        assert!(app.workflow.georef_edit.is_none() && app.workflow.pick.is_none(), "its row is gone");
        // A pick that adds rows is not an edit, and an edit is not ended by what ends nothing.
        app.workflow.pick = Some(Pick { purpose: GCP_PURPOSE, needed: 2, points: Vec::new() });
        georef_end_edit(&mut app.workflow);
        assert!(app.workflow.pick.is_some());
    }

    /// #5493: Esc and the tools reach the pane only as `tool.set`, which ends a row's edit; a pick that adds rows stays.
    #[test]
    fn choosing_a_tool_ends_a_rows_edit_and_not_a_pick_that_adds_rows() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        type_points(&mut app);
        georef_toggle_edit(&mut app.workflow, 0);
        app.run("tool.set", json!({"tool": "explore"})).unwrap();
        assert!(app.workflow.georef_edit.is_none() && app.workflow.pick.is_none(), "the edit ended with its pick");
        app.workflow.pick = Some(Pick { purpose: GCP_PURPOSE, needed: 2, points: Vec::new() });
        app.run("tool.set", json!({"tool": "explore"})).unwrap();
        assert!(app.workflow.pick.is_some(), "a pick that adds rows is not an edit");
    }

    /// #5493: a fitted scan whose pixels aren't loaded (a project just reopened) shows no picture, so a click on it is refused
    /// as on an unfitted one, though its kept fit could answer.
    #[test]
    fn a_fitted_scan_without_its_pixels_takes_no_click() {
        let (mut app, id, dir) = fitted_plate("no-pixels");
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        let here = rustgis_engine::geom::Coord::new(10.1, 49.95);
        assert!(image_position(&mut app, here).is_ok());
        app.session.map_mut().layers.iter_mut().find_map(|l| l.raster.as_mut()).unwrap().data = None;
        let e = image_position(&mut app, here).unwrap_err();
        assert!(e.contains("aren't read yet"), "{e}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// #5493: a row taken out of the table ends its own edit, moves a later row's edit up with it and leaves an earlier row's.
    #[test]
    fn a_removed_row_keeps_the_edit_on_the_row_it_was_on() {
        let mut w = Workflow { georef: (0..4).map(|_| (true, Default::default())).collect(), ..Default::default() };
        georef_toggle_edit(&mut w, 2);
        georef_edit_after_removal(&mut w, Some(3));
        assert_eq!(w.georef_edit, Some(2), "a later row's removal changes nothing");
        georef_edit_after_removal(&mut w, None);
        assert_eq!(w.georef_edit, Some(2));
        georef_edit_after_removal(&mut w, Some(0));
        assert_eq!(w.georef_edit, Some(1), "an earlier row's removal moves it up");
        assert!(w.pick.is_some());
        georef_edit_after_removal(&mut w, Some(1));
        assert!(w.georef_edit.is_none() && w.pick.is_none(), "its own row's removal ends it");
    }

    /// #5493: the click on a fitted scan is taken back through the pane's cached fit while it matches the layer's saved one:
    /// a cache made from another fit gives its answer, not the engine's.
    #[test]
    fn a_click_on_a_fitted_scan_uses_the_cached_fit_while_it_matches() {
        let (mut app, id, dir) = fitted_plate("cached-fit");
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        refresh_kept_fit(&mut app);
        let here = rustgis_engine::geom::Coord::new(10.1, 49.95);
        let (col, _) = image_position(&mut app, here).unwrap();
        assert!((col - 10.0).abs() < 0.05, "{col}");
        // The same saved fit with its places a degree east: the cache is built from it, so a click on the old place is off
        // that image, where the engine's own fit would still say pixel 10.
        let (instance, saved, _) = app.workflow.georef_kept.clone().unwrap();
        let mut moved = saved.clone();
        for p in moved["points"].as_array_mut().unwrap() {
            p[2] = json!(p[2].as_f64().unwrap() + 1.0);
        }
        let other = rustgis_engine::cmd::imagery::KeptFit::of(&moved).unwrap();
        app.workflow.georef_kept = Some((instance, saved, Ok(std::sync::Arc::new(other))));
        let err = image_position(&mut app, here).unwrap_err();
        assert!(err.contains("outside the image"), "{err}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// #5493: the image mark under the pointer is the one a drag takes (the nearest, within a few pixels), and its
    /// row's column and row become the pixel it is let go on.
    #[test]
    fn a_mark_is_grabbed_under_the_pointer_and_moved_to_the_pixel_it_is_let_go_on() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        type_points(&mut app);
        let to_screen = |c: rustgis_engine::geom::Coord| Some(egui::pos2(c.x as f32 * 100.0, c.y as f32 * 100.0));
        // Pixel (1, 2) of this 2 × 2 scan is outside it: the row is no mark until it is on the image.
        assert_eq!(georef_mark_at(&app, egui::pos2(0.0, 0.0), to_screen), None);
        app.workflow.georef[0].1 = ["1".into(), "1".into(), "3".into(), "4".into()];
        let at = georef_marks(&app)[0].image.expect("the point is on the image");
        let screen = to_screen(at).unwrap();
        assert_eq!(georef_mark_at(&app, screen + egui::vec2(4.0, -4.0), to_screen), Some((0, false)));
        assert_eq!(georef_mark_at(&app, screen + egui::vec2(30.0, 0.0), to_screen), None);
        // Let go on the first pixel (its place is 0.25, 0.75).
        georef_move_mark(&mut app, 0, rustgis_engine::geom::Coord::new(0.25, 0.75));
        assert_eq!(&app.workflow.georef[0].1[..2], ["0.5".to_string(), "0.5".to_string()]);
        assert!(app.workflow.error.is_none(), "{:?}", app.workflow.error);
        // Off the image the row stays and the reason shows.
        georef_move_mark(&mut app, 0, rustgis_engine::geom::Coord::new(5.0, 5.0));
        assert_eq!(&app.workflow.georef[0].1[..2], ["0.5".to_string(), "0.5".to_string()]);
        assert!(app.workflow.error.is_some());
        // The map point (the square) is grabbed too, away from the image point, and let go it gives the row's x and y.
        let map = georef_marks(&app)[0].map.expect("the row's map point");
        let square = to_screen(map).unwrap();
        assert_eq!(georef_mark_at(&app, square + egui::vec2(3.0, 3.0), to_screen), Some((0, true)));
        georef_move_map_mark(&mut app, 0, rustgis_engine::geom::Coord::new(7.0, 8.0));
        let cells = app.workflow.georef[0].1.clone();
        assert_eq!(&cells[..2], ["0.5".to_string(), "0.5".to_string()], "its image point stays");
        assert!(
            (cells[2].parse::<f64>().unwrap() - 7.0).abs() < 1e-6 && (cells[3].parse::<f64>().unwrap() - 8.0).abs() < 1e-6,
            "{cells:?}"
        );
        assert!(app.workflow.error.is_none(), "{:?}", app.workflow.error);
        // A place the table's system can't hold leaves the row and says so.
        app.workflow.georef_table_crs = Some(rustgis_engine::data::raster::Crs::WebMercator);
        georef_move_map_mark(&mut app, 0, rustgis_engine::geom::Coord::new(0.0, 89.9));
        assert_eq!(app.workflow.georef[0].1, cells);
        assert!(app.workflow.error.is_some());
    }

    /// #5493: two marks at the same distance from the pointer go to the image mark, also when the map mark is an earlier
    /// row's (rows are offered in order, and the first of equals would win).
    #[test]
    fn a_tie_between_rows_goes_to_the_image_mark() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        type_points(&mut app);
        app.workflow.georef.push((true, ["1".into(), "1".into(), "7".into(), "8".into()]));
        let to_screen = |c: rustgis_engine::geom::Coord| Some(egui::pos2(c.x as f32 * 100.0, c.y as f32 * 100.0));
        let image = georef_marks(&app)[1].image.expect("row 2's point is on the image");
        // Row 1's map point sits exactly where row 2's image point is drawn.
        app.workflow.georef[0].1 = ["1".into(), "2".into(), image.x.to_string(), image.y.to_string()];
        let marks = georef_marks(&app);
        assert_eq!(marks[0].map, Some(image), "row 1's map point is where row 2's image point is");
        assert_eq!(georef_mark_at(&app, to_screen(image).unwrap(), to_screen), Some((1, false)));
    }

    /// Two typed rows on the 2 × 2 scan, and a screen where a degree is 100 pixels: the places of row 1's marks and row 2's.
    fn two_rows_on_screen(app: &mut RustGisApp) -> (fn(rustgis_engine::geom::Coord) -> Option<egui::Pos2>, [egui::Pos2; 4]) {
        fn to_screen(c: rustgis_engine::geom::Coord) -> Option<egui::Pos2> {
            Some(egui::pos2(c.x as f32 * 100.0, c.y as f32 * 100.0))
        }
        let (a, _) = two_rasters(app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        type_points(app);
        app.workflow.georef[0].1 = ["0.5".into(), "0.5".into(), "3".into(), "4".into()];
        app.workflow.georef.push((true, ["1.5".into(), "1.5".into(), "7".into(), "8".into()]));
        let marks = georef_marks(app);
        let at = |m: Option<rustgis_engine::geom::Coord>| to_screen(m.expect("drawn")).unwrap();
        let places = [at(marks[0].image), at(marks[0].map), at(marks[1].image), at(marks[1].map)];
        (to_screen, places)
    }

    /// A click at `at`: the mark under it, as the map finds it, and what the click does with it.
    fn click_mark(app: &mut RustGisApp, at: egui::Pos2, to_screen: impl Fn(rustgis_engine::geom::Coord) -> Option<egui::Pos2>) -> bool {
        let hit = georef_mark_at(app, at, to_screen);
        georef_click_mark(app, hit)
    }

    /// The pointer at `at` (`None`: off the map).
    fn hover_mark(app: &mut RustGisApp, at: Option<egui::Pos2>, to_screen: impl Fn(rustgis_engine::geom::Coord) -> Option<egui::Pos2>) {
        let hit = at.and_then(|at| georef_mark_at(app, at, to_screen));
        georef_set_hover(app, hit);
    }

    /// #5794: a click on a mark selects its row; a click on the empty map leaves the selection; another mark takes it.
    #[test]
    fn a_click_on_a_mark_selects_its_row_and_only_another_mark_changes_it() {
        let mut app = RustGisApp::with_sample();
        let (to_screen, [image1, map1, image2, _]) = two_rows_on_screen(&mut app);
        assert_eq!(app.workflow.georef_selected, None);
        assert!(!click_mark(&mut app, egui::pos2(-500.0, -500.0), to_screen), "the empty map is not a mark");
        assert_eq!(app.workflow.georef_selected, None);
        assert!(click_mark(&mut app, image2 + egui::vec2(3.0, 0.0), to_screen));
        assert_eq!(app.workflow.georef_selected, Some(1));
        assert!(!click_mark(&mut app, egui::pos2(-500.0, -500.0), to_screen));
        assert_eq!(app.workflow.georef_selected, Some(1), "a click on nothing keeps the selection");
        // The map mark of a row selects the row as its image mark does.
        assert!(click_mark(&mut app, map1, to_screen));
        assert_eq!(app.workflow.georef_selected, Some(0));
        assert!(click_mark(&mut app, image1, to_screen));
        assert_eq!(app.workflow.georef_selected, Some(0));
    }

    /// #5794: while a pick (Pick on Map, or a row's Edit) waits for its clicks the click is the pick's: nothing is selected.
    #[test]
    fn a_click_that_a_pick_waits_for_selects_nothing() {
        let mut app = RustGisApp::with_sample();
        let (to_screen, [image1, ..]) = two_rows_on_screen(&mut app);
        georef_toggle_edit(&mut app.workflow, 1);
        assert!(!click_mark(&mut app, image1, to_screen), "the edit's click places the point");
        assert_eq!(app.workflow.georef_selected, None);
        georef_end_edit(&mut app.workflow);
        app.workflow.pick = Some(Pick { purpose: GCP_PURPOSE, needed: 2, points: Vec::new() });
        assert!(!click_mark(&mut app, image1, to_screen), "Pick on Map's click adds a row");
        assert_eq!(app.workflow.georef_selected, None);
        app.workflow.pick = None;
        assert!(click_mark(&mut app, image1, to_screen));
    }

    /// #5794: the selection follows its row when an earlier one is removed, goes with its own row, and Esc ends it.
    #[test]
    fn the_selection_follows_its_row_and_ends_with_it_or_with_esc() {
        let mut app = RustGisApp::with_sample();
        let (_to_screen, _) = two_rows_on_screen(&mut app);
        app.workflow.georef.push((true, ["1".into(), "1".into(), "5".into(), "6".into()]));
        app.workflow.georef.push((true, ["1".into(), "1".into(), "6".into(), "7".into()]));
        let w = &mut app.workflow;
        w.georef_selected = Some(2);
        w.georef.remove(0);
        georef_selected_after_removal(w, Some(0));
        assert_eq!(w.georef_selected, Some(1), "an earlier row's removal moves it up");
        w.georef.remove(2);
        georef_selected_after_removal(w, Some(2));
        assert_eq!(w.georef_selected, Some(1), "a later row's removal changes nothing");
        w.georef.remove(1);
        georef_selected_after_removal(w, Some(1));
        assert_eq!(w.georef_selected, None, "its own row's removal ends it");
        w.georef_selected = Some(0);
        georef_end_edit_and_selection(w);
        assert_eq!(w.georef_selected, None, "Esc ends it");
    }

    /// #5794: Esc is the shortcut of the Explore tool, and any tool chosen ends the selection as it ends a row's Edit.
    #[test]
    fn choosing_a_tool_ends_the_selection() {
        let mut app = RustGisApp::with_sample();
        let _ = two_rows_on_screen(&mut app);
        app.workflow.georef_selected = Some(1);
        app.run("tool.set", json!({"tool": "select"})).unwrap();
        assert_eq!(app.workflow.georef_selected, None);
    }

    /// #5794: a selection ends with the table it belongs to: an emptied table, another project.
    #[test]
    fn the_selection_ends_with_its_table() {
        let mut app = RustGisApp::with_sample();
        let _ = two_rows_on_screen(&mut app);
        georef_claim(&mut app);
        app.workflow.georef_selected = Some(1);
        georef_claim(&mut app);
        assert_eq!(app.workflow.georef_selected, Some(1), "a claim over the same table keeps it");
        app.workflow.georef.clear();
        georef_claim(&mut app);
        assert_eq!(app.workflow.georef_selected, None, "an emptied table");
        type_points(&mut app);
        app.workflow.georef_selected = Some(0);
        app.run("project.new", json!({"name": "Fresh"})).unwrap();
        georef_claim(&mut app);
        assert_eq!(app.workflow.georef_selected, None, "another project");
    }

    /// #5794: a selection belongs to the layer the table was typed for: choosing another raster over a blank row ends it.
    #[test]
    fn choosing_another_layer_ends_the_selection_over_a_blank_row() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        app.workflow.georef.push((true, Default::default()));
        georef_claim(&mut app);
        app.workflow.georef_selected = Some(0);
        georef_layer_picked(&mut app, "scan B");
        assert_eq!(app.workflow.georef_selected, None);
    }

    /// #5794: the layer a blank row was typed for removed, the pane takes another raster: the selection does not follow.
    #[test]
    fn the_selection_ends_when_the_pane_takes_another_layer_for_a_blank_row() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        app.workflow.georef.push((true, Default::default()));
        georef_claim(&mut app);
        app.workflow.georef_selected = Some(0);
        app.session.map_mut().remove_layers(&[a]);
        app.workflow.layer = "scan B".into();
        georef_claim(&mut app);
        assert_eq!(app.workflow.georef_selected, None);
    }

    /// #5794: a table with no raster still has its map marks: a claim that finds no owner keeps their selection.
    #[test]
    fn the_selection_stays_while_the_table_has_no_owner() {
        let mut app = RustGisApp::with_sample();
        app.workflow.georef.push((true, ["".into(), "".into(), "3".into(), "4".into()]));
        app.workflow.layer.clear();
        georef_claim(&mut app);
        assert_eq!(app.workflow.georef_owner, None);
        app.workflow.georef_selected = Some(0);
        georef_claim(&mut app);
        assert_eq!(app.workflow.georef_selected, Some(0));
    }

    /// #5794: the rows of a table with no layer are the same rows when a raster arrives: the selection stays.
    #[test]
    fn the_selection_stays_when_a_table_without_a_layer_gets_one() {
        let mut app = RustGisApp::with_sample();
        app.workflow.georef.push((true, ["".into(), "".into(), "3".into(), "4".into()]));
        app.workflow.layer.clear();
        georef_claim(&mut app);
        app.workflow.georef_selected = Some(0);
        let (a, _) = two_rasters(&mut app);
        app.workflow.layer = app.session.map().layer(a).unwrap().name.clone();
        georef_claim(&mut app);
        assert!(app.workflow.georef_owner.is_some());
        assert_eq!(app.workflow.georef_selected, Some(0));
    }

    /// #5794: opening the section on a raster empties a table that had no layer, and its selection with it, at once.
    #[test]
    fn opening_the_section_on_a_raster_empties_the_selection_with_the_rows() {
        let mut app = RustGisApp::with_sample();
        app.workflow.georef.push((true, ["".into(), "".into(), "3".into(), "4".into()]));
        app.workflow.layer.clear();
        georef_claim(&mut app);
        app.workflow.georef_selected = Some(0);
        let (a, _) = two_rasters(&mut app);
        let key = key_of(&app, a);
        show_georeference(&mut app, key).unwrap();
        assert!(app.workflow.georef.is_empty());
        assert_eq!(app.workflow.georef_selected, None);
    }

    /// A scan laid over [10, 20, 14, 22] with no coordinates of its own, as opening one lays it.
    fn a_scan(app: &mut RustGisApp) -> u32 {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.025, pixel_height: -0.05 };
        let mut r = Raster::new("page", 40, 20, vec![vec![0.0; 800]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        r.georeferenced = false;
        r.place([10.0, 20.0, 14.0, 22.0]).unwrap();
        let mut layer = rustgis_engine::map::RasterLayer::from_path(r, "page.tif");
        layer.placement = Some([10.0, 20.0, 14.0, 22.0]);
        app.session.map_mut().add_raster("page", layer)
    }

    /// #5932: on a turned scan a click is taken back through the turn to the file's pixel drawn there, and a table row's image
    /// point is drawn where that pixel is on the turned picture: marks and picks agree with what the map shows.
    #[test]
    fn a_turned_scan_is_picked_and_marked_through_its_turn() {
        let mut app = RustGisApp::with_sample();
        let png = crate::georefscan::TEST_SCAN_PNG;
        app.session.run("layer.addDataBytes", &json!({"fileName": "plate.png", "data": png})).unwrap();
        let id = app.session.map().layer_by_name("plate").unwrap().id;
        app.session.run("raster.moveScan", &json!({"layer": id, "extent": [0.0, 0.0, 4.0, 4.0], "turn": 90})).unwrap();
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        // A quarter turn clockwise takes the file's top left corner to the top right: a click there is near pixel (0, 0).
        let (col, row) = image_position(&mut app, rustgis_engine::geom::Coord::new(3.7, 3.7)).unwrap();
        assert!(col < 1.0 && row < 1.0, "({col}, {row})");
        let (col, row) = image_position(&mut app, rustgis_engine::geom::Coord::new(3.7, 0.3)).unwrap();
        assert!(col > 3.0 && row < 1.0, "the bottom right is the file's top right: ({col}, {row})");
        assert!(image_position(&mut app, rustgis_engine::geom::Coord::new(9.0, 9.0)).is_err(), "off the picture");
        // The row's image point is drawn where that click was.
        app.workflow.georef = vec![(true, ["0.5".to_string(), "0.5".to_string(), "3.7".to_string(), "3.7".to_string()])];
        georef_claim(&mut app);
        let marks = georef_marks(&app);
        let at = marks.first().and_then(|m| m.image).expect("the image point is drawn");
        assert!(at.x > 3.2 && at.y > 3.2, "{at:?}");
    }

    /// #5932: a project file is hostile: a `turn` it holds outside 0-360 (1e300) is read as the angle it means, so the outline and the
    /// handle are drawn at finite places and the scan can be grabbed.
    #[test]
    fn a_hand_edited_turn_is_read_as_its_angle() {
        let mut app = RustGisApp::with_sample();
        let scan = a_scan(&mut app);
        for stored in [1e300, 400.0, -5.0] {
            app.session.map_mut().layer_mut(scan).unwrap().raster.as_mut().unwrap().turn = Some(stored);
            app.run_ui("ui.georeference", &json!({"layer": scan})).unwrap();
            let read = georef_scan_turn(&app);
            assert_eq!(read, rustgis_engine::cmd::imagery::turn_degrees(stored), "{stored}");
            assert!((0.0..360.0).contains(&read));
            let quad = [egui::pos2(0.0, 10.0), egui::pos2(10.0, 10.0), egui::pos2(10.0, 0.0), egui::pos2(0.0, 0.0)];
            assert!(crate::georefscan::turned(quad, read).iter().all(|p| p.x.is_finite() && p.y.is_finite()), "{stored}");
        }
    }

    /// #5932: the Turn field takes degrees (a comma is a decimal point), turns nothing for what isn't a number, and writes nothing
    /// for the turn the scan already has.
    #[test]
    fn the_turn_field_takes_degrees_and_refuses_the_rest() {
        let mut app = RustGisApp::with_sample();
        let scan = a_scan(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": scan})).unwrap();
        georef_turn_typed(&mut app, "30");
        assert_eq!(app.workflow.error, None, "off until Move Scan is on: nothing is asked");
        georef_toggle_move(&mut app);
        let revision = app.session.revision;
        for bad in ["", "x", "30°", "1e999", "NaN", "inf"] {
            app.workflow.error = None;
            georef_turn_typed(&mut app, bad);
            assert!(app.workflow.error.is_some(), "{bad:?}");
            assert_eq!(app.session.revision, revision, "{bad:?}: nothing was done");
        }
        // A number typed after what wasn't one takes the error off, even when it asks for the turn the scan has.
        georef_turn_typed(&mut app, "x");
        assert!(app.workflow.error.is_some());
        georef_turn_typed(&mut app, "0");
        assert_eq!(app.workflow.error, None);
        // A number typed takes off the field's own message only: the error of another action stays up.
        app.workflow.error = Some("Apply Control Points: a blank cell".into());
        georef_turn_typed(&mut app, "0");
        assert_eq!(app.workflow.error.as_deref(), Some("Apply Control Points: a blank cell"));
        app.workflow.error = None;
        // The turn the scan has already (none is 0, and 360 is none) writes nothing.
        for same in ["0", " 0 ", "360", "-720", "0,0", "-1e-16"] {
            app.workflow.error = None;
            georef_turn_typed(&mut app, same);
            assert_eq!((app.workflow.error.clone(), app.session.revision), (None, revision), "{same:?}");
        }
        // An angle typed and not applied is dropped when the handle moves the scan: the field shows what the scan has.
        app.workflow.georef_turn = Some("45".into());
        georef_move_scan_to(&mut app, scan, [0.0, 0.0, 1.0, 1.0], 90.0);
        assert_eq!(app.workflow.georef_turn, None);
        // A turn is asked of the engine: its file is not here, so the engine's own error stands, not the field's.
        app.workflow.error = None;
        georef_turn_typed(&mut app, "12,5");
        let error = app.workflow.error.as_deref().expect("the engine was asked and could not read the file");
        assert!(!error.contains("number of degrees"), "{error}");
    }

    /// #5876: Move Scan is for a scan laid over the map, and it is on for the section's scan only while the section shows it.
    #[test]
    fn move_scan_is_for_a_scan_and_ends_with_what_it_needs() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        assert!(georef_scan_movable(&app).is_none(), "a raster with its own coordinates is not moved");
        let scan = a_scan(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": scan})).unwrap();
        let (id, _, bbox) = georef_scan_movable(&app).expect("a scan laid over the map");
        assert_eq!((id, bbox), (scan, [10.0, 20.0, 14.0, 22.0]));
        assert!(georef_move_active(&app).is_none(), "off until the toggle is pressed");
        georef_toggle_move(&mut app);
        assert_eq!(georef_move_active(&app), Some((scan, [10.0, 20.0, 14.0, 22.0])));
        georef_toggle_move(&mut app);
        assert!(georef_move_active(&app).is_none(), "the toggle again");

        // Another section, the pane closed, a pick waiting, the layer changed: each ends it.
        let ends: [fn(&mut RustGisApp); 4] = [
            |app| app.workflow.section = "rasterFunctions",
            |app| app.ui.right = None,
            |app| app.workflow.pick = Some(Pick { purpose: GCP_PURPOSE, needed: 2, points: Vec::new() }),
            |app| georef_layer_picked(app, "scan A"),
        ];
        for end in ends {
            app.run_ui("ui.georeference", &json!({"layer": scan})).unwrap();
            georef_toggle_move(&mut app);
            assert!(georef_move_active(&app).is_some());
            end(&mut app);
            georef_move_settle(&mut app);
            assert!(georef_move_active(&app).is_none() && app.workflow.georef_move.is_none());
            app.workflow.pick = None;
        }
        // Choosing a tool ends it.
        app.run_ui("ui.georeference", &json!({"layer": scan})).unwrap();
        georef_toggle_move(&mut app);
        app.run("tool.set", json!({"tool": "measure"})).unwrap();
        assert!(app.workflow.georef_move.is_none());
    }

    /// #5876: Move Scan takes the Explore tool (a drag off the scan is a box with Select and the tool's own with Measure), and
    /// works on the flat map facing north and looking straight down only: on a globe, a turned or a tilted map the box on the
    /// screen is not the box in degrees.
    #[test]
    fn move_scan_chooses_a_dragging_tool_and_needs_the_flat_map() {
        let mut app = RustGisApp::with_sample();
        let scan = a_scan(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": scan})).unwrap();
        for tool in ["measure", "select"] {
            georef_move_settle(&mut app);
            app.workflow.georef_move = None;
            app.run("tool.set", json!({"tool": tool})).unwrap();
            georef_toggle_move(&mut app);
            assert_eq!(app.session.tool, rustgis_engine::Tool::Explore, "{tool}: the toggle chooses the tool that pans");
            assert!(georef_move_active(&app).is_some(), "{tool}");
        }
        app.session.map_mut().camera.pitch = 30.0;
        assert!(georef_move_active(&app).is_none(), "tilted");
        georef_move_settle(&mut app);
        assert!(app.workflow.georef_move.is_none());
        app.session.map_mut().camera.pitch = 0.0;
        app.session.map_mut().camera.bearing = 15.0;
        assert!(georef_move_active(&app).is_none(), "turned");
        app.session.map_mut().camera.bearing = 0.0;
        georef_toggle_move(&mut app);
        assert!(georef_move_active(&app).is_some());
        app.session.map_mut().projection = rustgis_engine::map::Projection::Globe;
        assert!(georef_move_active(&app).is_none(), "a globe");
        // Another flat projection bends meridians or parallels: two corners would not give back the box the preview shows.
        for code in ["robinson", "EPSG:32613"] {
            app.session.map_mut().projection = rustgis_engine::map::Projection::Custom(code.into());
            assert!(georef_move_active(&app).is_none(), "{code}");
        }
        app.session.map_mut().projection = rustgis_engine::map::Projection::Engineering;
        assert!(georef_move_active(&app).is_none(), "a local plane");
        app.session.map_mut().projection = rustgis_engine::map::Projection::WebMercator;
        assert!(georef_move_active(&app).is_some(), "Web Mercator again");
    }

    /// #5876: a pick or a row's Edit that waits for clicks is ended by turning Move Scan on, and a pick or an Edit turns it off:
    /// a drag never competes with placing a point.
    #[test]
    fn move_scan_and_a_pick_never_wait_together() {
        let mut app = RustGisApp::with_sample();
        let scan = a_scan(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": scan})).unwrap();
        type_points(&mut app);
        georef_toggle_edit(&mut app.workflow, 0);
        assert!(app.workflow.pick.is_some() && app.workflow.georef_edit.is_some());
        georef_toggle_move(&mut app);
        assert!(app.workflow.pick.is_none() && app.workflow.georef_edit.is_none(), "Move Scan ends the Edit");
        assert!(georef_move_active(&app).is_some());
        georef_toggle_edit(&mut app.workflow, 0);
        assert!(app.workflow.georef_move.is_none(), "an Edit ends Move Scan");
    }

    /// #5794: the rows emphasised are the hovered row, the row of the hovered mark and the selected one; none outside the
    /// section, where no mark is drawn, and never a row that is not there.
    #[test]
    fn emphasis_is_the_hovered_row_and_mark_and_the_selected_row_while_the_marks_show() {
        let mut app = RustGisApp::with_sample();
        let (to_screen, [image1, _, _, map2]) = two_rows_on_screen(&mut app);
        assert!(georef_emphasis(&app).is_empty());
        app.workflow.georef_hover_row = Some(1);
        assert_eq!(georef_emphasis(&app), [1], "a hovered row");
        app.workflow.georef_hover_row = None;
        hover_mark(&mut app, Some(image1), to_screen);
        assert_eq!(georef_emphasis(&app), [0], "a hovered mark");
        hover_mark(&mut app, Some(map2), to_screen);
        assert_eq!(georef_emphasis(&app), [1]);
        hover_mark(&mut app, Some(egui::pos2(-500.0, -500.0)), to_screen);
        assert!(georef_emphasis(&app).is_empty(), "the pointer left the mark");
        app.workflow.georef_selected = Some(0);
        app.workflow.georef_hover_row = Some(1);
        assert_eq!(georef_emphasis(&app), [0, 1]);
        app.workflow.georef_selected = Some(9);
        app.workflow.georef_hover_row = Some(9);
        assert!(georef_emphasis(&app).is_empty(), "no row, no emphasis");
        app.workflow.georef_selected = Some(0);
        app.ui.right = None;
        assert!(georef_emphasis(&app).is_empty(), "the marks don't show");
        // And a pointer that is on no map clears the mark hover (the map isn't under it).
        app.ui.right = Some(crate::RightPane::Workflows);
        hover_mark(&mut app, None, to_screen);
        assert_eq!(app.workflow.georef_hover_mark, None);
    }

    /// #5625: a new project (or an opened one) has not the map the points were typed for: the table goes with it, where a
    /// layer removed from a map that stays keeps the points, with the notice that their layer is gone.
    #[test]
    fn a_new_project_empties_the_georeference_table() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        type_points(&mut app);
        app.run("layer.remove", json!({"layer": a})).unwrap();
        georef_claim(&mut app);
        assert!(has_typed_points(&app.workflow), "a removed layer keeps its points");
        app.run("project.new", json!({"name": "Fresh"})).unwrap();
        // A job landed in the new project before the pane's first draw: its result is not this reset's to clear.
        app.workflow.result = Some(json!({"landed": true}));
        georef_claim(&mut app);
        assert_eq!(app.workflow.result, Some(json!({"landed": true})));
        assert!(app.workflow.georef.is_empty(), "{:?}", app.workflow.georef);
        assert!(app.workflow.georef_owner.is_none() && app.workflow.georef_gone.is_none());
        assert!(app.workflow.georef_table_crs.is_none());
        assert!(app.workflow.layer.is_empty(), "{:?}: the closed project's layer name isn't kept", app.workflow.layer);
        assert!(
            app.session.notices.iter().any(|n| n.text.contains("Dropped 1 typed control point(s) of the closed project")),
            "{:?}",
            app.session.notices
        );
        // A layer picked since, in the new project, stays: the name goes once per project change.
        app.workflow.layer = "picked".into();
        forget_other_projects_points(&mut app);
        assert_eq!(app.workflow.layer, "picked");
    }

    /// #5625: the notice of dropped typed points is for typed points only: a table with nothing typed (none, or blank rows)
    /// goes with the project without a word.
    #[test]
    fn a_project_change_over_a_table_with_nothing_typed_says_nothing() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        georef_claim(&mut app);
        app.workflow.georef.push((true, Default::default()));
        let said = |app: &RustGisApp| app.session.notices.iter().any(|n| n.text.contains("typed control point"));
        app.run("project.new", json!({"name": "Fresh"})).unwrap();
        georef_claim(&mut app);
        assert!(app.workflow.georef.is_empty());
        assert!(!said(&app), "{:?}", app.session.notices);
    }

    /// #5625: the section opened on a scan of a new project, with the pane not drawn since, doesn't ask about the old
    /// project's rows.
    #[test]
    fn opening_the_section_in_a_new_project_asks_nothing_about_the_old_points() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        type_points(&mut app);
        app.run("project.new", json!({"name": "Fresh"})).unwrap();
        let (b, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": b})).unwrap();
        assert!(app.workflow.georef_replace.is_none(), "no question about the closed project's rows");
        assert!(app.workflow.georef.is_empty(), "{:?}", app.workflow.georef);
    }

    /// #5625: deleting the map the points were typed for is not a new project: the points stay, with the notice that their
    /// layer is gone, and Undo brings the map back with them.
    #[test]
    fn deleting_the_map_of_the_points_keeps_them() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        type_points(&mut app);
        let home = app.session.map().name.clone();
        app.run("map.new", json!({"name": "Other"})).unwrap();
        georef_claim(&mut app);
        app.run("map.remove", json!({"name": home})).unwrap();
        georef_claim(&mut app);
        assert!(has_typed_points(&app.workflow), "{:?}", app.workflow.georef);
        assert!(georef_target(&app).is_err(), "their layer is gone");
    }

    /// #5625: a fitted scan's own points come back into an empty table, in their system and with their transformation, and
    /// not over points already typed.
    #[test]
    fn a_fitted_scans_points_can_be_loaded_back_into_an_empty_table() {
        let (mut app, id, dir) = fitted_plate("load-saved");
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        // A point saved as 0 (a command, a script) is off, as the engine reads it.
        app.session.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().georef.as_mut().unwrap()["points"][1]
            .as_array_mut()
            .unwrap()
            .push(json!(0));
        let (rows, crs, label) = georef_saved_rows(&app).expect("the fit holds its points");
        assert!(rows[0].0 && !rows[1].0, "{rows:?}");
        assert_eq!((rows.len(), crs), (4, Crs::LonLat));
        georef_load_saved(&mut app);
        assert_eq!(app.workflow.georef, rows);
        assert_eq!(app.workflow.georef_owner, georef_active_raster(&app).map(|l| (app.session.map().instance_id(), l.instance_id())));
        assert!(app.workflow.georef_owner.is_some());
        assert_eq!(app.workflow.transform, label);
        assert_eq!(app.workflow.georef_table_crs, Some(Crs::LonLat));
        refresh_kept_fit(&mut app);
        assert!(georef_marks(&app).iter().all(|m| m.image.is_some() && m.map.is_some()), "every loaded point is drawn on both");
        // The engine's own names for a transformation and a number for the system are read as it reads them.
        {
            let layer = app.session.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap();
            let saved = layer.georef.as_mut().unwrap();
            saved["transform"] = json!("Helmert");
            saved["pointsCrs"] = json!(4326);
        }
        assert_eq!(georef_saved_rows(&app).map(|(_, crs, label)| (crs, label)), Ok((Crs::LonLat, "Similarity")));
        // A saved fit the table can't hold says why, and loads nothing (not a table with fewer points than the fit).
        app.session.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().georef.as_mut().unwrap()["points"][2] = json!(["x", 1, 2, 3]);
        assert!(georef_saved_rows(&app).is_err());
        let kept = app.workflow.georef.clone();
        app.workflow.georef.clear();
        georef_load_saved(&mut app);
        assert!(
            app.workflow.georef.is_empty() && app.workflow.error.as_deref().is_some_and(|e| e.contains("aren't readable")),
            "{:?}",
            app.workflow.error
        );
        app.workflow.georef = kept;
        // Typed points are not replaced.
        app.workflow.georef[0].1[2] = "11".into();
        let typed = app.workflow.georef.clone();
        georef_load_saved(&mut app);
        assert_eq!(app.workflow.georef, typed);
        std::fs::remove_dir_all(dir).ok();
    }

    /// #5493: a fit that can't be made again keeps its reason, so the pane can say why no image point is drawn.
    #[test]
    fn a_fit_that_cant_be_made_again_says_why_its_marks_are_not_drawn() {
        let (mut app, id, dir) = fitted_plate("kept-unmade");
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        refresh_kept_fit(&mut app);
        assert!(app.workflow.georef_kept.as_ref().is_some_and(|k| k.2.is_ok()));
        app.session.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().georef.as_mut().unwrap()["sourceSize"] = json!(null);
        app.session.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().georef.as_mut().unwrap()["sourceFileSize"] = json!(null);
        refresh_kept_fit(&mut app);
        let why = app.workflow.georef_kept.as_ref().and_then(|k| k.2.as_ref().err().cloned()).expect("the reason is kept");
        assert!(why.contains("size of its picture"), "{why}");
        app.workflow.georef.push((true, ["10".into(), "5".into(), "10.1".into(), "49.95".into()]));
        assert!(georef_marks(&app).iter().all(|m| m.image.is_none()), "no image point without the fit");
        std::fs::remove_dir_all(dir).ok();
    }

    /// #5493: on a fitted scan an image point is drawn where the kept fit shows its pixel (not from the last Apply's
    /// residuals), so a row typed or picked since still has its mark to drag; the red line needs the residuals.
    #[test]
    fn a_fitted_scans_image_points_are_drawn_where_its_kept_fit_shows_them() {
        let (mut app, id, dir) = fitted_plate("kept-marks");
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        refresh_kept_fit(&mut app);
        // Pixel (10, 5) is at (10.1, 49.95); the second row, on the same map point, is another pixel.
        app.workflow.georef.push((true, ["10".into(), "5".into(), "10.1".into(), "49.95".into()]));
        app.workflow.georef.push((false, ["20".into(), "10".into(), "10.2".into(), "49.9".into()]));
        let marks = georef_marks(&app);
        let at = |n: usize| marks[n].image.expect("a mark");
        assert!((at(0).x - 10.1).abs() < 1e-6 && (at(0).y - 49.95).abs() < 1e-6, "{marks:?}");
        assert!((at(1).x - 10.2).abs() < 1e-6 && (at(1).y - 49.9).abs() < 1e-6, "a row switched off is placed too");
        assert!(marks.iter().all(|m| m.fitted.is_none()), "no residuals, no line");
        // With the residuals of this table the line shows, from the map point to the fit's place.
        held_fit(&mut app, json!({"residuals": [{"pixels": [0.5, 0.5], "map": [0.25, 0.25]}, null]}));
        assert!(georef_marks(&app)[0].fitted.is_some());
        // Another saved fit is made again, and a layer with none has no kept fit.
        let before = app.workflow.georef_kept.clone().map(|(i, v, _)| (i, v));
        app.session.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().georef.as_mut().unwrap()["transform"] = json!("similarity");
        refresh_kept_fit(&mut app);
        assert_ne!(app.workflow.georef_kept.clone().map(|(i, v, _)| (i, v)), before);
        app.session.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().georef = None;
        refresh_kept_fit(&mut app);
        assert!(app.workflow.georef_kept.is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// #5324: the map points need no scan, so they stay when the layer is gone and only the image points are left out.
    #[test]
    fn the_map_points_stay_when_the_scan_is_gone() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        type_points(&mut app);
        assert_eq!(georef_marks(&app).iter().filter(|m| m.image.is_some()).count(), 1);
        app.session.map_mut().remove_layers(&[a]);
        let marks = georef_marks(&app);
        assert_eq!((marks.len(), marks[0].image, marks[0].map.is_some()), (1, None, true));
    }

    /// #5324: a table in an Earth system on a map of another body is refused by Pick and Apply, and not drawn either.
    #[test]
    fn no_marks_are_drawn_while_the_tables_system_is_of_another_body() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        app.workflow.transform = "Affine".into();
        request_points_crs(&mut app, Crs::Epsg(32613));
        app.workflow.georef.push(typed_madrid());
        georef_crs_settle(&mut app);
        assert!(!georef_marks(&app).is_empty());
        app.session.map_mut().body = "mars".into();
        assert!(georef_entry_error(&app).is_some());
        assert!(georef_marks(&app).is_empty());
    }

    /// #5324: a geographic raster that is not a whole turn is drawn only where it lies, so its points are marked there.
    #[test]
    fn an_image_point_on_a_partial_grid_past_180_degrees_stays_on_its_scan() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut app = RustGisApp::with_sample();
        let gt = GeoTransform { origin_x: 170.0, origin_y: 10.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("strip", 20, 20, vec![vec![0.0; 400]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let id = app.session.map_mut().add_raster("strip", rustgis_engine::map::RasterLayer::from_path(r, "x.tif"));
        app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
        // Column 15.5 is 185.5° east: where the scan is drawn.
        app.workflow.georef.push((true, ["15.5", "5.5", "1", "2"].map(String::from)));
        let at = georef_marks(&app)[0].image.expect("the point is on the image");
        assert!((at.x - 185.5).abs() < 1e-9, "{at:?}");
    }

    /// #5324: residuals of another table, or of another transformation, draw no line.
    #[test]
    fn residuals_of_a_fit_the_table_no_longer_holds_draw_no_line() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        type_points(&mut app);
        held_fit(&mut app, json!({"residuals": [{"pixels": [0.5, 0.5], "map": [0.25, 0.25]}]}));
        assert!(georef_marks(&app)[0].fitted.is_some());
        // A point typed since: the fit was of other rows.
        app.workflow.georef.push((true, ["0.5", "0.5", "5", "6"].map(String::from)));
        assert!(georef_marks(&app).iter().all(|m| m.fitted.is_none()));
    }

    /// #5147: `workflow.layer` is every section's (another section's combo, or the frame that picks the first layer
    /// a section lists, changes it), so whose points the table holds is its own record: Georeference… on the layer
    /// the points were typed for keeps them from whichever section, and on another layer asks, whatever
    /// `workflow.layer` says.
    #[test]
    fn the_points_belong_to_the_layer_they_were_typed_for_not_to_whatever_the_sections_layer_is() {
        let mut app = RustGisApp::with_sample();
        let (a, b) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        type_points(&mut app);
        // To another section, whose layer list has no scan A: the frame gives it a feature layer.
        app.workflow.section = "similar";
        app.workflow.layer = "Cities".into();
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        assert_eq!((app.workflow.section, app.workflow.georef.len(), app.workflow.georef_replace), ("georeference", 1, None));
        // To a section whose combo picked scan B: the points are still scan A's, so B asks.
        app.workflow.section = "rasterFunctions";
        app.workflow.layer = "scan B".into();
        app.run_ui("ui.georeference", &json!({"layer": b})).unwrap();
        let map = app.session.map().instance_id();
        let key_b = key_of(&app, b);
        assert_eq!((app.workflow.georef.len(), app.workflow.georef_replace), (1, Some(key_b)));
        // The map changed (or the project was replaced) while it waits: ids repeat there, so it is dropped.
        app.workflow.georef_replace = Some((map + 1, key_b.1));
        let mut h = question(app);
        h.run();
        assert!(h.state().workflow.georef_replace.is_none(), "another map's layer isn't asked about");
        // The layer asked about is removed and a new raster takes its name: not moved to it.
        let app = h.state_mut();
        app.workflow.georef_replace = Some(key_b);
        app.session.map_mut().remove_layers(&[b]);
        let (_, c) = two_rasters(app);
        assert_ne!(b, c);
        h.run();
        assert!(h.state().workflow.georef_replace.is_none(), "the layer asked about is gone");
        assert_eq!(h.state().workflow.georef.len(), 1);
    }

    /// #5147: the points stay with their layer when another section, or the frame that picks a section's first
    /// layer, changes the shared `workflow.layer`; a removed owner never silently reassigns typed points to another
    /// raster (remaining or same-name replacement) across a pane frame.
    #[test]
    fn the_section_shows_the_layer_the_points_were_typed_for() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut app = RustGisApp::with_sample();
        let (a, b) = two_rasters(&mut app);
        let key_a = key_of(&app, a);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        type_points(&mut app);
        app.workflow.layer = "scan B".into();
        georef_claim(&mut app);
        assert_eq!((app.workflow.layer.as_str(), app.workflow.georef.len()), ("scan A", 1));
        let rows = app.workflow.georef.clone();
        app.workflow.result = Some(json!({"rmse": 0.1}));
        app.workflow.error = Some("old error".into());
        app.workflow.georef_fit = Some(("scan A".into(), GEOREF_DEFAULT.into(), rows.clone()));
        #[cfg(not(target_arch = "wasm32"))]
        let request = app.workflow.georef_request;
        let home = app.session.map().name.clone();
        app.run("map.new", json!({"name": "Other"})).unwrap();
        georef_claim(&mut app);
        assert_eq!(app.workflow.layer, "");
        assert_eq!(app.workflow.result, Some(json!({"rmse": 0.1})));
        assert_eq!(app.workflow.error.as_deref(), Some("old error"));
        assert_eq!(app.workflow.georef_fit.as_ref().map(|(_, _, rows)| rows.len()), Some(1));
        #[cfg(not(target_arch = "wasm32"))]
        assert_eq!(app.workflow.georef_request, request, "a running fit still lands while its map is inactive");
        app.run("map.activate", json!({"name": home})).unwrap();
        georef_claim(&mut app);
        assert_eq!(app.workflow.layer, "scan A");
        assert_eq!(app.workflow.result, Some(json!({"rmse": 0.1})));
        assert_eq!(app.workflow.georef_fit.as_ref().map(|(_, _, rows)| rows.len()), Some(1));
        // Removing the owner while scan B remains does not reassign typed points to scan B.
        app.run("layer.remove", json!({"layer": a})).unwrap();
        app.workflow.layer = "scan B".into();
        georef_claim(&mut app);
        assert_eq!(app.workflow.layer, "");
        assert_eq!(app.workflow.georef_owner, Some(key_a));
        assert!(app.workflow.result.is_none() && app.workflow.error.is_none() && app.workflow.georef_fit.is_none());
        assert!(georef_target(&app).is_err(), "removed owner cannot target another raster");
        // A fit made from the retained points after the owner went stays on later frames.
        app.workflow.result = Some(json!({"rmse": 0.2}));
        app.workflow.error = Some("new error".into());
        app.workflow.georef_fit = Some(("scan A".into(), GEOREF_DEFAULT.into(), rows.clone()));
        georef_claim(&mut app);
        georef_claim(&mut app);
        assert_eq!(app.workflow.result, Some(json!({"rmse": 0.2})));
        assert_eq!(app.workflow.error.as_deref(), Some("new error"));
        assert_eq!(app.workflow.georef_fit.as_ref().map(|(_, _, rows)| rows.len()), Some(1));
        // Opening scan B or picking it in the combo still asks before dropping points.
        app.run_ui("ui.georeference", &json!({"layer": b})).unwrap();
        assert_eq!(app.workflow.georef_replace, Some(key_of(&app, b)));
        app.workflow.georef_replace = None;
        georef_layer_picked(&mut app, "scan B");
        assert_eq!(app.workflow.georef_replace, Some(key_of(&app, b)));
        app.workflow.georef_replace = None;
        // Adding a same-name replacement and running a pane frame still does not inherit ownership.
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let r = Raster::new("other", 2, 2, vec![vec![0.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let replacement = app.session.map_mut().add_raster("scan A", rustgis_engine::map::RasterLayer::from_path(r, "x.tif"));
        app.workflow.layer = "scan A".into();
        georef_claim(&mut app);
        assert_eq!(app.workflow.layer, "");
        assert_eq!(app.workflow.georef_owner, Some(key_a));
        app.run_ui("ui.georeference", &json!({"layer": replacement})).unwrap();
        assert_eq!(app.workflow.georef_replace, Some(key_of(&app, replacement)));
        app.workflow.georef_replace = None;
        // Undo restores the same owner instance. Removing it again is a new transition.
        app.run("edit.undo", Value::Null).unwrap();
        georef_claim(&mut app);
        assert_eq!(app.workflow.layer, "scan A");
        app.workflow.result = Some(json!({"rmse": 0.3}));
        app.workflow.error = Some("restored error".into());
        app.workflow.georef_fit = Some(("scan A".into(), GEOREF_DEFAULT.into(), rows));
        app.session.map_mut().remove_layers(&[a]);
        georef_claim(&mut app);
        assert!(app.workflow.result.is_none() && app.workflow.error.is_none() && app.workflow.georef_fit.is_none());
        assert_eq!((app.workflow.georef_owner, app.workflow.layer.as_str()), (Some(key_a), ""));
        // Deleting the rows after the owner is removed drops the earlier layer's stale result too.
        app.workflow.result = Some(json!({"rmse": 0.1}));
        app.workflow.georef.clear();
        georef_claim(&mut app);
        assert!(app.workflow.georef_owner.is_none());
        assert!(app.workflow.result.is_none(), "stale result from removed owner is cleared when rows are cleared");
    }

    /// #5147: layer ids come back after an Undo: a raster that took the id of the one the points were typed for is
    /// not their owner.
    #[test]
    fn a_raster_that_reuses_the_owners_id_does_not_inherit_the_points() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let mut app = RustGisApp::with_sample();
        let mark = app.session.map().layer_mark();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        type_points(&mut app);
        // Undo takes the layers added since out; a new raster then gets the id again.
        app.session.map_mut().restore_layers(&mark);
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let r = Raster::new("other", 2, 2, vec![vec![0.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        // Named as the owner was: a name alone doesn't make it the owner.
        let again = app.session.map_mut().add_raster("scan A", rustgis_engine::map::RasterLayer::from_path(r, "x.tif"));
        assert_eq!(again, a, "the id is reused");
        app.run_ui("ui.georeference", &json!({"layer": again})).unwrap();
        assert_eq!(app.workflow.georef_replace, Some(key_of(&app, again)), "asked, not inherited");
        assert_eq!(app.workflow.georef.len(), 1);
    }

    /// #5147: the section's own layer combo doesn't take typed points to the layer it picks unasked either: the
    /// layer shown stays and the question is raised; with none typed, the pick is simply the layer.
    #[test]
    fn the_layer_combo_asks_before_it_takes_typed_points_to_another_layer() {
        let mut app = RustGisApp::with_sample();
        let (a, b) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        let key = key_of(&app, b);
        // Nothing typed: the pick is the layer, no question, and the other layer's answer isn't shown on it.
        app.workflow.result = Some(json!({"x": 1}));
        #[cfg(not(target_arch = "wasm32"))]
        let before = app.workflow.georef_request;
        georef_layer_picked(&mut app, "scan B");
        assert!(app.workflow.result.is_none());
        #[cfg(not(target_arch = "wasm32"))]
        assert_ne!(app.workflow.georef_request, before);
        assert_eq!((app.workflow.layer.as_str(), app.workflow.georef_replace), ("scan B", None));
        georef_layer_picked(&mut app, "scan A");
        type_points(&mut app);
        // Typed: B stays unpicked and the question is raised.
        georef_layer_picked(&mut app, "scan B");
        assert_eq!((app.workflow.layer.as_str(), app.workflow.georef_replace), ("scan A", Some(key)));
        assert_eq!(app.workflow.georef.len(), 1);
        // Yes: the points go and the layer is B.
        let mut h = question(app);
        h.run();
        h.get_by_label("Discard Points").click();
        h.run();
        let app = h.state();
        assert_eq!((app.workflow.layer.as_str(), app.workflow.georef.len(), app.workflow.georef_replace), ("scan B", 0, None));
    }

    /// #5147: the points stay with the live layer they were typed for, whatever it is called: a rename doesn't ask,
    /// and duplicate names (case-insensitively, against either rasters or feature layers) are refused on open,
    /// combo pick, confirm, and target resolution.
    #[test]
    fn a_rename_keeps_the_owner_and_a_second_raster_of_the_same_name_is_refused() {
        let mut app = RustGisApp::with_sample();
        let (a, b) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        type_points(&mut app);
        app.session.map_mut().layer_mut(a).unwrap().name = "renamed".into();
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        assert_eq!((app.workflow.layer.as_str(), app.workflow.georef.len(), app.workflow.georef_replace), ("renamed", 1, None));
        // Case-insensitive duplicate raster name is refused on open and on action target resolution.
        let (twin, _) = two_rasters(&mut app);
        app.session.map_mut().layer_mut(twin).unwrap().name = "RENAMED".into();
        let error = app.run_ui("ui.georeference", &json!({"layer": twin})).unwrap_err();
        assert!(error.contains("RENAMED"), "{error}");
        assert!(georef_target(&app).is_err(), "duplicate name while open is refused before running commands");
        assert_eq!(app.workflow.georef.len(), 1);
        app.session.map_mut().remove_layers(&[twin]);
        // A raster shadowed by a feature layer (case-insensitively) is refused before asking to discard points.
        app.session.map_mut().layer_mut(b).unwrap().name = "cities".into();
        let error = app.run_ui("ui.georeference", &json!({"layer": b})).unwrap_err();
        assert!(error.contains("cities"), "{error}");
        assert!(app.workflow.georef_replace.is_none());
        assert_eq!(app.workflow.georef.len(), 1);
        // A duplicate introduced while Discard Points is up refuses without discarding the existing points.
        app.session.map_mut().layer_mut(b).unwrap().name = "unique B".into();
        app.run_ui("ui.georeference", &json!({"layer": b})).unwrap();
        let key_b = app.workflow.georef_replace.unwrap();
        app.session.map_mut().layer_mut(b).unwrap().name = "Cities".into();
        assert!(show_georeference(&mut app, key_b).is_err());
        assert!(app.workflow.georef_replace.is_none());
        assert_eq!(app.workflow.georef.len(), 1, "existing draft preserved when destination became ambiguous");
    }

    /// #5147: switching layers via the combo clears any pending GCP image click while keeping Pick on Map active,
    /// so the new raster does not inherit the previous raster's first click.
    #[test]
    fn switching_layers_via_combo_clears_pending_gcp_pick_coordinates() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        app.workflow.pick = Some(Pick { purpose: GCP_PURPOSE, needed: 2, points: vec![rustgis_engine::geom::Coord::new(0.25, 0.75)] });
        georef_pick(&mut app);
        assert!(app.workflow.georef_image.is_some());
        georef_layer_picked(&mut app, "scan B");
        assert_eq!(app.workflow.layer, "scan B");
        assert!(app.workflow.georef_image.is_none());
        let pick = app.workflow.pick.as_ref().expect("Pick on Map mode stays active");
        assert!(pick.points.is_empty(), "pending image click from scan A was cleared");
        georef_pick(&mut app);
        assert!(app.workflow.georef_image.is_none(), "scan B did not adopt scan A's click");
        // Confirmed layer switch within Georeference also keeps Pick on Map active while clearing pending coordinates.
        type_points(&mut app);
        app.workflow.pick.as_mut().unwrap().points.push(rustgis_engine::geom::Coord::new(0.25, 0.75));
        georef_pick(&mut app);
        assert!(app.workflow.georef_image.is_some());
        georef_layer_picked(&mut app, "scan A");
        let key_a = app.workflow.georef_replace.unwrap();
        show_georeference(&mut app, key_a).unwrap();
        let pick = app.workflow.pick.as_ref().expect("Pick on Map mode stays active after confirmed switch");
        assert!(pick.points.is_empty());
        assert!(app.workflow.georef_image.is_none());
        // Replacing a raster with one of the same name and identical grid drops any pending image click.
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        app.workflow.pick.as_mut().unwrap().points.push(rustgis_engine::geom::Coord::new(0.25, 0.75));
        georef_pick(&mut app);
        assert!(app.workflow.georef_image.is_some());
        app.session.map_mut().remove_layers(&[a]);
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let r = Raster::new("scan A", 2, 2, vec![vec![0.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        app.session.map_mut().add_raster("scan A", rustgis_engine::map::RasterLayer::from_path(r, "x.tif"));
        georef_pick(&mut app);
        assert!(app.workflow.georef_image.is_none(), "pending image click bound to instance_id, not name and grid");
    }

    /// The transformation combo picked `to` over the one set now.
    fn georef_transform_changed_to(app: &mut RustGisApp, to: &str) {
        let before = std::mem::replace(&mut app.workflow.transform, to.into());
        georef_transform_changed(app, before);
    }

    fn typed_madrid() -> (bool, [String; 4]) {
        (true, ["1", "2", "-3.7038", "40.4168"].map(String::from))
    }

    /// The system dialog alone, over the app.
    fn crs_question(app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut fonts = false;
        egui_kittest::Harness::builder().with_size(vec2(900.0, 800.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                confirm_georef_crs(app, ui.ctx());
            },
            app,
        )
    }

    /// #5159 decision 1: the points' system is the map's until points are typed or the user chooses one.
    #[test]
    fn the_points_system_follows_the_map_until_points_are_typed_or_it_is_chosen() {
        let mut app = RustGisApp::with_sample();
        app.workflow.transform = "Similarity".into();
        georef_crs_settle(&mut app);
        assert_eq!(georef_entry_crs(&app), Crs::WebMercator, "the sample map is Web Mercator");
        app.session.map_mut().projection = rustgis_engine::map::Projection::Custom("EPSG:32613".into());
        georef_crs_settle(&mut app);
        assert_eq!(georef_entry_crs(&app), Crs::Epsg(32613), "follows the map");
        // Typed points fix the system they were typed in: the map changing under them doesn't reinterpret them.
        app.workflow.georef.push(typed_madrid());
        georef_crs_settle(&mut app);
        app.session.map_mut().projection = rustgis_engine::map::Projection::WebMercator;
        georef_crs_settle(&mut app);
        assert_eq!(georef_entry_crs(&app), Crs::Epsg(32613));
        // Blank rows are nothing: the system follows the map again.
        app.workflow.georef = vec![(true, Default::default())];
        georef_crs_settle(&mut app);
        assert_eq!(georef_entry_crs(&app), Crs::WebMercator);
        // A chosen system stays when the map changes; choosing the map's own follows it again.
        georef_crs_request(&mut app, CrsChange { to: Crs::LonLat, follow: false, then_transform: None });
        app.session.map_mut().projection = rustgis_engine::map::Projection::Custom("EPSG:32613".into());
        georef_crs_settle(&mut app);
        assert_eq!(georef_entry_crs(&app), Crs::LonLat);
        georef_crs_request(&mut app, CrsChange { to: Crs::Epsg(32613), follow: true, then_transform: None });
        app.session.map_mut().projection = rustgis_engine::map::Projection::WebMercator;
        georef_crs_settle(&mut app);
        assert_eq!(georef_entry_crs(&app), Crs::WebMercator);
        assert!(app.workflow.georef_crs_replace.is_none(), "nothing typed: nothing asked");
    }

    /// #5159 decision 2: Shift and scale only takes degrees, whatever the map is; the headings follow.
    #[test]
    fn shift_and_scale_gives_the_points_in_degrees() {
        let mut app = RustGisApp::with_sample();
        app.workflow.transform = "Shift and scale only".into();
        assert_eq!(georef_entry_crs(&app), Crs::LonLat);
        assert_eq!(georef_heads(georef_entry_crs(&app))[2..], ["Lon", "Lat"].map(String::from));
        app.workflow.transform = "Affine".into();
        assert_eq!(georef_entry_crs(&app), Crs::WebMercator);
        assert_eq!(georef_heads(georef_entry_crs(&app))[2..], ["X", "Y"].map(String::from));
        // Typed under Shift and scale, the points are fixed in degrees for the transformations after it.
        app.workflow.transform = "Shift and scale only".into();
        app.workflow.georef.push(typed_madrid());
        georef_crs_settle(&mut app);
        app.workflow.transform = "Affine".into();
        assert_eq!(georef_entry_crs(&app), Crs::LonLat);
    }

    /// #5159: a system chosen with nothing typed doesn't make degrees typed under Shift and scale only be read in it
    /// once another transformation is picked.
    #[test]
    fn degrees_typed_under_shift_and_scale_stay_degrees_after_another_transformation() {
        let mut app = RustGisApp::with_sample();
        app.workflow.transform = "Affine".into();
        georef_crs_request(&mut app, CrsChange { to: Crs::Epsg(32613), follow: false, then_transform: None });
        app.workflow.transform = "Shift and scale only".into();
        georef_transform_changed(&mut app, "Affine".into());
        assert!(app.workflow.georef_crs_replace.is_none(), "nothing typed: nothing asked");
        app.workflow.georef.push(typed_madrid());
        georef_crs_settle(&mut app);
        app.workflow.transform = "Affine".into();
        assert_eq!(georef_entry_crs(&app), Crs::LonLat);
    }

    /// #5159: Apply names every system but WGS 84, the engine's default, also another geographic one.
    #[test]
    fn apply_names_every_system_but_wgs_84() {
        assert_eq!(georef_points_crs_param(Crs::LonLat), None);
        assert_eq!(georef_points_crs_param(Crs::WebMercator).as_deref(), Some("EPSG:3857"));
        assert_eq!(georef_points_crs_param(Crs::Epsg(32613)).as_deref(), Some("EPSG:32613"));
        assert_eq!(georef_points_crs_param(Crs::Epsg(4269)).as_deref(), Some("EPSG:4269"));
    }

    /// #5159: on a map of another body no Earth system takes the points; asking for the system already shown keeps
    /// what is shown; the map's own, asked for, is the map's when the answer is given.
    #[test]
    fn the_system_of_another_body_the_same_system_and_the_map_asked_for() {
        let mut app = RustGisApp::with_sample();
        app.workflow.transform = "Affine".into();
        request_points_crs(&mut app, Crs::Epsg(32613));
        assert_eq!(georef_entry_crs(&app), Crs::Epsg(32613));
        app.session.map_mut().body = "mars".into();
        assert_eq!(georef_entry_crs(&app), Crs::LonLat, "no Earth system on Mars");
        // What is typed or picked there is degrees, and the table is in them, not in the system chosen on the Earth.
        georef_crs_settle(&mut app);
        app.workflow.georef.push(typed_madrid());
        georef_crs_settle(&mut app);
        assert_eq!(app.workflow.georef_table_crs, Some(Crs::LonLat));
        assert!(georef_points_crs_param(georef_entry_crs(&app)).is_none());
        app.workflow.georef.clear();
        georef_crs_settle(&mut app);
        // Back on the Earth the choice made there is still the choice: nothing on Mars overwrote it.
        app.session.map_mut().body = "earth".into();
        assert_eq!(georef_entry_crs(&app), Crs::Epsg(32613));
        // Typed in a system, the points keep it when the body changes under them.
        app.workflow.georef.push(typed_madrid());
        georef_crs_settle(&mut app);
        app.session.map_mut().body = "mars".into();
        assert_eq!(georef_entry_crs(&app), Crs::Epsg(32613));
        // …and Apply and Pick refuse over them there, saying why, rather than read a body's degrees as metres.
        assert!(georef_entry_error(&app).is_some());
        // A pick there says that, not that the place can't be written.
        app.workflow.pick = Some(Pick { purpose: GCP_PURPOSE, needed: 2, points: Vec::new() });
        app.workflow.georef_image = Some(((app.session.map().instance_id(), None, None), PickedPixels::new(), 0.5, 0.5));
        app.workflow.pick.as_mut().unwrap().points =
            vec![rustgis_engine::geom::Coord::new(1.0, 1.0), rustgis_engine::geom::Coord::new(10.0, 50.0)];
        georef_pick(&mut app);
        assert_eq!(app.workflow.error, georef_entry_error(&app));
        assert_eq!(app.workflow.georef.len(), 1, "no row was added");
        app.workflow.georef.clear();
        georef_crs_settle(&mut app);
        assert!(georef_entry_error(&app).is_none());
        app.session.map_mut().body = "earth".into();
        // The system already shown, asked for again: the answer shown stays.
        app.workflow.result = Some(json!({"x": 1}));
        request_points_crs(&mut app, Crs::Epsg(32613));
        assert!(app.workflow.result.is_some());
        // The map's own, with the question up while the map changes: the map's at the time of the answer.
        app.workflow.georef.push(typed_madrid());
        georef_crs_settle(&mut app);
        georef_crs_request(&mut app, CrsChange { to: Crs::WebMercator, follow: true, then_transform: None });
        assert!(app.workflow.georef_crs_replace.is_some());
        app.session.map_mut().projection = rustgis_engine::map::Projection::Custom("EPSG:25830".into());
        let mut h = crs_question(app);
        h.run();
        h.get_by_label("Keep Numbers").click();
        h.run();
        let app = h.state();
        assert_eq!((georef_entry_crs(app), app.workflow.georef_crs_pref), (Crs::Epsg(25830), None));
    }

    /// #5159, every entry of the states the points' system depends on (the map's projection, its body, the
    /// transformation and the user's choice), with every change of each of them under typed points: what was typed
    /// keeps its system, whatever the map, the body or the transformation do; with none typed, the system is what an
    /// independent statement of the rule says; and a change of the transformation to Shift and scale only under points
    /// in another system asks rather than reinterprets them.
    #[test]
    fn the_points_system_in_every_state_and_after_every_change() {
        use rustgis_engine::map::Projection::{self, Custom, Globe, WebMercator};
        let projections = || [WebMercator, Custom("EPSG:32613".into()), Globe];
        let bodies = ["earth", "mars"];
        let transforms = ["Affine", "Shift and scale only"];
        let prefs = [None, Some(Crs::LonLat), Some(Crs::Epsg(32613))];
        // The rule, stated apart from the code: degrees on Shift and scale only and on another body; else the user's
        // choice; else the map's own system where an EPSG code names it.
        let expected = |p: &Projection, body: &str, transform: &str, pref: Option<Crs>| {
            if transform == "Shift and scale only" || body != "earth" {
                return Crs::LonLat;
            }
            pref.unwrap_or(match p {
                WebMercator => Crs::WebMercator,
                Custom(_) => Crs::Epsg(32613),
                _ => Crs::LonLat,
            })
        };
        let set = |app: &mut RustGisApp, p: &Projection, body: &str, transform: &str| {
            app.session.map_mut().projection = p.clone();
            app.session.map_mut().body = body.into();
            app.workflow.transform = transform.into();
        };
        let mut cases = 0;
        for p0 in projections() {
            for body0 in bodies {
                for t0 in transforms {
                    for pref0 in prefs {
                        let mut app = RustGisApp::with_sample();
                        set(&mut app, &p0, body0, t0);
                        // The choice is made with nothing typed, on the Earth under a transformation that takes it.
                        app.session.map_mut().body = "earth".into();
                        app.workflow.transform = "Affine".into();
                        if let Some(c) = pref0 {
                            request_points_crs(&mut app, c);
                        }
                        set(&mut app, &p0, body0, t0);
                        georef_crs_settle(&mut app);
                        let start = expected(&p0, body0, t0, pref0);
                        assert_eq!(georef_entry_crs(&app), start, "{p0:?} {body0} {t0} {pref0:?}: nothing typed");
                        assert_eq!(app.workflow.georef_table_crs, None);
                        // Typed: the system is fixed as it was.
                        app.workflow.georef.push(typed_madrid());
                        georef_crs_settle(&mut app);
                        assert_eq!(app.workflow.georef_table_crs, Some(start), "{p0:?} {body0} {t0} {pref0:?}: typed");
                        let rows = app.workflow.georef.clone();
                        for p1 in projections() {
                            for body1 in bodies {
                                for t1 in transforms {
                                    let mut app = RustGisApp::with_sample();
                                    set(&mut app, &p0, body0, t0);
                                    app.workflow.georef_crs_pref = pref0;
                                    app.workflow.georef = rows.clone();
                                    georef_crs_settle(&mut app);
                                    set(&mut app, &p1, body1, t0);
                                    georef_transform_changed_to(&mut app, t1);
                                    georef_crs_settle(&mut app);
                                    let at = format!("{p0:?} {body0} {t0} {pref0:?} -> {p1:?} {body1} {t1}");
                                    assert_eq!(app.workflow.georef_table_crs, Some(start), "{at}: the typed points' system moved");
                                    assert_eq!(georef_entry_crs(&app), start, "{at}");
                                    assert_eq!(app.workflow.georef, rows, "{at}: the numbers changed unasked");
                                    // Shift and scale only over points in another system asks; the transformation
                                    // waits for the answer. Over points already in degrees it is set at once.
                                    let to_shift = t1 == "Shift and scale only" && t0 != t1;
                                    let asks = to_shift && start != Crs::LonLat;
                                    assert_eq!(app.workflow.georef_crs_replace.is_some(), asks, "{at}");
                                    assert_eq!(app.workflow.transform, if asks { t0 } else { t1 }, "{at}");
                                    // Apply names exactly what the points are in.
                                    assert_eq!(georef_points_crs_param(georef_entry_crs(&app)).is_none(), start == Crs::LonLat, "{at}");
                                    // Emptied, the system is the rule's again, for the map as it is now.
                                    app.workflow.georef.clear();
                                    app.workflow.georef_crs_replace = None;
                                    georef_crs_settle(&mut app);
                                    let now = app.workflow.transform.clone();
                                    assert_eq!(georef_entry_crs(&app), expected(&p1, body1, &now, pref0), "{at}: emptied");
                                    cases += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 3 * 2 * 2 * 3 * 3 * 2 * 2);
    }

    /// #5159 decision 3: a change of system under typed points asks; each answer does its own; nothing typed, or the
    /// same system, doesn't ask.
    #[test]
    fn a_change_of_system_under_typed_points_asks_and_each_answer_does_its_own() {
        let mut app = RustGisApp::with_sample();
        app.workflow.transform = "Affine".into();
        georef_crs_request(&mut app, CrsChange { to: Crs::LonLat, follow: false, then_transform: None });
        app.workflow.georef.push(typed_madrid());
        georef_crs_settle(&mut app);
        let to_metres = CrsChange { to: Crs::WebMercator, follow: false, then_transform: None };
        // Same system: no question.
        georef_crs_request(&mut app, CrsChange { to: Crs::LonLat, follow: false, then_transform: None });
        assert!(app.workflow.georef_crs_replace.is_none());
        // Another: asked, nothing changed yet; the question counts as a dialog up.
        georef_crs_request(&mut app, to_metres.clone());
        assert!(app.workflow.georef_crs_replace.is_some() && app.workflow.georef_asking());
        assert_eq!((georef_entry_crs(&app), app.workflow.georef[0].1[2].as_str()), (Crs::LonLat, "-3.7038"));
        // Cancel: all as it was.
        let mut h = crs_question(app);
        h.run();
        h.get_by_label("Cancel").click();
        h.run();
        let app = h.state_mut();
        assert!(app.workflow.georef_crs_replace.is_none());
        assert_eq!((georef_entry_crs(app), app.workflow.georef[0].1[2].as_str()), (Crs::LonLat, "-3.7038"));
        // Keep Numbers: the system changes, the numbers don't; an answer under way is no longer shown.
        app.workflow.result = Some(json!({"x": 1}));
        app.workflow.pick = Some(Pick { purpose: GCP_PURPOSE, needed: 2, points: vec![rustgis_engine::geom::Coord::new(1.0, 2.0)] });
        georef_crs_request(app, to_metres.clone());
        h.run();
        h.get_by_label("Keep Numbers").click();
        h.run();
        let app = h.state_mut();
        assert_eq!((georef_entry_crs(app), app.workflow.georef[0].1[2].as_str()), (Crs::WebMercator, "-3.7038"));
        assert!(app.workflow.result.is_none() && app.workflow.pick.as_ref().is_some_and(|p| p.points.is_empty()));
        // Convert Points, back to degrees: the numbers are brought along.
        georef_crs_request(app, CrsChange { to: Crs::LonLat, follow: false, then_transform: None });
        h.run();
        h.get_by_label("Convert Points").click();
        h.run();
        let app = h.state_mut();
        assert_eq!(georef_entry_crs(app), Crs::LonLat);
        // -3.7038 read as metres is a place near 0°, 0°: converted, it is no longer the number typed.
        assert!(app.workflow.georef[0].1[2].parse::<f64>().unwrap().abs() < 0.001, "{:?}", app.workflow.georef[0].1);
        // A row that can't be converted refuses the whole change, says which, and leaves everything.
        app.workflow.georef = vec![typed_madrid(), (true, ["3", "4", "-3.7", ""].map(String::from))];
        georef_crs_request(app, to_metres);
        h.run();
        h.get_by_label("Convert Points").click();
        h.run();
        let app = h.state_mut();
        let error = app.workflow.error.clone().unwrap_or_default();
        assert!(error.contains("Point 2") && error.contains("Lat"), "{error}");
        assert_eq!((georef_entry_crs(app), app.workflow.georef[0].1[2].as_str()), (Crs::LonLat, "-3.7038"));
        assert!(app.workflow.georef_crs_replace.is_none());
    }

    /// #5159 decision 2: Shift and scale only, picked with points typed in another system, asks first and takes
    /// the transformation only on an answer.
    #[test]
    fn shift_and_scale_picked_over_projected_points_asks_first() {
        let mut app = RustGisApp::with_sample();
        app.workflow.transform = "Affine".into();
        app.workflow.georef.push((true, ["1", "2", "-412305.13", "4926696.67"].map(String::from)));
        georef_crs_settle(&mut app);
        assert_eq!(georef_entry_crs(&app), Crs::WebMercator);
        // The combo has just picked Shift and scale only.
        app.workflow.transform = "Shift and scale only".into();
        georef_transform_changed(&mut app, "Affine".into());
        assert_eq!(app.workflow.transform, "Affine", "not yet");
        assert!(app.workflow.georef_crs_replace.is_some());
        let mut h = crs_question(app);
        h.run();
        h.get_by_label("Convert Points").click();
        h.run();
        let app = h.state_mut();
        assert_eq!((app.workflow.transform.as_str(), georef_entry_crs(app)), ("Shift and scale only", Crs::LonLat));
        let lon: f64 = app.workflow.georef[0].1[2].parse().unwrap();
        assert!((lon - -3.7038).abs() < 1e-5, "{lon}");
        assert!(app.workflow.georef_crs_pref.is_none(), "a system Shift and scale forces isn't the user's choice");
        // Cancel keeps the transformation as it was.
        app.workflow.transform = "Affine".into();
        app.workflow.georef = vec![(true, ["1", "2", "-412305.13", "4926696.67"].map(String::from))];
        app.workflow.georef_table_crs = Some(Crs::WebMercator);
        app.workflow.transform = "Shift and scale only".into();
        georef_transform_changed(app, "Affine".into());
        h.run();
        h.get_by_label("Cancel").click();
        h.run();
        let app = h.state();
        assert_eq!((app.workflow.transform.as_str(), georef_entry_crs(app)), ("Affine", Crs::WebMercator));
        // With nothing typed it is no question at all.
        let mut app = RustGisApp::with_sample();
        app.workflow.transform = "Affine".into();
        app.workflow.transform = "Shift and scale only".into();
        georef_transform_changed(&mut app, "Affine".into());
        assert!(app.workflow.georef_crs_replace.is_none() && app.workflow.transform == "Shift and scale only");
    }

    /// A pending points-system question is dropped when its owning raster leaves the active map or the
    /// owner changes, so an answer can't mutate another layer's table.
    #[test]
    fn pending_crs_question_drops_when_owner_leaves_active_map() {
        let mut app = RustGisApp::with_sample();
        let (a, _b) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        app.workflow.transform = "Affine".into();
        app.workflow.georef.push((true, ["1", "2", "-412305.13", "4926696.67"].map(String::from)));
        georef_crs_settle(&mut app);
        request_points_crs(&mut app, Crs::LonLat);
        assert!(app.workflow.georef_crs_replace.is_some() && app.workflow.georef_asking());
        // Removing the owning layer drops the pending question without changing the rows or system.
        app.session.run("layer.remove", &json!({"layer": a})).unwrap();
        let mut h = crs_question(app);
        h.run();
        let app = h.state();
        assert!(app.workflow.georef_crs_replace.is_none() && !app.workflow.georef_asking());
        assert_eq!((georef_entry_crs(app), app.workflow.georef[0].1[2].as_str()), (Crs::WebMercator, "-412305.13"));
    }

    /// The pane claims retained points before it forgets a pending system question. Removing their owner still
    /// drops that question without changing the table or the system its numbers use.
    #[test]
    fn pending_crs_question_drops_after_claim_records_removed_owner() {
        let mut app = RustGisApp::with_sample();
        let (owner, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": owner})).unwrap();
        app.workflow.transform = "Affine".into();
        type_points(&mut app);
        georef_crs_settle(&mut app);
        request_points_crs(&mut app, Crs::LonLat);
        assert!(app.workflow.georef_crs_replace.is_some() && app.workflow.georef_asking());
        app.session.map_mut().remove_layers(&[owner]);
        georef_claim(&mut app);
        forget_gone_georef_question(&mut app);

        assert!(app.workflow.georef_crs_replace.is_none(), "the removed owner's question stayed");
        assert!(!app.workflow.georef_asking());
        assert_eq!(app.workflow.georef, vec![(true, ["1", "2", "3", "4"].map(String::from))]);
        assert_eq!(georef_entry_crs(&app), Crs::WebMercator);
    }

    /// #5174: after a raster removal has dropped an earlier question, a fresh Map CRS choice for its retained
    /// points asks on that map. It is dropped if another map becomes active.
    #[test]
    fn a_crs_request_made_after_the_georeference_owner_is_removed_is_kept() {
        let mut app = RustGisApp::with_sample();
        let (owner, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": owner})).unwrap();
        app.workflow.transform = "Affine".into();
        request_points_crs(&mut app, Crs::LonLat);
        type_points(&mut app);
        georef_crs_settle(&mut app);
        app.session.map_mut().remove_layers(&[owner]);
        georef_claim(&mut app);

        georef_crs_request(&mut app, CrsChange { to: Crs::LonLat, follow: true, then_transform: None });
        forget_gone_georef_question(&mut app);

        assert!(app.workflow.georef_crs_replace.is_some(), "the fresh question was dropped");
        assert!(app.workflow.georef_asking());
        app.run("map.new", json!({"name": "Other"})).unwrap();
        forget_gone_georef_question(&mut app);
        assert!(app.workflow.georef_crs_replace.is_none(), "another map kept the question");
        assert!(!app.workflow.georef_asking());
    }

    /// Correcting a bad Other EPSG entry to the system already active clears the validation error
    /// while keeping the existing fit result.
    #[test]
    fn other_epsg_correction_to_same_system_clears_error_and_keeps_result() {
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.workflow.transform = "Affine".into();
        app.workflow.georef_crs_other_open = true;
        app.workflow.result = Some(json!({"rmse": 0.1}));
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(500.0, 200.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                georef_crs_selector(app, ui);
            },
            app,
        );
        h.run();
        let box_node = h.get_by_role(egui::accesskit::Role::TextInput);
        box_node.focus();
        box_node.type_text("bad");
        h.key_press(egui::Key::Enter);
        h.run();
        assert!(h.state().workflow.error.as_deref().is_some_and(|e| e.contains("bad")));
        h.state_mut().workflow.georef_crs_other.clear();
        let box_node = h.get_by_role(egui::accesskit::Role::TextInput);
        box_node.focus();
        box_node.type_text("3857");
        h.key_press(egui::Key::Enter);
        h.run();
        assert!(h.state().workflow.error.is_none(), "{:?}", h.state().workflow.error);
        assert!(h.state().workflow.result.is_some());
    }

    /// #5174: leaving «Other EPSG» with the system already in use does not erase an error set by another
    /// Georeference action.
    #[test]
    fn valid_other_epsg_for_system_in_use_keeps_an_unrelated_error() {
        let mut app = RustGisApp::with_sample();
        app.workflow.transform = "Affine".into();
        request_points_crs(&mut app, Crs::Epsg(32613));
        app.workflow.error = Some("Apply refused this change".into());

        app.workflow.georef_crs_other = "32613".into();
        georef_other_epsg_lost_focus(&mut app);

        assert_eq!(app.workflow.error.as_deref(), Some("Apply refused this change"));
        assert_eq!(georef_entry_crs(&app), Crs::Epsg(32613));
    }

    /// #5156: when the owner is removed after the image half of a map pick, claiming the table clears the
    /// coordinates but leaves the same explanation that the pick would have given later in the frame.
    #[test]
    fn removing_the_georeference_owner_explains_a_dropped_image_pick() {
        let mut app = RustGisApp::with_sample();
        let (a, _) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        type_points(&mut app);
        app.workflow.pick = Some(Pick { purpose: GCP_PURPOSE, needed: 2, points: vec![rustgis_engine::geom::Coord::new(0.25, 0.75)] });
        georef_pick(&mut app);
        assert!(app.workflow.georef_image.is_some());

        app.session.map_mut().remove_layers(&[a]);
        georef_claim(&mut app);
        georef_pick(&mut app);
        let message = "The layer or map changed, so the image point was dropped; pick it again";
        assert_eq!(app.workflow.error.as_deref(), Some(message));
        assert!(app.workflow.georef_image.is_none());
        assert!(app.workflow.pick.as_ref().is_some_and(|pick| pick.points.is_empty()));
        georef_claim(&mut app);
        georef_pick(&mut app);
        assert_eq!(app.workflow.error.as_deref(), Some(message));

        let mut without_pick = RustGisApp::with_sample();
        let (owner, _) = two_rasters(&mut without_pick);
        without_pick.run_ui("ui.georeference", &json!({"layer": owner})).unwrap();
        type_points(&mut without_pick);
        without_pick.session.map_mut().remove_layers(&[owner]);
        georef_claim(&mut without_pick);
        georef_pick(&mut without_pick);
        assert!(without_pick.workflow.error.is_none(), "removal without a pending image point has no pick error");

        // A pick that had already ended (another section opened) says nothing about its image point.
        let mut ended = RustGisApp::with_sample();
        let (owner, _) = two_rasters(&mut ended);
        ended.run_ui("ui.georeference", &json!({"layer": owner})).unwrap();
        type_points(&mut ended);
        ended.workflow.pick = Some(Pick { purpose: GCP_PURPOSE, needed: 2, points: vec![rustgis_engine::geom::Coord::new(0.25, 0.75)] });
        georef_pick(&mut ended);
        ended.workflow.pick = None;
        assert!(ended.workflow.georef_image.is_some());
        ended.session.map_mut().remove_layers(&[owner]);
        georef_claim(&mut ended);
        georef_pick(&mut ended);
        assert!(ended.workflow.error.is_none() && ended.workflow.georef_image.is_none());
    }

    /// #5164: a pending image click belongs to the pixels that were loaded, not only to their grid:
    /// reloading other pixels on the same grid drops it, while no reload and a style change keep it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn reloading_same_grid_pixels_drops_a_pending_image_click() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};

        let make = |pixels: [f32; 4]| {
            let transform = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
            Raster::new("scan", 2, 2, vec![pixels.to_vec()], transform, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap()
        };
        let start = |pixels: [f32; 4]| {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("scan.tif");
            std::fs::write(&path, geotiff::write(&make(pixels), 0).unwrap()).unwrap();
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            let id =
                app.session.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap()["layer"].as_u64().unwrap() as u32;
            app.run_ui("ui.georeference", &json!({"layer": id})).unwrap();
            app.workflow.pick = Some(Pick { purpose: GCP_PURPOSE, needed: 2, points: vec![rustgis_engine::geom::Coord::new(0.25, 0.75)] });
            georef_pick(&mut app);
            assert!(app.workflow.georef_image.is_some());
            (app, dir, path, id)
        };
        let finish = |app: &mut RustGisApp| {
            app.workflow.pick.as_mut().unwrap().points.push(rustgis_engine::geom::Coord::new(12.5, 34.25));
            georef_pick(app);
        };
        let expected = (true, ["0.5".into(), "0.5".into(), "12.5000000".into(), "34.2500000".into()]);

        let (mut reloaded, _dir, path, id) = start([1.0, 2.0, 3.0, 4.0]);
        std::fs::write(&path, geotiff::write(&make([4.0, 3.0, 2.0, 1.0]), 0).unwrap()).unwrap();
        reloaded.session.run("layer.reloadData", &json!({"layer": id})).unwrap();
        finish(&mut reloaded);
        assert_eq!(reloaded.workflow.georef.len(), 0);
        assert!(reloaded.workflow.georef_image.is_none());
        assert_eq!(reloaded.workflow.error.as_deref(), Some("The layer or map changed, so the image point was dropped; pick it again"));

        let (mut unchanged, _dir, _path, _id) = start([1.0, 2.0, 3.0, 4.0]);
        finish(&mut unchanged);
        assert_eq!(unchanged.workflow.georef, std::slice::from_ref(&expected));

        let (mut restyled, _dir, _path, id) = start([1.0, 2.0, 3.0, 4.0]);
        restyled.session.run("raster.enhance", &json!({"layer": id, "brightness": 20})).unwrap();
        finish(&mut restyled);
        assert_eq!(restyled.workflow.georef, [expected]);
    }

    /// #5147: a layer that can't be selected leaves no question up for Discard Points to repeat.
    #[test]
    fn a_failed_open_clears_the_question() {
        let mut app = RustGisApp::with_sample();
        let (a, b) = two_rasters(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        type_points(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": b})).unwrap();
        assert!(app.workflow.georef_replace.is_some());
        let key = app.workflow.georef_replace.unwrap();
        app.session.map_mut().remove_layers(&[b]);
        assert!(show_georeference(&mut app, key).is_err());
        assert!(app.workflow.georef_replace.is_none());
    }

    /// #5147: with points typed, the same layer opens as it is; another layer asks first, and only a yes drops them.
    #[test]
    fn georeference_on_another_layer_asks_before_it_drops_the_points() {
        let mut app = RustGisApp::with_sample();
        let (a, b) = two_rasters(&mut app);
        // No points: the other layer opens without asking, an old result gone.
        app.workflow.result = Some(json!({"x": 1}));
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        assert!(app.workflow.georef_replace.is_none() && app.workflow.result.is_none());
        // A blank row is nothing to lose: no question.
        app.workflow.georef.push((true, Default::default()));
        georef_claim(&mut app);
        app.run_ui("ui.georeference", &json!({"layer": b})).unwrap();
        assert!(app.workflow.georef_replace.is_none() && app.workflow.georef.is_empty());
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        type_points(&mut app);
        // The same layer again: the points stay.
        app.run_ui("ui.georeference", &json!({"layer": a})).unwrap();
        assert_eq!((app.workflow.georef.len(), app.workflow.georef_replace), (1, None));
        // Another layer: asked, nothing changed yet.
        app.run_ui("ui.georeference", &json!({"layer": b})).unwrap();
        assert_eq!((app.workflow.georef.len(), app.workflow.layer.as_str()), (1, "scan A"));
        assert_eq!(app.workflow.georef_replace, Some(key_of(&app, b)));
        let mut h = question(app);
        h.run();
        // Cancel keeps everything.
        h.get_by_label("Cancel").click();
        h.run();
        let app = h.state();
        assert_eq!((app.workflow.georef.len(), app.workflow.layer.as_str()), (1, "scan A"));
        assert!(app.workflow.georef_replace.is_none());
        // Yes: points, pick, residuals and the answer of a run still under way go; the layer is the new one.
        h.state_mut().run_ui("ui.georeference", &json!({"layer": b})).unwrap();
        #[cfg(not(target_arch = "wasm32"))]
        let before = h.state().workflow.georef_request;
        h.run();
        h.get_by_label("Discard Points").click();
        h.run();
        let app = h.state();
        assert_eq!((app.workflow.georef.len(), app.workflow.layer.as_str()), (0, "scan B"));
        assert!(app.workflow.georef_replace.is_none() && app.workflow.georef_fit.is_none());
        #[cfg(not(target_arch = "wasm32"))]
        assert_ne!(app.workflow.georef_request, before, "an older attempt's answer is not shown on the new layer");
    }

    /// #4714: the Georeference choices are written twice (the table and `georef_label`'s literals for the catalogue
    /// search): each shows as itself.
    #[test]
    fn every_georeference_choice_shows_as_its_own_label() {
        for (label, _) in GEOREF_CHOICES {
            assert_eq!(georef_label(label), label);
        }
    }

    /// A run asked now in project `opened`, running `script`.
    fn started(opened: u64, script: &str) -> ScriptStart {
        ScriptStart { at: 0, asked: web_time::Instant::now(), opened, script: script.into() }
    }

    /// An empty radius field (or one of spaces) runs the viewshed over the whole DEM, about
    /// 630 km long: one whose radius square, the DEM's diagonal each way, holds far more cells
    /// than the DEM.
    #[test]
    fn a_viewshed_with_an_empty_radius_field_sees_the_whole_dem() {
        use base64::Engine;
        use rustgis_engine::geom::Coord;
        let mut app = RustGisApp::with_sample();
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
        // A strip 4,000 cells long and 2 high, 0.002° (about 160 m) a cell: about 630 km. The
        // DEM's diagonal each way spans 8,001 × 8,001 cells, 64 million, of which 8,000 are the
        // DEM's.
        let (w, h) = (4_000u32, 2u32);
        let gt = GeoTransform { origin_x: 10.0, origin_y: 45.004, pixel_width: 0.002, pixel_height: -0.002 };
        let dem =
            Raster::new("strip", w, h, vec![vec![200.0; (w * h) as usize]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&dem, 0).unwrap());
        app.session.run("layer.addDataBytes", &json!({"fileName": "strip.tif", "data": data})).unwrap();
        let layer = app.session.map().layers.iter().rev().find(|l| l.is_raster()).unwrap().name.clone();
        // Cells of a viewshed worked out (not left no-data), and whether the strip's far end is.
        let worked = |app: &RustGisApp, name: &str| {
            let r = app.session.map().layer_by_name(name).and_then(|l| l.raster.as_ref()?.preview_ok("test fixture").cloned()).unwrap();
            let n = (0..h as i64)
                .flat_map(|row| (0..w as i64).map(move |col| (col, row)))
                .filter(|&(c, rr)| r.value(0, c, rr).is_some())
                .count();
            (n, r.value(0, i64::from(w) - 1, 0).is_some())
        };
        let at = Coord::new(10.001, 45.001);
        // A radius given short of the far end leaves it out; one past the DEM's diagonal works
        // out every cell, as an empty field does.
        app.session
            .run("analysis.viewshed", &json!({"layer": layer, "lon": at.x, "lat": at.y, "height": 2.0, "radius": 100_000, "name": "short"}))
            .unwrap();
        assert!(!worked(&app, "short").1);
        app.session
            .run("analysis.viewshed", &json!({"layer": layer, "lon": at.x, "lat": at.y, "height": 2.0, "radius": 1e9, "name": "given"}))
            .unwrap();
        assert_eq!(worked(&app, "given"), ((w * h) as usize, true));
        for (i, radius) in ["", "   "].into_iter().enumerate() {
            let workflow = Workflow { layer: layer.clone(), number: "2".into(), number2: radius.into(), ..Default::default() };
            let mut p = viewshed_params(&workflow, at);
            assert!(p.get("radius").is_none(), "radius {radius:?}: {p}");
            let name = format!("empty{i}");
            p["name"] = json!(name);
            app.session.run("analysis.viewshed", &p).unwrap_or_else(|e| panic!("radius {radius:?}: {e}"));
            assert_eq!(worked(&app, &name), ((w * h) as usize, true), "radius {radius:?}: every cell worked out");
        }
        // A number in the field is the radius; other text is refused, not taken as no radius.
        let workflow = Workflow { layer: layer.clone(), number2: " 5000 ".into(), ..Default::default() };
        assert_eq!(viewshed_params(&workflow, Coord::new(10.0005, 45.0005))["radius"], json!(5000.0));
        // So is the height, and an empty one is the command's 1.7 m.
        for (text, e) in [("abc", r#"not "abc""#), ("1,7", r#"not "1,7""#), ("-3", "not -3.0")] {
            let workflow = Workflow { layer: layer.clone(), number: text.into(), ..Default::default() };
            let got = app.session.run("analysis.viewshed", &viewshed_params(&workflow, at)).unwrap_err();
            assert!(got.starts_with("height must be a number of metres from 0 to 10,000") && got.ends_with(e), "{got}");
        }
        assert!(viewshed_params(&Workflow { layer: layer.clone(), ..Default::default() }, at).get("height").is_none());
        assert!(viewshed_params(&Workflow { layer: layer.clone(), ..Default::default() }, at).get("heights").is_none());
        assert_eq!(
            viewshed_params(&Workflow { layer: layer.clone(), nearest_heights: true, ..Default::default() }, at)["heights"],
            json!("nearest")
        );
        for text in ["500km", "inf", "NaN", "1e400", "-infinity"] {
            let workflow = Workflow { layer: layer.clone(), number2: text.into(), ..Default::default() };
            let e = app.session.run("analysis.viewshed", &viewshed_params(&workflow, at)).unwrap_err();
            assert_eq!(e, format!(r#"radius must be a number of metres above 0, not "{text}""#));
        }
    }

    /// A raster of five bands, each one constant (10, 20 … 50) so an index shows which bands it read.
    fn five_band_app() -> RustGisApp {
        use base64::Engine;
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
        let mut app = RustGisApp::with_sample();
        let gt = GeoTransform { origin_x: 500_000.0, origin_y: 5_000_000.0, pixel_width: 1.0, pixel_height: -1.0 };
        let bands = (1..=5).map(|k| vec![10.0 * k as f32; 16]).collect();
        let grid = Raster::new("five", 4, 4, bands, gt, Crs::from_epsg(32633).unwrap(), None, ColorHint::Gray, "Float32").unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write_all(&grid).unwrap());
        app.session.run("layer.addDataBytes", &json!({"fileName": "five.tif", "data": data})).unwrap();
        app
    }

    /// The first cell of a layer a command made.
    fn first_cell(app: &RustGisApp, made: &Value) -> f32 {
        let l = app.session.map().layer(made["layer"].as_u64().unwrap() as u32).unwrap();
        l.raster
            .as_ref()
            .and_then(|r| r.preview_ok("test fixture"))
            .and_then(|d| d.bands.first())
            .and_then(|b| b.data.first())
            .copied()
            .unwrap()
    }

    /// The Indices box sends each band in its own place (#4583): a token that isn't a whole number
    /// is refused by the command (when the index reads it), not dropped so the bands after it move left.
    #[test]
    fn the_indices_box_never_shifts_the_bands() {
        let mut app = five_band_app();
        let box_with = |text: &str| Workflow { layer: "five".into(), text: text.into(), ..Default::default() };
        // NDVI reads red (3) and NIR (4): x in green is left aside, and NIR stays band 4.
        let made = app.session.run("raster.index", &index_params(&box_with("1 x 3 4 5"), "ndvi").unwrap()).unwrap();
        assert!((first_cell(&app, &made) - (40.0 - 30.0) / (40.0 + 30.0)).abs() < 1e-6);
        for (text, shown) in [("1 2 x 4 5", r#"red "x""#), ("1 2 3 4.5 5", "nir 4.5"), ("0 2 3 4 5", "blue 0")] {
            let index = if shown.starts_with("blue") { "evi" } else { "ndvi" };
            let e = app.session.run("raster.index", &index_params(&box_with(text), index).unwrap()).unwrap_err();
            assert!(e.starts_with(shown), "box {text:?}: {e}");
        }
        let e = index_params(&box_with("1 2 3 4 5 6"), "ndvi").unwrap_err();
        assert_eq!(e, "Five bands at most: blue green red NIR SWIR");
        let p = index_params(&box_with("  "), "ndvi").unwrap();
        assert_eq!(p, json!({"layer": "five", "index": "ndvi"}));
    }

    /// The Classify box sends the classes as typed (#4583): 2.6 and `abc` are refused by the command,
    /// not made 3 and 5; an empty box is the command's 5.
    #[test]
    fn the_classify_box_sends_the_classes_as_typed() {
        let mut app = five_band_app();
        let box_with = |text: &str| classify_params(&Workflow { layer: "five".into(), number: text.into(), ..Default::default() });
        for text in ["2.6", "abc", "1e400", "1", "51"] {
            let e = app.session.run("raster.classify", &box_with(text)).unwrap_err();
            assert_eq!(e, "classes is 2 to 50", "box {text:?}");
        }
        assert_eq!(box_with(" 7 ")["classes"], json!(7));
        assert_eq!(box_with("2.6")["classes"], json!(2.6));
        assert_eq!(box_with("abc")["classes"], json!("abc"));
        assert_eq!(box_with(""), json!({"layer": "five"}));
    }

    /// A number box whose command would read text as its default refuses it in the pane (#4583).
    #[test]
    fn a_number_box_that_is_not_a_number_is_refused_not_defaulted() {
        for text in ["abc", "inf", "NaN", "1e400", "-infinity", "2,5"] {
            assert_eq!(number_box(text, "Power"), Err(format!("Power: '{text}' isn't a number")), "box {text:?}");
        }
        assert_eq!(number_box("", "Power"), Ok(None));
        assert_eq!(number_box("  ", "Power"), Ok(None));
        assert_eq!(number_box(" 2.5 ", "Power"), Ok(Some(2.5)));
        assert_eq!(number_box("-1", "Seed"), Ok(Some(-1.0)));
    }

    /// The boxes that send numbers to commands reading text as their default refuse text before anything
    /// runs, name the box, and send what was typed (#4583).
    #[test]
    fn the_number_boxes_refuse_text_and_send_numbers_as_typed() {
        use rustgis_engine::geom::Coord;
        let boxes =
            |a: &str, b: &str| Workflow { layer: "L".into(), field: "f".into(), number: a.into(), number2: b.into(), ..Default::default() };
        // Suitability: each weight is named.
        assert_eq!(suitability_weights(&boxes("abc", "")), Err("First weight: 'abc' isn't a number".into()));
        assert_eq!(suitability_weights(&boxes("", "x")), Err("Second weight: 'x' isn't a number".into()));
        assert_eq!(suitability_weights(&boxes("", " ")), Ok([None, None]));
        assert_eq!(suitability_weights(&boxes("2", "0.5")), Ok([Some(json!(2)), Some(json!(0.5))]));
        // Interpolation.
        assert_eq!(interpolate_params(&boxes("1e400", "")), Err("Cell size: '1e400' isn't a number".into()));
        assert_eq!(interpolate_params(&boxes("", "abc")), Err("Power: 'abc' isn't a number".into()));
        assert_eq!(interpolate_params(&boxes("", "")), Ok(json!({"layer": "L", "field": "f"})));
        assert_eq!(interpolate_params(&boxes("0.5", "3")), Ok(json!({"layer": "L", "field": "f", "cellSize": 0.5, "power": 3})));
        // Neighbourhood: kilometres in the box, metres sent; empty is 100 km.
        let at = Coord::new(1.0, 2.0);
        let radius = |text: &str| neighborhood_params(&boxes(text, ""), at).map(|p| p["radius"].clone());
        assert_eq!(radius("2"), Ok(json!(2000.0)));
        assert_eq!(radius(""), Ok(json!(100_000.0)));
        assert_eq!(radius("abc"), Err("Radius (km): 'abc' isn't a number".into()));
        assert_eq!(radius("inf"), Err("Radius (km): 'inf' isn't a number".into()));
        // 1e306 km is a number, but 1e309 m isn't one JSON holds (it would go as null).
        assert_eq!(radius("1e306"), Err("Radius (km): '1e306' is too large".into()));
        // Simulation.
        assert_eq!(simulate_params(&boxes("abc", "")), Err("Points each: 'abc' isn't a number".into()));
        assert_eq!(simulate_params(&boxes("5", "x")), Err("Seed: 'x' isn't a number".into()));
        assert_eq!(simulate_params(&boxes("", "")), Ok(json!({"layer": "L"})));
        assert_eq!(simulate_params(&boxes("5", "7")), Ok(json!({"layer": "L", "count": 5, "seed": 7})));
        // Pixel Editor.
        assert_eq!(pixel_edit_params(&boxes("abc", ""), vec![]), Err("Value: 'abc' isn't a number".into()));
        assert_eq!(pixel_edit_params(&boxes("", ""), vec![[0.0, 1.0]]), Ok(json!({"layer": "L", "polygon": [[0.0, 1.0]]})));
        assert_eq!(pixel_edit_params(&boxes("7", ""), vec![]), Ok(json!({"layer": "L", "polygon": [], "value": 7})));
        // Raster function: only the threshold reads its box.
        let step =
            |function: &str, text: &str| function_step(&Workflow { function: function.into(), number: text.into(), ..Default::default() });
        assert_eq!(step("threshold", "abc"), Err("Value: 'abc' isn't a number".into()));
        assert_eq!(step("threshold", "0.5").map(|s| s["value"].clone()), Ok(json!(0.5)));
        assert_eq!(step("threshold", "").map(|s| s.get("value").cloned()), Ok(None));
        assert_eq!(step("hillshade", "abc").map(|s| s.get("value").cloned()), Ok(None));
    }

    /// Add Step says why a step is refused and leaves the chain as it was; a step that is added after
    /// that clears the error (#4583).
    #[test]
    fn add_step_clears_the_error_it_said_before() {
        let mut w = Workflow { function: "threshold".into(), number: "abc".into(), ..Default::default() };
        add_step(&mut w);
        assert_eq!(w.error.as_deref(), Some("Value: 'abc' isn't a number"));
        assert!(w.chain.is_empty());
        w.number = "0.5".into();
        add_step(&mut w);
        assert_eq!(w.error, None);
        assert_eq!(w.chain.len(), 1);
        w.number = "x".into();
        add_step(&mut w);
        assert_eq!(w.error.as_deref(), Some("Value: 'x' isn't a number"));
        assert_eq!(w.chain.len(), 1, "a refused step leaves the chain as it was");
    }

    /// The Resample box sends the factor as typed, as the command line would (#4238): 2.6 and
    /// 1.25 are refused as there, not rounded to 3 or 1 (then 2); an empty box is the command's 2.
    #[test]
    fn the_resample_box_sends_the_factor_as_typed() {
        use base64::Engine;
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
        let mut app = RustGisApp::with_sample();
        let gt = GeoTransform { origin_x: 500_000.0, origin_y: 5_000_000.0, pixel_width: 1.0, pixel_height: -1.0 };
        let grid =
            Raster::new("grid", 8, 8, vec![vec![1.0; 64]], gt, Crs::from_epsg(32633).unwrap(), None, ColorHint::Gray, "Float32").unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&grid, 0).unwrap());
        app.session.run("layer.addDataBytes", &json!({"fileName": "grid.tif", "data": data})).unwrap();
        let box_with = |text: &str| resample_params(&Workflow { layer: "grid".into(), number: text.into(), ..Default::default() });
        for (text, shown) in [("2.6", "2.6"), ("1.25", "1.25"), ("1", "1"), ("-3", "-3"), ("abc", r#""abc""#)] {
            let e = app.session.run("raster.process", &box_with(text)).unwrap_err();
            let want = format!(
                "factor {shown}: resample takes a whole number from 2 to 64; for another cell size use raster.project with cellSize"
            );
            assert_eq!(e, want, "box {text:?}");
        }
        for (text, width) in [("", 4), ("  ", 4), (" 4 ", 2)] {
            let r = app.session.run("raster.process", &box_with(text)).unwrap_or_else(|e| panic!("box {text:?}: {e}"));
            let made = app
                .session
                .map()
                .layer(r["layer"].as_u64().unwrap() as u32)
                .and_then(|l| l.raster.as_ref()?.preview_ok("test fixture").cloned())
                .unwrap();
            assert_eq!(made.width, width, "box {text:?}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn annotation_grid_script_pane_receives_the_frame_after_worker_delivery() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
        for off_frame in [false, true] {
            let raster = Raster::new(
                "Image",
                2,
                3,
                vec![vec![1.; 6]],
                GeoTransform { origin_x: 100., origin_y: 500., pixel_width: 2., pixel_height: -3. },
                Crs::from_epsg(3857).unwrap(),
                None,
                ColorHint::Gray,
                "UInt8",
            )
            .unwrap();
            let bytes = geotiff::write(&raster, 0).unwrap();
            let expected =
                rustgis_engine::box_edit::Frame::from_grid(&geotiff::read_image_grid(std::io::Cursor::new(&bytes)).unwrap()).unwrap();
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            let image = app.session.map_mut().add_raster("Image", rustgis_engine::map::RasterLayer::from_bytes(raster, "image.tif", bytes));
            app.reads_off_frame = off_frame;
            start_script(&mut app, format!("raster.imageGrid {}", json!({"layer":image})));
            let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while crate::readjob::land(&mut app) {
                assert!(std::time::Instant::now() < end, "grid script never landed");
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: await the script worker's real frame delivery
            }
            assert!(app.workflow.script_started.is_empty());
            let run = app.workflow.script_last.as_ref().unwrap();
            assert!(run.error.is_none(), "{:?}", app.workflow.script_out);
            assert_eq!(run.ran.len(), 1);
            assert_eq!(serde_json::from_value::<rustgis_engine::box_edit::Frame>(run.ran[0].result.clone()).unwrap(), expected);
            assert!(app.workflow.script_out.iter().all(|(_, error)| !error));
        }
    }

    /// Line Of Sight from the Workflows pane reads the file of a raster read in place on a thread
    /// of its own, then shows its answer in the section (#4597): a wall only the file has hides the
    /// target, and no overview is said. Landing with another section open, it leaves that one alone.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_line_of_sight_from_the_pane_reads_the_file_first() {
        use rustgis_engine::data::{loss::LossCode, raster};
        const N: u32 = 256;
        let grid = |n: u32, z: Vec<f32>| {
            let cell = 2560.0 / f64::from(n);
            let gt = raster::GeoTransform { origin_x: 500_000.0, origin_y: 5_450_000.0, pixel_width: cell, pixel_height: -cell };
            raster::Raster::new("dem", n, n, vec![z], gt, raster::Crs::from_epsg(32631).unwrap(), None, raster::ColorHint::Gray, "Float32")
                .unwrap()
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dem.tif");
        // The file has a wall two cells wide; the overview the layer holds is flat.
        let file = grid(N, (0..N * N).map(|i| if matches!(i % N, 128 | 129) { 150.0 } else { 100.0 }).collect());
        raster::cogwrite::write_file(&file, 0, &path).unwrap();
        let mut held = grid(64, vec![100.0; 64 * 64]);
        held.overview = Some((N, N));
        held.set_embedded_source_revision(raster::FileRevision::of(&path).unwrap());
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        app.session.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        let layer = app.session.map_mut().layers.iter_mut().find_map(|l| l.raster.as_mut()).unwrap();
        (layer.tiled, layer.data) = (true, Some(rustgis_engine::data::raster::LayerPixels::new(std::sync::Arc::new(held))));
        let flat = dir.path().join("flat.tif");
        raster::cogwrite::write_file(&grid(64, vec![100.0; 64 * 64]), 0, &flat).unwrap();
        app.session.run("layer.addData", &json!({"path": flat.display().to_string()})).unwrap();
        app.reads_off_frame = true;
        let at = |x: f64| {
            let c = file.transformer().to_lonlat(rustgis_engine::geom::Coord::new(500_000.0 + x, 5_448_725.0)).unwrap();
            json!([c.x, c.y])
        };
        let params = json!({"layer": "dem", "from": at(105.0), "to": at(2455.0)});
        let on_flat = json!({"layer": "flat", "from": at(105.0), "to": at(2455.0)});
        let landed = |app: &mut RustGisApp| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while crate::readjob::land(app) {
                assert!(std::time::Instant::now() < end, "the line of sight never landed");
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the read to land
            }
        };
        app.workflow.section = "lineOfSight";
        // This is the window's thread, as `run_inner` marks it: the command waits for no file here.
        app.session.statistics_need_read_ahead(true);
        run(&mut app, "analysis.lineOfSight", params.clone());
        assert_eq!(crate::readjob::under_way(&app), Some("Line Of Sight"), "read on its thread first");
        assert!(app.workflow.result.is_none(), "the answer comes as it lands: {:?}", app.workflow.result);
        landed(&mut app);
        assert_eq!(app.workflow.result.as_ref().map(|r| r["visible"].clone()), Some(json!(false)), "{:?}", app.workflow.error);
        // A newer run over a raster held whole, answered at once while this one is read: it stays.
        run(&mut app, "analysis.lineOfSight", params.clone());
        run(&mut app, "analysis.lineOfSight", on_flat);
        assert_eq!(app.workflow.result.as_ref().map(|r| r["visible"].clone()), Some(json!(true)), "{:?}", app.workflow.error);
        landed(&mut app);
        assert_eq!(app.workflow.result.as_ref().map(|r| r["visible"].clone()), Some(json!(true)), "the older run's answer replaced it");
        // Landed with another section open: nothing of it is shown there.
        run(&mut app, "analysis.lineOfSight", params.clone());
        app.workflow.section = "interpolate";
        landed(&mut app);
        assert!(app.workflow.result.is_none() && app.workflow.error.is_none());
        assert_eq!(app.session.map().layers.len(), 6, "every line was added");
        // A read whose thread can't start isn't made on the frame instead: refused, to retry, from
        // the pane and from the app's commands.
        app.workflow.section = "lineOfSight";
        app.reads.fail_spawn = true;
        run(&mut app, "analysis.lineOfSight", params.clone());
        let shown = app.workflow.error.clone().unwrap_or_default();
        assert!(shown.contains("worker could not start") && app.workflow.result.is_none(), "{shown:?} {:?}", app.workflow.result);
        let e = app.run("analysis.lineOfSight", params).unwrap_err();
        assert!(e.contains("worker could not start"), "{e}");
        assert_eq!(app.session.map().layers.len(), 6, "a refused run adds no line");
        assert!(app.session.notices.iter().all(|n| n.loss() != Some(LossCode::ApproximatedOverview)), "{:?}", app.session.notices);
    }

    /// Simulation from the Workflows pane makes its points on a thread of its own (#5622): the
    /// section shows the latest run's answer as it lands, and nothing in another section. A run
    /// whose thread can't start is refused, not made on the frame.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_simulation_from_the_pane_runs_off_the_window() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let layers = app.session.map().layers.len();
        let simulate = |app: &mut RustGisApp, name: &str| {
            run(app, "analysis.simulate", json!({"layer": "Countries", "count": 1, "name": name}));
        };
        let landed = |app: &mut RustGisApp| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while crate::readjob::land(app) {
                assert!(std::time::Instant::now() < end, "the simulation never landed");
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the points to land
            }
        };
        app.workflow.section = "simulation";
        simulate(&mut app, "first");
        assert_eq!(crate::readjob::under_way(&app), Some("Simulation"));
        assert_eq!(app.session.map().layers.len(), layers, "nothing is added before it lands");
        assert!(app.workflow.simulate_request.1 && app.workflow.result.is_none(), "it says Running…");
        simulate(&mut app, "second");
        landed(&mut app);
        assert_eq!(app.session.map().layers.len(), layers + 2);
        assert!(!app.workflow.simulate_request.1);
        let second = app.session.map().layer_by_name("second").unwrap();
        assert_eq!(app.workflow.result, Some(json!({"layer": second.id, "points": second.dataset.features.len()})));

        simulate(&mut app, "third");
        app.workflow.section = "explore";
        landed(&mut app);
        assert!(app.session.map().layer_by_name("third").is_some());
        assert!(!app.workflow.simulate_request.1 && app.workflow.result.is_none() && app.workflow.error.is_none());

        app.workflow.section = "simulation";
        app.reads.fail_spawn = true;
        simulate(&mut app, "refused");
        assert!(app.workflow.error.as_ref().is_some_and(|e| e.contains("worker could not start")), "{:?}", app.workflow.error);
        assert!(!app.workflow.simulate_request.1);
        assert!(app.run("analysis.simulate", json!({"layer": "Countries"})).unwrap_err().contains("worker could not start"));
        assert_eq!(app.session.map().layers.len(), layers + 3, "a refused run adds no points");

        // Values refused while a run is going: it adds its points, and what is said of them stays.
        app.reads.fail_spawn = false;
        simulate(&mut app, "older");
        app.workflow.number = "abc".into();
        run_simulation(&mut app);
        let refused = app.workflow.error.clone();
        assert!(refused.is_some() && !app.workflow.simulate_request.1);
        landed(&mut app);
        assert!(app.session.map().layer_by_name("older").is_some());
        assert_eq!((&app.workflow.result, &app.workflow.error), (&None, &refused));

        // Another project opened meanwhile: its Simulation section shows nothing of this run.
        simulate(&mut app, "left");
        app.run("project.new", json!({})).unwrap();
        landed(&mut app);
        assert_eq!((app.workflow.simulate_request.1, &app.workflow.result, &app.workflow.error), (false, &None, &None));
    }

    /// Data Engineering and Exploratory Analysis read the layer's rows on a thread of their own
    /// (#5768): the section says Running… and shows the latest run's answer as it lands, none of
    /// another section's or another project's.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_profile_and_an_exploration_from_the_pane_run_off_the_window() {
        let landed = |app: &mut RustGisApp| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while crate::readjob::land(app) {
                assert!(std::time::Instant::now() < end, "the rows were never read");
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the read to land
            }
        };
        let asked = json!({"layer": "Cities"});
        for (section, command, name) in
            [("profile", "data.profile", "Data Engineering"), ("explore", "data.explore", "Exploratory Analysis")]
        {
            let mut app = RustGisApp::with_sample();
            let here = app.session.run(command, &asked).unwrap();
            app.reads_off_frame = true;
            app.workflow.section = section;
            run(&mut app, command, asked.clone());
            assert_eq!(crate::readjob::under_way(&app), Some(name));
            assert!(app.workflow.rows_request.1 == Some(command) && app.workflow.result.is_none(), "it says Running…");
            landed(&mut app);
            assert_eq!((app.workflow.rows_request.1, &app.workflow.result), (None, &Some(here)));

            // Run by its id, such as by a shortcut, it reads there too, but the pane didn't ask and
            // shows nothing of it.
            app.workflow.result = None;
            assert_eq!(app.run(command, asked.clone()).unwrap()["started"], name);
            landed(&mut app);
            assert!(app.workflow.result.is_none() && app.workflow.error.is_none());

            // Another section, or another project, opened meanwhile shows nothing of it.
            run(&mut app, command, asked.clone());
            app.workflow.section = "similar";
            landed(&mut app);
            assert_eq!((app.workflow.rows_request.1, &app.workflow.result, &app.workflow.error), (None, &None, &None));
            app.workflow.section = section;
            run(&mut app, command, asked.clone());
            app.run("project.new", json!({})).unwrap();
            landed(&mut app);
            assert_eq!((app.workflow.rows_request.1, &app.workflow.result, &app.workflow.error), (None, &None, &None));

            // Neither does a project a script opened, past the app: an answer already shown goes too.
            let mut app = RustGisApp::with_sample();
            app.reads_off_frame = true;
            app.workflow.section = section;
            app.follow_project_replacement();
            // Answered, still read, and still read with another section shown meanwhile.
            for (answered, away) in [(true, false), (false, false), (false, true)] {
                run(&mut app, command, asked.clone());
                if answered {
                    landed(&mut app);
                    assert!(app.workflow.result.is_some());
                }
                if away {
                    app.workflow.section = "interop";
                }
                app.session.run("project.new", &json!({})).unwrap();
                app.follow_project_replacement();
                landed(&mut app);
                assert_eq!((app.workflow.rows_request.1, &app.workflow.result, &app.workflow.error), (None, &None, &None));
                app = RustGisApp::with_sample();
                app.reads_off_frame = true;
                app.workflow.section = section;
                app.follow_project_replacement();
            }

            // A thread that doesn't start refuses the read, to retry: it isn't made on the window.
            app.reads.fail_spawn = true;
            run(&mut app, command, asked.clone());
            assert!(app.workflow.error.as_deref().is_some_and(|e| e.contains("worker could not start")), "{:?}", app.workflow.error);
            assert_eq!((app.workflow.rows_request.1, &app.workflow.result), (None, &None));
        }
    }

    /// Mensuration works a volume out on a thread of its own (#5183), and shows only the latest
    /// measurement asked for, in its own section and project; one with nothing to read is made at once.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_volume_from_the_pane_runs_off_the_window() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let landed = |app: &mut RustGisApp| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while crate::readjob::land(app) {
                assert!(std::time::Instant::now() < end, "the volume was never worked out");
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the read to land
            }
        };
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.1, pixel_height: -0.1 };
        let cells = (0..100u8).map(f32::from).collect();
        let r = Raster::new("dem", 10, 10, vec![cells], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let mut app = RustGisApp::with_sample();
        app.session.map_mut().add_raster("dem", rustgis_engine::map::RasterLayer::from_path(r, "dem.tif"));
        let asked = |kind: &str| json!({"layer": "dem", "kind": kind, "points": [[0.1, 0.1], [0.9, 0.1], [0.9, 0.9]]});
        let here = app.session.run("raster.measure", &asked("volume")).unwrap();
        app.reads_off_frame = true;
        app.workflow.section = "mensuration";
        run(&mut app, "raster.measure", asked("volume"));
        assert_eq!(crate::readjob::under_way(&app), Some("Mensuration Tools"));
        assert!(app.workflow.measure_request.1 && app.workflow.result.is_none(), "it says Running…");
        landed(&mut app);
        assert_eq!((app.workflow.measure_request.1, &app.workflow.result), (false, &Some(here)));
        assert_eq!(app.session.measurements.len(), 2);

        // Nothing to read: made at once, behind no read under way. A refusal is shown too.
        run(&mut app, "raster.measure", asked("volume"));
        run(&mut app, "raster.measure", asked("area"));
        assert!(!app.workflow.measure_request.1 && app.workflow.result.as_ref().is_some_and(|r| r["kind"] == "area"));
        landed(&mut app);
        assert_eq!(app.workflow.result.as_ref().unwrap()["kind"], "area", "the older one doesn't replace it");
        run(&mut app, "raster.measure", asked("distance"));
        assert_eq!(crate::readjob::under_way(&app), None);
        assert!(!app.workflow.measure_request.1 && app.workflow.result.as_ref().is_some_and(|r| r["kind"] == "distance"));
        run(&mut app, "raster.measure", json!({"layer": "dem", "kind": "volume", "points": [[0.1, 0.1]]}));
        assert!(!app.workflow.measure_request.1 && app.workflow.error.as_deref().is_some_and(|e| e.contains("three or more")));
        // A layer that is no name or id is refused, not taken for the active one.
        app.session.active_layer = app.session.map().layer_by_name("dem").map(|l| l.id);
        for layer in [json!({}), json!(true)] {
            let mut p = asked("volume");
            p["layer"] = layer.clone();
            let made = app.session.measurements.len();
            assert!(crate::readjob::run(&mut app, "raster.measure", p).unwrap_err().contains("name or id"), "{layer}");
            assert_eq!((crate::readjob::under_way(&app), app.session.measurements.len()), (None, made), "{layer}");
        }

        // Another section, or another project, opened meanwhile shows nothing of it.
        run(&mut app, "raster.measure", asked("volume"));
        app.workflow.section = "similar";
        landed(&mut app);
        assert_eq!((app.workflow.measure_request.1, &app.workflow.result, &app.workflow.error), (false, &None, &None));
        app.workflow.section = "mensuration";
        run(&mut app, "raster.measure", asked("volume"));
        app.run("project.new", json!({})).unwrap();
        landed(&mut app);
        assert_eq!((app.workflow.measure_request.1, &app.workflow.result, &app.workflow.error), (false, &None, &None));
    }

    /// Another layer picked while a profile or an exploration is under way, or after it: the answer
    /// about the first one isn't shown under the new one's name (#5768).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn another_layer_picked_leaves_a_profile_and_an_exploration() {
        use egui_kittest::kittest::Queryable as _;
        for (section, command) in [("profile", "data.profile"), ("explore", "data.explore")] {
            for answered in [true, false] {
                let mut app = RustGisApp::with_sample();
                app.reads_off_frame = true;
                app.workflow.section = section;
                app.workflow.layer = "Cities".into();
                run(&mut app, command, json!({"layer": "Cities"}));
                let landed = |app: &mut RustGisApp| {
                    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
                    while crate::readjob::land(app) {
                        assert!(std::time::Instant::now() < end, "the rows were never read");
                        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the read to land
                    }
                };
                if answered {
                    landed(&mut app);
                    assert!(app.workflow.result.is_some());
                }
                let mut fonts = false;
                let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(500.0, 900.0)).build_ui_state(
                    move |ui, app: &mut RustGisApp| {
                        if !fonts {
                            crate::theme::install_fonts(ui.ctx(), &[], None);
                            fonts = true;
                            return;
                        }
                        workflows(app, ui, &Tokens::light());
                    },
                    app,
                );
                // While the read is under way the spinner keeps the frames coming.
                h.run_steps(4);
                assert_eq!(h.state().workflow.result.is_some(), answered, "the same layer keeps its answer");
                let picker = |n: &egui_kittest::Node<'_>| n.value().as_deref() == Some("Cities");
                h.query_all_by_role(egui::accesskit::Role::ComboBox).find(picker).expect("the layer picker").click();
                h.run_steps(4);
                h.get_by_label("Countries").click();
                h.run_steps(4);
                landed(h.state_mut());
                let w = &h.state().workflow;
                assert_eq!((w.layer.as_str(), w.rows_request.1, &w.result, &w.error), ("Countries", None, &None, &None));
            }
        }
    }

    /// A Script pane run works its tools out on a thread of its own: the results say Running…
    /// until it lands, runs land in the order asked, and one cancelled or left says so.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_scripts_tools_run_on_a_thread_and_land_in_the_pane() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let layers = app.session.map().layers.len();
        let script = r#"gp.run {"tool": "buffer", "params": {"input": "Cities", "distance": 100}}"#.to_string();
        let landed = |app: &mut RustGisApp| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while crate::readjob::land(app) {
                assert!(std::time::Instant::now() < end, "the script never landed");
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for script completion
            }
        };
        // The results say Running… until it lands, then each line's result, as Run #1.
        start_script(&mut app, script.clone());
        assert_eq!(app.workflow.script_out, vec![("Running…".to_string(), false)]);
        assert_eq!(app.session.map().layers.len(), layers, "nothing added before it lands");
        landed(&mut app);
        assert_eq!(app.session.map().layers.len(), layers + 1);
        assert!(
            app.workflow.script_out.first().is_some_and(|(l, err)| !err && l.starts_with("gp.run → ")),
            "{:?}",
            app.workflow.script_out
        );
        assert_eq!(app.workflow.script_last.as_ref().map(|r| r.n), Some(1));
        // Run twice: the second waits for the first, and each lands as its own run.
        start_script(&mut app, script.clone());
        start_script(&mut app, script.clone());
        landed(&mut app);
        assert_eq!(app.session.map().layers.len(), layers + 3);
        assert_eq!(app.workflow.script_last.as_ref().map(|r| r.n), Some(3));
        assert!(app.workflow.script_started.is_empty());
        // Cancelled: nothing added, and the results say so.
        start_script(&mut app, script.clone());
        app.reads.cancel_for_tests();
        landed(&mut app);
        assert_eq!(app.session.map().layers.len(), layers + 3);
        assert_eq!(app.workflow.script_out, vec![("Run Script was cancelled".to_string(), true)]);
        // Another project opened meanwhile: it is left, and the notice names it as a script; the
        // pane starts blank for the new project (#1511).
        start_script(&mut app, script);
        app.session.run("project.new", &Value::Null).unwrap();
        landed(&mut app);
        start_over_in_another_project(&mut app);
        assert!(app.workflow.script_out.is_empty() && app.workflow.script_last.is_none());
        assert!(app.session.notices.iter().any(|n| n.text == "Run Script was left: another project was opened"));
    }

    /// Another project opening starts the Script pane blank, whoever opened it (#1511): the
    /// script, written or run, its results and the count, at once, a run still to land or not. A
    /// script that opened a project itself stays, with its results, as its first run there.
    #[test]
    fn another_project_starts_the_script_pane_blank() {
        let mut app = RustGisApp::with_sample();
        let blank =
            |app: &RustGisApp| app.workflow.script.is_empty() && app.workflow.script_out.is_empty() && app.workflow.script_last.is_none();
        let ran = |line: &str| crate::Landed::Ran(Ok(json!({"ran": [{"line": 1, "command": line, "result": null}]})));
        let ask = |app: &mut RustGisApp| app.workflow.script_started.push_back(started(app.session.opened, ""));
        // Shown first: its own project's results stay, and the count goes on.
        start_over_in_another_project(&mut app);
        app.workflow.script = "select.all".to_string();
        for _ in 0..3 {
            ask(&mut app);
            script_ran(&mut app, ran("select.all"));
        }
        start_over_in_another_project(&mut app);
        assert_eq!(app.workflow.script_out.len(), 1, "kept in its own project");
        assert_eq!(app.workflow.script_last.as_ref().map(|r| r.n), Some(3));
        // A script that opened the project itself, after Run #3: it stays, with its results, as
        // Run #1 of the project it opened.
        app.workflow.script = "project.sample".to_string();
        ask(&mut app);
        app.session.run("project.sample", &Value::Null).unwrap();
        script_ran(&mut app, ran("project.sample"));
        start_over_in_another_project(&mut app);
        assert_eq!(app.workflow.script, "project.sample");
        assert_eq!(app.workflow.script_out.len(), 1);
        assert_eq!(app.workflow.script_last.as_ref().map(|r| r.n), Some(1));
        // The same with another run of the old project waiting behind it: that one is left, so
        // the results don't say Running… for it, and it adds nothing when it lands.
        ask(&mut app);
        ask(&mut app);
        app.session.run("project.sample", &Value::Null).unwrap();
        script_ran(&mut app, ran("project.sample"));
        assert_eq!(app.workflow.script_out.len(), 1, "no Running… for a run that will be left: {:?}", app.workflow.script_out);
        script_ran(&mut app, crate::Landed::NotRun("Run Script was left: another project was opened".into()));
        assert_eq!(app.workflow.script_out.len(), 1);
        assert_eq!(app.workflow.script_last.as_ref().map(|r| r.n), Some(1));
        assert!(app.workflow.script_started.is_empty());
        // Opened by a command (an agent, the assistant), the pane hidden and Details open:
        // everything goes, the window too.
        app.workflow.script_details = true;
        app.session.run("project.new", &Value::Null).unwrap();
        script_details(&mut app, &egui::Context::default());
        assert!(blank(&app) && !app.workflow.script_details);
        // A script written and never run goes too.
        app.workflow.script = "map.zoomFull".to_string();
        app.session.run("project.sample", &Value::Null).unwrap();
        start_over_in_another_project(&mut app);
        assert!(blank(&app));
        // A run under way when another project opens: the pane goes at once, so its script can't
        // be run again in the new project, and the run, left, adds nothing when it lands.
        app.workflow.script = "select.all".to_string();
        ask(&mut app);
        app.session.run("project.new", &Value::Null).unwrap();
        start_over_in_another_project(&mut app);
        assert!(blank(&app));
        // A script written meanwhile in the new project, and run: the old one lands first, left,
        // then the new one, as Run #1.
        app.workflow.script = "map.zoomFull".to_string();
        ask(&mut app);
        script_ran(&mut app, crate::Landed::NotRun("Run Script was left: another project was opened".into()));
        assert!(app.workflow.script_last.is_none(), "the left run adds nothing");
        script_ran(&mut app, ran("map.zoomFull"));
        start_over_in_another_project(&mut app);
        assert_eq!(app.workflow.script, "map.zoomFull");
        assert_eq!(app.workflow.script_last.as_ref().map(|r| r.n), Some(1));
        assert_eq!(app.workflow.script_out.len(), 1);
    }

    /// A Script pane run that waited for the one before it is timed from when that one landed,
    /// and the results say Running… while another is still to land.
    #[test]
    fn a_queued_script_run_is_timed_from_its_start() {
        let mut app = RustGisApp::with_sample();
        let asked = web_time::Instant::now() - std::time::Duration::from_secs(10);
        app.workflow.script_started.extend((0..2).map(|_| ScriptStart {
            at: 1_000,
            asked,
            opened: app.session.opened,
            script: String::new(),
        }));
        let ran: Vec<Value> = (1..=8).map(|n| json!({"line": n, "command": "select.all", "result": null})).collect();
        script_ran(&mut app, crate::Landed::Ran(Ok(json!({"ran": ran}))));
        let first = app.workflow.script_last.as_ref().map(|r| (r.secs, r.at)).unwrap();
        assert!(first.0 >= 10.0 && first.1 == 1_000, "{first:?}");
        // First, where the results' scroll starts, above its eight lines.
        assert_eq!(app.workflow.script_out.len(), 9);
        assert_eq!(app.workflow.script_out[0], ("Running…".to_string(), false));
        script_ran(&mut app, crate::Landed::NotRun("cancelled".into()));
        let second = app.workflow.script_last.as_ref().map(|r| (r.secs, r.at)).unwrap();
        assert!(second.0 < 5.0 && second.1 >= 1_010, "{second:?}");
        assert_eq!(app.workflow.script_out, vec![("cancelled".to_string(), true)]);
    }

    /// Clear empties the Script pane as another project opening does (#1511): the script, its
    /// results and count, and Details. The box keeps the focus, so Ctrl+Z brings the script back.
    /// With nothing to clear, or a run under way, the button is off.
    #[test]
    fn clear_empties_the_script_pane_and_undo_brings_the_script_back() {
        use egui_kittest::kittest::NodeT;
        let mut app = RustGisApp::with_sample();
        app.workflow.script = "map.zoomFull".to_string();
        script_ran(&mut app, crate::Landed::Ran(Ok(json!({"ran": [{"line": 1, "command": "map.zoomFull", "result": null}]}))));
        // Details open (its window isn't drawn here: it would sit over the button the pointer clicks).
        app.workflow.script_details = true;
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(900.0, 800.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                script_pane(app, ui, &Tokens::light());
            },
            app,
        );
        h.run();
        let on = |h: &egui_kittest::Harness<'_, RustGisApp>| !h.get_by_label("Clear").accesskit_node().is_disabled();
        assert!(on(&h));
        h.get_by_label("Clear").click();
        h.run();
        let w = &h.state().workflow;
        assert!(w.script.is_empty() && w.script_out.is_empty() && w.script_last.is_none(), "script, results and count");
        assert!(!w.script_details, "Details closes with the run it showed");
        assert!(h.get_by_role(egui::accesskit::Role::MultilineTextInput).is_focused(), "the box keeps the focus");
        assert!(!on(&h), "nothing left to clear");
        // The box's own undo brings the script back, with nothing clicked first.
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
        h.run();
        assert_eq!(h.state().workflow.script, "map.zoomFull");
        assert!(h.state().workflow.script_last.is_none(), "the results stay gone");
        // A run under way: off, as its results would land in the emptied pane.
        h.state_mut().workflow.script_started.push_back(started(0, ""));
        h.run();
        assert!(!on(&h));
    }

    /// Load… reads a script file in place of the pane's script, emptying its results as Clear
    /// does, and Ctrl+Z brings the old script back; a cancelled picker and a file that isn't UTF-8
    /// text leave it (the latter said), and it is off while a run is under way.
    #[test]
    fn load_reads_a_script_file_in_place_of_the_panes() {
        let dir = std::env::temp_dir().join(format!("rustgis-script-load-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (good, bad) = (dir.join("zoom.txt"), dir.join("latin1.txt"));
        std::fs::write(&good, "map.zoomFull\n").unwrap();
        std::fs::write(&bad, b"map.new {\"name\": \"Espa\xf1a\"}").unwrap();
        let mut app = RustGisApp::with_sample();
        app.workflow.script = "kept".into();
        script_ran(&mut app, crate::Landed::Ran(Ok(json!({"ran": [{"line": 1, "command": "map.zoomFull", "result": null}]}))));
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(900.0, 800.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                script_pane(app, ui, &Tokens::light());
            },
            app,
        );
        h.run();
        let load = |h: &mut egui_kittest::Harness<'_, RustGisApp>, path: Option<&std::path::Path>| {
            crate::dialogs::PICKED.with(|c| *c.borrow_mut() = path.map(|p| p.display().to_string()));
            h.get_by_label("Load…").click();
            h.run();
        };
        load(&mut h, None);
        assert_eq!(h.state().workflow.script, "kept", "a cancelled picker changes nothing");
        assert!(h.state().workflow.script_last.is_some());
        load(&mut h, Some(&bad));
        assert_eq!(h.state().workflow.script, "kept", "a file that isn't UTF-8 leaves the script");
        assert!(h.state().workflow.script_last.is_some());
        assert!(h.state().session.notices.iter().any(|n| n.text == "latin1.txt isn't UTF-8 text"), "{:?}", h.state().session.notices);
        let said = h.state().session.notices.len();
        load(&mut h, Some(&good));
        let w = &h.state().workflow;
        assert_eq!(w.script, "map.zoomFull\n");
        assert!(w.script_out.is_empty() && w.script_last.is_none(), "the results go, as with Clear");
        assert_eq!(h.state().session.notices.len(), said, "a clean file says nothing");
        assert!(h.get_by_role(egui::accesskit::Role::MultilineTextInput).is_focused(), "the box has the focus");
        // The box's own undo brings the old script back, with nothing clicked first.
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
        h.run();
        assert_eq!(h.state().workflow.script, "kept", "Ctrl+Z brings it back");
        assert!(h.state().workflow.script_last.is_none(), "the results stay gone");
        // A run under way: off, as its results would land in the replaced script.
        h.state_mut().workflow.script_started.push_back(started(0, ""));
        h.run();
        assert!(egui_kittest::kittest::NodeT::accesskit_node(&h.get_by_label("Load…")).is_disabled());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// In the browser and on a phone, Load… asks the shell's `"script"` picker; its file opens in
    /// the pane on the next frame, a cancelled one (an empty answer) changes nothing, and one
    /// landing while a run is under way is refused and said.
    #[test]
    fn a_script_from_the_shells_picker_opens_in_the_pane() {
        use std::sync::{Arc, Mutex};
        let mut app = RustGisApp::with_sample();
        app.workflow.script = "kept".into();
        let asked = Arc::new(Mutex::new(Vec::<String>::new()));
        let ask = asked.clone();
        app.services.open_async = Some(Box::new(move |purpose| ask.lock().unwrap().push(purpose.to_string())));
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(900.0, 800.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                app.logic(ui.ctx());
                script_pane(app, ui, &Tokens::light());
            },
            app,
        );
        h.run();
        h.get_by_label("Load…").click();
        h.run();
        assert_eq!(*asked.lock().unwrap(), ["script"]);
        h.state_mut().open_picked(crate::SCRIPT_PICK, &[]).unwrap();
        h.run();
        assert_eq!(h.state().workflow.script, "kept", "a cancelled picker changes nothing");
        assert!(h.state_mut().open_picked(&format!("{}bad.txt", crate::SCRIPT_PICK), b"\xff").is_err());
        let big = vec![b'#'; crate::SCRIPT_FILE_MAX_BYTES + 1];
        assert!(h.state_mut().open_picked(&format!("{}big.txt", crate::SCRIPT_PICK), &big).is_err());
        assert!(h.state().session.notices.iter().any(|n| n.text == "big.txt is larger than 1 MB"));
        h.run();
        assert_eq!(h.state().workflow.script, "kept");
        // A byte-order mark (Notepad's UTF-8) isn't kept: the first line's command stays known.
        let said = h.state().session.notices.len();
        h.state_mut().open_picked(&format!("{}zoom.txt", crate::SCRIPT_PICK), b"\xEF\xBB\xBFmap.zoomFull").unwrap();
        h.run();
        assert_eq!(h.state().workflow.script, "map.zoomFull");
        assert_eq!(h.state().session.notices.len(), said, "a clean file says nothing");
        assert_eq!(h.state().ui.right, Some(crate::RightPane::Script));
        h.state_mut().workflow.script_started.push_back(started(0, ""));
        assert!(h.state_mut().open_picked(&format!("{}other.txt", crate::SCRIPT_PICK), b"map.new").is_err());
        h.run();
        assert_eq!(h.state().workflow.script, "map.zoomFull", "not while a run is under way");
        assert!(h.state().session.notices.iter().any(|n| n.text == "Wait for the run to finish"), "{:?}", h.state().session.notices);
    }

    /// A run refused as it's asked, while another runs on a thread, lands at once as its own: each
    /// one's stop is read in the script it was asked with, and the one on the thread keeps its
    /// own when it lands (#2815).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_run_refused_while_another_runs_keeps_each_ones_script() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let at = |app: &RustGisApp| stopped_at(app).map(|s| (s.line, s.column));
        let first = "gp.run {\"tool\": \"buffer\", \"params\": {\"input\": \"Cities\", \"distance\": 100}}\nlayer.rename {\"layer\": \"Nope\", \"name\": \"x\"}";
        app.workflow.script = first.to_string();
        start_script(&mut app, first.to_string());
        assert!(script_running(&app));
        // Refused before it can wait behind the first: its error names its line 1.
        let refused = "map.zoomFull\nraster.imageGrid {}";
        app.workflow.script = refused.to_string();
        start_script(&mut app, refused.to_string());
        let e = app.workflow.script_last.as_ref().and_then(|r| r.error.clone()).unwrap_or_default();
        assert!(e.starts_with("line 1 (map.zoomFull)"), "{e}");
        assert_eq!(at(&app), Some((1, None)), "read in the refused script");
        // The first lands: its stop, line 2, is read in its own script.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while crate::readjob::land(&mut app) {
            assert!(std::time::Instant::now() < end, "the script never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the run to land
        }
        assert!(!script_running(&app));
        assert_eq!(at(&app), None, "the box holds the refused script");
        app.workflow.script = first.to_string();
        assert_eq!(at(&app), Some((2, None)), "read in the first script");
    }

    /// A run that stops marks its line, and its column for JSON that doesn't read, while the script
    /// is the one it ran (#2815); a click on its error puts the cursor there.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_stopped_run_marks_its_line_and_its_error_goes_there() {
        let stopped = |app: &mut RustGisApp, script: &str| {
            app.workflow.script = script.to_string();
            let e = app.session.run("script.run", &json!({"script": script})).unwrap_err();
            script_ran(app, crate::Landed::Ran(Err(e.clone())));
            e
        };
        let at = |app: &RustGisApp| stopped_at(app).map(|s| (s.line, s.column));
        let mut app = RustGisApp::with_sample();
        // The last line, then the first.
        stopped(&mut app, "map.zoomFull\nno.such {}");
        assert_eq!(at(&app), Some((2, None)));
        let e = stopped(&mut app, "no.such {}\nmap.zoomFull");
        assert_eq!(at(&app), Some((1, None)), "{e}");
        // Edited: no mark, and back to the text it ran, the mark again.
        app.workflow.script.push('x');
        assert_eq!(at(&app), None);
        app.workflow.script.pop();
        assert_eq!(at(&app), Some((1, None)));
        // Run again, on a thread as the desktop runs it: the mark goes as the run starts, and comes
        // back where it stops again. A run that didn't stop leaves none.
        let script = "gp.run {\"tool\": \"buffer\", \"params\": {\"input\": \"Cities\", \"distance\": 100}}\nlayer.rename {\"layer\": \"Nope\", \"name\": \"x\"}";
        stopped(&mut app, script);
        assert_eq!(at(&app), Some((2, None)));
        app.reads_off_frame = true;
        start_script(&mut app, script.to_string());
        assert_eq!(at(&app), None, "while it runs");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while crate::readjob::land(&mut app) {
            assert!(std::time::Instant::now() < end, "the script never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the run to land
        }
        assert_eq!(at(&app), Some((2, None)), "stopped again");
        app.reads_off_frame = false;
        script_ran(&mut app, crate::Landed::Ran(Ok(json!({"ran": []}))));
        assert_eq!(at(&app), None);
        // Edited while it ran: no mark on the text the box holds, and back to the text that ran
        // (undo), the mark where that text stopped.
        app.workflow.script_started.push_back(started(app.session.opened, "no.such {}"));
        app.workflow.script = "map.zoomFull\nno.such {}".into();
        script_ran(&mut app, crate::Landed::Ran(Err("line 1: unknown command 'no.such'".into())));
        assert_eq!(at(&app), None);
        app.workflow.script = "no.such {}".into();
        assert_eq!(at(&app), Some((1, None)), "restored");
        // An error naming no line.
        app.workflow.script = "map.zoomFull".into();
        script_ran(&mut app, crate::Landed::NotRun("cancelled".into()));
        assert_eq!(at(&app), None);
        // JSON that doesn't read, after two lines; a click on the error goes to its column.
        let (first, second, third) = ("# move\n", "map.zoomFull\n", r#"layer.rename {"layer": }"#);
        // The JSON stops reading at the closing brace, the line's last character.
        let column = third.chars().count();
        let e = stopped(&mut app, &format!("{first}{second}{third}"));
        assert_eq!(at(&app), Some((3, Some(column))), "{e}");
        // The cursor goes to the error: the characters of the two lines before it, and its column.
        let error_at = first.chars().count() + second.chars().count() + (column - 1);
        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(900.0, 800.0))
            .build_ui_state(|ui, app: &mut RustGisApp| script_pane(app, ui, &Tokens::light()), app);
        h.run();
        let box_id = egui::Id::unique("script_text");
        let cursor = |h: &egui_kittest::Harness<'_, RustGisApp>| crate::widgets::cursor_range(&h.ctx, box_id).map(|r| r.primary.index.0);
        assert_ne!(cursor(&h), Some(error_at));
        h.get_by_label(&e).click();
        h.run();
        assert_eq!(cursor(&h), Some(error_at), "line 3, column {column}");
        assert!(h.ctx.memory(|m| m.has_focus(box_id)));
        // From the keyboard: the error takes the focus (Tab), and Enter goes there too.
        crate::widgets::set_cursor_range(&h.ctx, box_id, egui::text::CCursorRange::one(egui::text::CCursor::new(0)));
        h.get_by_label(&e).focus();
        h.run();
        assert_eq!(cursor(&h), Some(0), "moved away first");
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(cursor(&h), Some(error_at), "by the keyboard");
        // Edited since: the error no longer goes anywhere.
        h.state_mut().workflow.script.insert(0, '\n');
        h.run();
        let before = cursor(&h);
        h.get_by_label(&e).click();
        h.run();
        assert_eq!(cursor(&h), before);
    }

    /// Ctrl+F opens the find bar on the box's selection (#2996): it counts the matches, Enter and
    /// Shift+Enter go round them, and Escape closes it with the cursor on the current one.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn ctrl_f_finds_in_the_script_and_escape_leaves_the_cursor_on_the_match() {
        use egui::{Event, Key, Modifiers};
        use egui_kittest::kittest::Queryable;
        let script = "layer.rename {\"layer\": \"Cities\"}\nmap.zoomFull\n# Cities again";
        let mut h = find_harness(script);
        let box_id = egui::Id::unique("script_text");
        let cursor = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            crate::widgets::cursor_range(&h.ctx, box_id).map(|r| (r.secondary.index.0, r.primary.index.0))
        };
        let first = script.find("Cities").unwrap();
        let second = script.rfind("Cities").unwrap();
        // Ctrl+F in the box with nothing selected: a bar with an empty field, and no count.
        h.ctx.memory_mut(|m| m.request_focus(box_id));
        h.run();
        assert!(h.query_by_label("Close (Esc)").is_none(), "closed until asked");
        h.key_press_modifiers(Modifiers::COMMAND, Key::F);
        h.run();
        h.get_by_label("Close (Esc)");
        h.event(Event::Text("cities".into()));
        h.run();
        h.get_by_label("1 of 2");
        // Enter goes on, Shift+Enter back; both round.
        h.key_press(Key::Enter);
        h.run();
        h.get_by_label("2 of 2");
        h.key_press(Key::Enter);
        h.run();
        h.get_by_label("1 of 2");
        h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
        h.run();
        h.get_by_label("2 of 2");
        // Escape closes the bar, the box has the focus and the current match selected.
        h.key_press(Key::Escape);
        h.run();
        assert!(h.query_by_label("Close (Esc)").is_none(), "closed");
        assert_eq!(cursor(&h), Some((second, second + "Cities".len())));
        assert!(h.ctx.memory(|m| m.has_focus(box_id)));
        assert_eq!(h.state().workflow.script, script, "finding changes nothing");
        // Opened on a selection, it looks for it, and the first match from there is current.
        crate::widgets::set_cursor_range(
            &h.ctx,
            box_id,
            egui::text::CCursorRange::two(egui::text::CCursor::new(first), egui::text::CCursor::new(first + 6)),
        );
        h.key_press_modifiers(Modifiers::COMMAND, Key::F);
        h.run();
        h.get_by_label("1 of 2");
        // Match Whole Word: "Citi" is in both places as a prefix, and in neither as a word.
        h.event(Event::Text("Citi".into()));
        h.run();
        h.get_by_label("1 of 2");
        h.get_by_label("Match Whole Word").click();
        h.run();
        h.get_by_label("No results");
        h.get_by_label("Match Whole Word").click();
        h.run();
        h.get_by_label("1 of 2");
        // Typing goes on in the field after a toggle was clicked ("Citix" is nowhere).
        h.event(Event::Text("x".into()));
        h.run();
        h.get_by_label("No results");
        h.key_press(Key::Backspace);
        h.run();
        h.get_by_label("1 of 2");
        // Text typed in the box, with the bar open, ahead of the current match: the matches shift,
        // so the current one is the first from the cursor, not the one that now holds its index.
        h.ctx.memory_mut(|m| m.request_focus(box_id));
        h.run();
        crate::widgets::set_cursor_range(&h.ctx, box_id, egui::text::CCursorRange::one(egui::text::CCursor::new(0)));
        h.event(Event::Text("cities cities ".into()));
        h.run();
        h.get_by_label("3 of 4");
    }

    /// The query has a length limit, so a pasted one cannot make each change of the script cost its
    /// length times the script's (#2996): the field takes 200 characters and no more.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_find_query_is_limited_in_length() {
        use egui::{Event, Key, Modifiers};
        use egui_kittest::kittest::Queryable;
        let mut h = find_harness(&"a".repeat(400));
        let box_id = egui::Id::unique("script_text");
        h.ctx.memory_mut(|m| m.request_focus(box_id));
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::F);
        h.run();
        h.event(Event::Text("a".repeat(400)));
        h.run();
        // 200 characters in a script of 400: two matches. All 400 would be one.
        h.get_by_label("1 of 2");
        // What was left out is said, under the fields and in Messages.
        let cut = "The Find field takes 200 characters: 200 left out";
        h.get_by_label(cut);
        assert!(h.state().session.notices.iter().any(|n| n.text == cut), "{:?}", h.state().session.notices);
        // The Replace field takes no more either: Replace All writes it once per match, so a long
        // paste would make the script the matches times its length.
        h.get_by_label("Toggle Replace").click();
        h.run();
        h.ctx.memory_mut(|m| m.request_focus(box_id.with("find_replace")));
        h.run();
        h.event(Event::Text("b".repeat(400)));
        h.run();
        let cut = "The Replace field takes 200 characters: 200 left out";
        h.get_by_label(cut);
        // Each field keeps its own note: the Find one stays while its text stays cut, whatever
        // the Replace field is given.
        h.get_by_label("The Find field takes 200 characters: 200 left out");
        assert!(h.state().session.notices.iter().any(|n| n.text == cut), "{:?}", h.state().session.notices);
        h.get_by_label("Replace All").click();
        h.run();
        assert_eq!(h.state().workflow.script, "b".repeat(400), "200 characters for each of the two matches");
        // A change that fits takes that field's note away, and only that one.
        h.ctx.memory_mut(|m| m.request_focus(box_id.with("find_replace")));
        h.run();
        h.key_press(Key::Backspace);
        h.run();
        assert!(h.query_by_label(cut).is_none(), "the Replace note went");
        let found = "The Find field takes 200 characters: 200 left out";
        h.get_by_label(found);
        // Reopened with nothing picked, the query and its note stay; opened on a selection, the
        // query is the selection's and the note about the cut text goes with the old one.
        h.key_press(Key::Escape);
        h.run();
        let range = |a, b| egui::text::CCursorRange::two(egui::text::CCursor::new(a), egui::text::CCursor::new(b));
        crate::widgets::set_cursor_range(&h.ctx, box_id, range(0, 0));
        h.key_press_modifiers(Modifiers::COMMAND, Key::F);
        h.run();
        h.get_by_label(found);
        h.key_press(Key::Escape);
        h.run();
        crate::widgets::set_cursor_range(&h.ctx, box_id, range(0, 3));
        h.key_press_modifiers(Modifiers::COMMAND, Key::F);
        h.run();
        assert!(h.query_by_label(found).is_none(), "the note was about the old query");
    }

    /// In a browser the find shortcuts are kept from the browser's own (#2996): while the box or a
    /// field of the bar has the focus, and no longer.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_find_chords_are_taken_from_the_browser_while_the_box_or_bar_has_the_focus() {
        use egui::{Key, Modifiers};
        let mut h = find_harness("map.zoomFull");
        let box_id = egui::Id::unique("script_text");
        let pressed = |h: &egui_kittest::Harness<'_, RustGisApp>, key: &str, code: &str, alt: bool| {
            h.state().script_find_keys(&h.ctx).takes(key, code, true, alt, false)
        };
        let taken = |h: &egui_kittest::Harness<'_, RustGisApp>, key: &str, code: &str| pressed(h, key, code, false);
        h.ctx.memory_mut(|m| m.surrender_focus(box_id));
        h.run();
        assert!(!taken(&h, "f", "KeyF"), "the browser keeps them with the focus elsewhere");
        h.ctx.memory_mut(|m| m.request_focus(box_id));
        h.run();
        assert!(taken(&h, "f", "KeyF") && taken(&h, "h", "KeyH"), "taken in the box");
        assert!(!taken(&h, "d", "KeyD"), "and only these");
        // With Alt they are the browser's: the box takes neither.
        assert!(!pressed(&h, "f", "KeyF", true) && !pressed(&h, "h", "KeyH", true), "Ctrl+Alt is not ours");
        // On a Mac ⌘H hides the app and the box doesn't take it: only ⌘F (⌥⌘F with it).
        let os = h.ctx.os();
        h.ctx.set_os(egui::os::OperatingSystem::Mac);
        assert!(taken(&h, "f", "KeyF") && !taken(&h, "h", "KeyH"), "⌘H is not ours");
        assert!(pressed(&h, "f", "KeyF", true), "⌥⌘F opens the Replace row");
        h.ctx.set_os(os);
        let f3 = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            let taken = h.state().script_find_keys(&h.ctx);
            // Shift+F3 too, and with Ctrl neither: that one stays the browser's.
            assert!(!taken.takes("F3", "F3", true, false, false));
            taken.takes("F3", "F3", false, false, false) && taken.takes("F3", "F3", false, false, true)
        };
        assert!(!f3(&h), "F3 is the browser's while the bar is closed");
        h.key_press_modifiers(Modifiers::COMMAND, Key::F);
        h.run();
        assert!(f3(&h), "and the bar's once open");
        assert!(h.ctx.memory(|m| m.has_focus(box_id.with("find_query"))));
        assert!(taken(&h, "f", "KeyF") && taken(&h, "h", "KeyH"), "and in the bar");
        h.ctx.memory_mut(|m| m.surrender_focus(box_id.with("find_query")));
        h.run();
        assert!(!taken(&h, "f", "KeyF"), "given back when the focus leaves");
    }

    /// What fits the fields is neither cut nor said (#2996).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_find_query_that_fits_says_nothing() {
        use egui::{Event, Key, Modifiers};
        use egui_kittest::kittest::Queryable;
        let mut h = find_harness(&"a".repeat(400));
        h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("script_text")));
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::F);
        h.run();
        h.event(Event::Text("a".repeat(200)));
        h.run();
        h.get_by_label("1 of 2");
        assert!(h.query_by_label_contains("left out").is_none());
        assert!(!h.state().session.notices.iter().any(|n| n.text.contains("left out")));
    }

    /// A click on one of the bar's buttons leaves the keyboard in the bar, as in a code editor, so
    /// Enter, F3 and the shortcuts go on working (#2996).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_find_buttons_leave_the_keyboard_in_the_bar() {
        use egui::{Event, Key, Modifiers};
        use egui_kittest::kittest::Queryable;
        let mut h = find_harness("cities cities cities");
        let box_id = egui::Id::unique("script_text");
        let (query_id, replace_id) = (box_id.with("find_query"), box_id.with("find_replace"));
        let focused = |h: &egui_kittest::Harness<'_, RustGisApp>, id| h.ctx.memory(|m| m.has_focus(id));
        h.key_press_modifiers(Modifiers::COMMAND, Key::F);
        h.run();
        h.event(Event::Text("cities".into()));
        h.run();
        for button in ["Match Case", "Match Whole Word", "Next match (Enter)", "Previous match (Shift+Enter)", "Toggle Replace"] {
            h.get_by_label(button).click();
            h.run();
            assert!(focused(&h, query_id), "{button}");
        }
        h.key_press(Key::Enter);
        h.run();
        assert!(focused(&h, query_id), "Enter in the query");
        h.ctx.memory_mut(|m| m.request_focus(replace_id));
        h.run();
        h.event(Event::Text("towns".into()));
        h.run();
        h.key_press(Key::Enter);
        h.run();
        assert!(focused(&h, replace_id), "Enter in the replacement");
        for button in ["Replace (Enter)", "Replace All"] {
            h.get_by_label(button).click();
            h.run();
            assert!(focused(&h, replace_id), "{button}");
        }
        // With nothing left to replace, Enter keeps the field too; Close gives the keyboard to the box.
        h.key_press(Key::Enter);
        h.run();
        assert!(focused(&h, replace_id), "Enter with nothing to replace");
        h.get_by_label("Close (Esc)").click();
        h.run();
        assert!(focused(&h, box_id), "Close");
    }

    /// Replace All that would make the script larger than a script file may be is refused, and
    /// said (#2996): each run could add up to the matches times the replacement.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn replace_all_does_not_grow_the_script_past_its_limit() {
        use egui::{Event, Key, Modifiers};
        use egui_kittest::kittest::Queryable;
        let script = "a ".repeat(6000);
        let mut h = find_harness(&script);
        let box_id = egui::Id::unique("script_text");
        h.key_press_modifiers(Modifiers::COMMAND, Key::H);
        h.run();
        h.event(Event::Text("a".into()));
        h.run();
        h.ctx.memory_mut(|m| m.request_focus(box_id.with("find_replace")));
        h.run();
        h.event(Event::Text("b".repeat(200)));
        h.run();
        h.get_by_label("Replace All").click();
        h.run();
        assert!(h.state().workflow.script == script, "6000 × 200 characters is over 1 MB");
        let said = "Replace All would make the script larger than 1 MB: nothing was replaced";
        assert!(h.state().session.notices.iter().any(|n| n.text == said), "{:?}", h.state().session.notices);
    }

    /// In a narrow pane the query field keeps room to read what is typed: the buttons wrap below
    /// it rather than squeeze it (#2996).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_narrow_pane_keeps_the_find_query_readable() {
        use egui::{Key, Modifiers};
        use egui_kittest::kittest::Queryable;
        let mut h = find_harness("map.zoomFull");
        h.set_size(vec2(240.0, 600.0));
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::H);
        h.run();
        h.run();
        let box_id = egui::Id::unique("script_text");
        for field in ["find_query", "find_replace"] {
            let width = h.ctx.read_response(box_id.with(field)).map(|r| r.rect.width());
            assert!(width.is_some_and(|w| w >= 100.0), "{field}: {width:?}");
        }
        h.get_by_label("Close (Esc)");
    }

    /// The Replace field's note is shown with its row, not while the row is hidden (#2996).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_replace_note_shows_with_its_row() {
        use egui::{Event, Key, Modifiers};
        use egui_kittest::kittest::Queryable;
        let mut h = find_harness("a");
        let replace_id = egui::Id::unique("script_text").with("find_replace");
        h.key_press_modifiers(Modifiers::COMMAND, Key::H);
        h.run();
        h.ctx.memory_mut(|m| m.request_focus(replace_id));
        h.run();
        h.event(Event::Text("b".repeat(300)));
        h.run();
        let cut = "The Replace field takes 200 characters: 100 left out";
        h.get_by_label(cut);
        h.get_by_label("Toggle Replace").click();
        h.run();
        assert!(h.query_by_label(cut).is_none(), "the row is hidden");
        h.get_by_label("Toggle Replace").click();
        h.run();
        h.get_by_label(cut);
    }

    /// Another project starts the bar over, as it starts the pane over: no query, replacement or
    /// note of the old one (#2996).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn another_project_starts_the_find_bar_over() {
        use egui::{Event, Key, Modifiers};
        use egui_kittest::kittest::Queryable;
        let mut h = find_harness("map.zoomFull");
        h.key_press_modifiers(Modifiers::COMMAND, Key::F);
        h.run();
        h.event(Event::Text("map".into()));
        h.run();
        h.get_by_label("1 of 1");
        h.state_mut().run("project.new", Value::Null).unwrap();
        h.run();
        assert!(h.query_by_label("Close (Esc)").is_none(), "closed");
        h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("script_text")));
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::F);
        h.run();
        assert!(h.query_by_label("1 of 1").is_none() && h.query_by_label("No results").is_none(), "an empty field");
        // And through Open in Script Pane, which starts the pane over before it is next drawn.
        h.event(Event::Text("zoom".into()));
        h.run();
        h.state_mut().run("project.new", Value::Null).unwrap();
        let ctx = h.ctx.clone();
        open_script(h.state_mut(), &ctx, "map.zoomFull".into());
        h.run();
        assert!(h.query_by_label("Close (Esc)").is_none(), "closed again");
    }

    /// Escape in the box closes the bar, after the list open over the box has taken its own; the box
    /// keeps the focus and its cursor (#2996).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn escape_in_the_box_closes_the_find_bar_after_the_list() {
        use egui::{Event, Key, Modifiers};
        use egui_kittest::kittest::Queryable;
        let mut h = find_harness("");
        let box_id = egui::Id::unique("script_text");
        h.key_press_modifiers(Modifiers::COMMAND, Key::F);
        h.run();
        h.ctx.memory_mut(|m| m.request_focus(box_id));
        h.run();
        // Typing a command opens the list: the first Escape is its own.
        h.event(Event::Text("map.zo".into()));
        h.run();
        h.run();
        h.key_press(Key::Escape);
        h.run();
        h.get_by_label("Close (Esc)");
        assert!(h.ctx.memory(|m| m.has_focus(box_id)));
        let cursor = crate::widgets::cursor_range(&h.ctx, box_id);
        h.key_press(Key::Escape);
        h.run();
        assert!(h.query_by_label("Close (Esc)").is_none(), "closed");
        assert!(h.ctx.memory(|m| m.has_focus(box_id)), "the box keeps the focus");
        assert_eq!(crate::widgets::cursor_range(&h.ctx, box_id), cursor);
    }

    /// The bar's keys work wherever the keyboard is in it, its buttons and toggles too, reached with
    /// Tab: Escape closes it back to the box, F3 steps, Ctrl+F returns to the query (#2996).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_find_keys_work_on_every_button_of_the_bar() {
        use egui::{Event, Key, Modifiers};
        use egui_kittest::kittest::Queryable;
        let box_id = egui::Id::unique("script_text");
        let (query_id, replace_id) = (box_id.with("find_query"), box_id.with("find_replace"));
        // Tab stops after each field: the toggles and buttons.
        for (field, tabs) in [(query_id, 1..=5), (replace_id, 1..=2)] {
            for n in tabs {
                let on_button = || {
                    let mut h = find_harness("a Cities b\nCities c\nCities d");
                    h.key_press_modifiers(Modifiers::COMMAND, Key::H);
                    h.run();
                    h.event(Event::Text("Cities".into()));
                    h.run();
                    h.ctx.memory_mut(|m| m.request_focus(field));
                    h.run();
                    for _ in 0..n {
                        h.key_press(Key::Tab);
                        h.run();
                    }
                    let focus = h.ctx.memory(|m| m.focused());
                    assert!(focus.is_some_and(|f| ![box_id, query_id, replace_id].contains(&f)), "{n}: on a button");
                    h
                };
                let mut h = on_button();
                assert!(h.state().script_find_keys(&h.ctx).takes("f", "KeyF", true, false, false), "{n}: the browser's Find");
                h.key_press(Key::F3);
                h.run();
                h.get_by_label("2 of 3");
                h.key_press_modifiers(Modifiers::COMMAND, Key::F);
                h.run();
                assert!(h.ctx.memory(|m| m.has_focus(query_id)), "{n}: Ctrl+F");
                let mut h = on_button();
                h.key_press(Key::Escape);
                h.run();
                assert!(h.query_by_label("Close (Esc)").is_none(), "{n}: Escape closes");
                assert!(h.ctx.memory(|m| m.has_focus(box_id)), "{n}: back in the box");
            }
        }
    }

    /// In the whole app, where Escape also picks the Pan tool, the Escape pressed in the find bar
    /// is the bar's: it closes, and the tool stays (#2996).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn in_the_app_escape_in_the_find_bar_is_not_the_tool_shortcut() {
        use egui::{Key, Modifiers};
        use egui_kittest::kittest::Queryable;
        let box_id = egui::Id::unique("script_text");
        for tabs in [0, 3] {
            let mut app = RustGisApp::with_sample();
            app.run("ui.pane.script", serde_json::json!({})).unwrap();
            app.session.tool = rustgis_engine::Tool::Measure;
            let mut fonts = false;
            let builder = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).with_max_steps(100);
            let mut h = builder.build_ui_state(
                move |ui, app: &mut RustGisApp| {
                    if !fonts {
                        crate::theme::install_fonts(ui.ctx(), &[], None);
                        fonts = true;
                        return;
                    }
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
            h.run();
            h.ctx.memory_mut(|m| m.request_focus(box_id));
            h.run();
            h.key_press_modifiers(Modifiers::COMMAND, Key::F);
            h.run();
            for _ in 0..tabs {
                h.key_press(Key::Tab);
                h.run();
            }
            h.get_by_label("Close (Esc)");
            h.key_press(Key::Escape);
            h.run();
            assert!(h.query_by_label("Close (Esc)").is_none(), "{tabs}: closed");
            assert_eq!(h.state().session.tool, rustgis_engine::Tool::Measure, "{tabs}: the tool stays");
        }
    }

    /// What a huge paste into a field leaves out is counted whole, with what the field already held
    /// (#2996).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_huge_paste_into_a_find_field_is_counted_whole() {
        use egui::{Event, Key, Modifiers};
        use egui_kittest::kittest::Queryable;
        let mut h = find_harness("a");
        h.key_press_modifiers(Modifiers::COMMAND, Key::F);
        h.run();
        h.event(Event::Text("a".repeat(150)));
        h.run();
        h.event(Event::Paste("b".repeat(300_000)));
        h.run();
        // 150 held and 300,000 pasted, 200 kept.
        h.get_by_label("The Find field takes 200 characters: 299950 left out");
    }

    /// A paste that would take the script over what Load… accepts is refused whole and said; one
    /// that reaches it goes in without a word (#3057).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_paste_over_the_load_limit_is_refused_whole() {
        use egui::Event;
        let max = crate::SCRIPT_FILE_MAX_BYTES;
        let mut h = find_harness(&"a".repeat(max - 10));
        let said = h.state().session.notice_mark();
        h.event(Event::Paste("b".repeat(10)));
        h.run();
        assert_eq!(h.state().workflow.script.len(), max);
        assert_eq!(h.state().session.notice_mark(), said, "a paste that fits says nothing");
        let kept = h.state().workflow.script.clone();
        h.event(Event::Paste("c".into()));
        h.run();
        assert_eq!(h.state().workflow.script, kept);
        assert_eq!(h.state().session.notice_mark(), said + 1);
        let notices = &h.state().session.notices;
        assert_eq!(notices.last().map(|n| n.text.as_str()), Some("The paste would make the script larger than 1 MB: nothing was pasted"));
    }

    /// The box's right-click Paste, whose clipboard comes on a later frame, is limited too: the box
    /// has the focus when it lands (#3057).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_paste_from_the_boxs_menu_is_limited_too() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.run("ui.pane.script", serde_json::json!({})).unwrap();
        app.workflow.script = "map.zoomFull".into();
        let builder = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).with_max_steps(64);
        let mut h = builder.build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        h.get_by_role(Role::MultilineTextInput).click_secondary();
        h.run_steps(2);
        h.get_by_label("Paste Ctrl+V").click();
        h.run_steps(3);
        h.event(egui::Event::Paste("a".repeat(crate::SCRIPT_FILE_MAX_BYTES)));
        h.run_steps(2);
        assert_eq!(h.state().workflow.script, "map.zoomFull");
        let said = "The paste would make the script larger than 1 MB: nothing was pasted";
        let times = |app: &RustGisApp| app.session.notices.iter().filter(|n| n.text == said).count();
        assert_eq!(times(h.state()), 1);
        // Refused again while the notice shows (a held Ctrl+V): not said twice.
        h.event(egui::Event::Paste("a".repeat(crate::SCRIPT_FILE_MAX_BYTES)));
        h.run_steps(2);
        assert_eq!(h.state().workflow.script, "map.zoomFull");
        assert_eq!(times(h.state()), 1);
        // Once it has had its time, the next refusal says so again, though it is still listed.
        h.state_mut().map.toasts.iter_mut().for_each(|t| t.at -= 10.0);
        h.event(egui::Event::Paste("a".repeat(crate::SCRIPT_FILE_MAX_BYTES)));
        h.run_steps(2);
        assert_eq!(times(h.state()), 2);
    }

    /// The limit counts bytes, less those of the selection the paste replaces, and the pastes of one
    /// frame together; a script already over it takes a paste that doesn't make it larger (#3057).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_paste_limit_counts_what_the_paste_replaces() {
        use egui::Event;
        use egui::text::{CCursor, CCursorRange};
        let max = crate::SCRIPT_FILE_MAX_BYTES;
        let box_id = egui::Id::unique("script_text");
        // The script, how many characters are selected, each paste of one frame, and the bytes and
        // pasted characters the box holds after.
        let cases: [(String, usize, &[usize], usize, usize); 6] = [
            // Two bytes a character: five selected make room for ten.
            ("é".repeat(max / 2), 5, &[10], max, 10),
            ("é".repeat(max / 2), 5, &[11], max, 0),
            // The second paste of a frame no longer replaces the selection, and counts the first.
            ("a".repeat(max - 10), 0, &[6, 6], max - 4, 6),
            ("a".repeat(max), 8, &[8, 1], max, 8),
            // Already over: as large is let in, larger isn't.
            ("a".repeat(max + 100), 50, &[50], max + 100, 50),
            ("a".repeat(max + 100), 50, &[51], max + 100, 0),
        ];
        for (n, (script, selected, pastes, after, pasted)) in cases.into_iter().enumerate() {
            let mut h = find_harness(&script);
            let range = CCursorRange::two(CCursor::new(0), CCursor::new(selected));
            crate::widgets::set_cursor_range(&h.ctx, box_id, range);
            for &bytes in pastes {
                h.input_mut().events.push(Event::Paste("b".repeat(bytes)));
            }
            h.run();
            let script = &h.state().workflow.script;
            assert_eq!((script.len(), script.matches('b').count()), (after, pasted), "case {n}");
        }
    }

    /// The pane with `script` in it, its fonts installed first (the icons draw letters), and the
    /// focus in the box.
    #[cfg(not(target_arch = "wasm32"))]
    fn find_harness(script: &str) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut app = RustGisApp::with_sample();
        app.workflow.script = script.to_string();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(900.0, 800.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                script_pane(app, ui, &Tokens::light());
            },
            app,
        );
        h.run();
        h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique("script_text")));
        h.run();
        h
    }

    /// The editor shortcuts around the find bar (#2996): Ctrl+H opens it with the Replace row, F3 and
    /// Shift+F3 go to the next and the previous match.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_find_shortcuts_of_a_code_editor_work_in_the_script_box() {
        use egui::{Event, Key, Modifiers};
        use egui_kittest::kittest::Queryable;
        let script = "alpha\nbeta cities\ngamma\ncities delta\ncities";
        let mut h = find_harness(script);
        let box_id = egui::Id::unique("script_text");
        // Ctrl+Alt+F is AltGr+F on many layouts, a letter to type, outside a Mac, where it is ⌥⌘F: it
        // opens nothing (the key event has `command` set as a platform's has).
        h.ctx.memory_mut(|m| m.request_focus(box_id));
        h.run();
        h.key_press_modifiers(Modifiers { ctrl: true, alt: true, command: true, ..Default::default() }, Key::F);
        h.run();
        assert!(h.query_by_label("Close (Esc)").is_none(), "AltGr+F opens no bar");
        // Ctrl+H: the bar with its Replace row open. Typed text is the query, the first match from the cursor current; F3 and Shift+F3 step.
        h.ctx.memory_mut(|m| m.request_focus(box_id));
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::H);
        h.run();
        h.get_by_label("Replace All");
        h.event(Event::Text("cities".into()));
        h.run();
        h.get_by_label("1 of 3");
        // Three matches, so that backwards is not the same place as forwards: 1 → 2 → 1 → 3 (round).
        h.key_press(Key::F3);
        h.run();
        h.get_by_label("2 of 3");
        h.key_press_modifiers(Modifiers::SHIFT, Key::F3);
        h.run();
        h.get_by_label("1 of 3");
        h.key_press_modifiers(Modifiers::SHIFT, Key::F3);
        h.run();
        h.get_by_label("3 of 3");
        // The same with Enter in the field, which has the focus again after the shortcuts.
        h.ctx.memory_mut(|m| m.request_focus(box_id.with("find_query")));
        h.run();
        h.key_press(Key::Enter);
        h.run();
        h.get_by_label("1 of 3");
        h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
        h.run();
        h.get_by_label("3 of 3");
        h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
        h.run();
        h.get_by_label("2 of 3");
    }

    /// Replace All changes every match as one step of the box's Undo, Replace the current one, and
    /// neither while a run is under way (#2996).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn replacing_in_the_script_is_one_undo_step_and_waits_for_a_run() {
        use egui::{Event, Key, Modifiers};
        use egui_kittest::kittest::{NodeT, Queryable};
        let script = "a Cities b\nCities c";
        let mut h = find_harness(script);
        let box_id = egui::Id::unique("script_text");
        let replace_id = box_id.with("find_replace");
        h.ctx.memory_mut(|m| m.request_focus(box_id));
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::F);
        h.run();
        h.event(Event::Text("Cities".into()));
        h.run();
        // The Replace row opens from the arrow at the bar's left.
        h.get_by_label("Toggle Replace").click();
        h.run();
        h.ctx.memory_mut(|m| m.request_focus(replace_id));
        h.run();
        h.event(Event::Text("Towns".into()));
        h.run();
        // Waiting for a run: nothing to press.
        let opened = h.state().session.opened;
        h.state_mut().workflow.script_started.push_back(ScriptStart {
            at: 0,
            asked: web_time::Instant::now(),
            opened,
            script: script.into(),
        });
        h.run();
        assert!(h.get_by_label("Replace All").accesskit_node().is_disabled());
        assert!(h.get_by_label("Replace (Enter)").accesskit_node().is_disabled());
        // Enter in the Replace field then does nothing, and keeps the focus there.
        h.ctx.memory_mut(|m| m.request_focus(replace_id));
        h.run();
        h.key_press(Key::Enter);
        h.run();
        assert!(h.ctx.memory(|m| m.has_focus(replace_id)), "the field keeps the focus");
        assert_eq!(h.state().workflow.script, script, "and nothing was replaced");
        h.state_mut().workflow.script_started.clear();
        h.run();
        // The current match, the first; the cursor goes after it, the next is current.
        h.get_by_label("Replace (Enter)").click();
        h.run();
        assert_eq!(h.state().workflow.script, "a Towns b\nCities c");
        h.get_by_label("1 of 1");
        // Undo brings it back, then Replace All does both and Undo brings both back.
        h.ctx.memory_mut(|m| m.request_focus(box_id));
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(h.state().workflow.script, script, "one undo step");
        h.get_by_label("Replace All").click();
        h.run();
        assert_eq!(h.state().workflow.script, "a Towns b\nTowns c");
        h.ctx.memory_mut(|m| m.request_focus(box_id));
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(h.state().workflow.script, script, "Replace All is one undo step");
        // Replacing a match with the same text records no step: one Undo still goes back past it.
        h.get_by_label("Replace All").click();
        h.run();
        h.ctx.memory_mut(|m| m.request_focus(replace_id));
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.event(Event::Text("Towns".into()));
        h.run();
        h.ctx.memory_mut(|m| m.request_focus(box_id.with("find_query")));
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.event(Event::Text("Towns".into()));
        h.run();
        h.get_by_label("Replace (Enter)").click();
        h.run();
        h.get_by_label("Replace All").click();
        h.run();
        h.ctx.memory_mut(|m| m.request_focus(box_id));
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(h.state().workflow.script, script, "no step that changes nothing");
    }

    /// The points table is no wider than the pane, however narrow, with or without residuals: both
    /// buttons of a row show whole, each cell keeps some room, and the scroll bar is clear of them
    /// from the first count of points that needs it (#6333).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_control_points_buttons_fit_a_narrow_pane() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        // Inside the pane's margins at its narrowest and default width, and in a wide one.
        for width in [236.0, 296.0, 600.0] {
            for residuals in [None, Some(vec![json!({"pixels": [12.25, 3.5]}); 40])] {
                for rows in (1..=16).chain([40]) {
                    let cells = ["1200.5", "800.25", "-412305.123", "4926696.456"].map(String::from);
                    let points: super::GeorefRows = vec![(true, cells); rows];
                    let heads = ["Column", "Row", "X", "Y"].map(String::from);
                    let mut h = egui_kittest::Harness::builder().with_size(vec2(700.0, 400.0)).build_ui_state(
                        |ui, points: &mut super::GeorefRows| {
                            ui.set_max_width(width);
                            super::georef_table(ui, points, None, residuals.as_deref(), &heads, &[], None);
                        },
                        points,
                    );
                    h.run();
                    let said = format!("{width} wide, {rows} rows, residuals: {}", residuals.is_some());
                    let left = h.get_by_label("Use point 1").rect().left();
                    let button = |name: &str| h.get_by_label(name).rect();
                    let (edit, remove) = (button("Edit point 1"), button("Remove point 1"));
                    assert!(edit.width() >= 18.0 && remove.width() >= 18.0 && edit.right() < remove.left(), "{said}: {edit:?} {remove:?}");
                    assert!(remove.right() <= left + width, "{said}: {remove:?} ends past {}", left + width);
                    for cell in h.query_all_by_role(Role::TextInput) {
                        assert!(cell.rect().width() >= 20.0 && cell.rect().right() < edit.left(), "{said}: {:?}", cell.rect());
                    }
                    // At its very edge: none of it is cut off by its column, or under the scroll bar.
                    let edge = remove.right_center() - vec2(1.0, 0.0);
                    h.hover_at(edge);
                    h.run();
                    for pressed in [true, false] {
                        let button = egui::PointerButton::Primary;
                        h.event(egui::Event::PointerButton { pos: edge, button, pressed, modifiers: egui::Modifiers::NONE });
                        h.run();
                    }
                    assert_eq!(h.state().len(), rows - 1, "{said}");
                    // And by the keyboard: Tab goes from a row's last cell to Edit and then to ×.
                    if rows > 1 {
                        h.query_all_by_role(Role::TextInput).nth(3).unwrap().focus();
                        h.run();
                        for name in ["Edit point 1", "Remove point 1"] {
                            h.key_press(egui::Key::Tab);
                            h.run();
                            assert!(h.get_by_label(name).is_focused(), "{said}: {name}");
                        }
                        h.key_press(if rows % 2 == 0 { egui::Key::Enter } else { egui::Key::Space });
                        h.run();
                        assert_eq!(h.state().len(), rows - 2, "{said}");
                    }
                }
            }
        }
    }

    /// The highlight goes over every row of a script that wraps, and a find with nothing in it, a
    /// query that is a letter and a script past the cap do no harm (#2996).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn finding_in_a_wrapped_long_script_holds() {
        use egui::{Event, Key, Modifiers};
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut h = find_harness(&format!("# {}\n", "ab ".repeat(40)).repeat(600));
        h.set_size(vec2(260.0, 600.0));
        h.run();
        let box_id = egui::Id::unique("script_text");
        h.ctx.memory_mut(|m| m.request_focus(box_id));
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::F);
        h.run();
        h.event(Event::Text("a".into()));
        h.run();
        // More matches than the bar keeps: the count says so, and Replace All is off.
        h.get_by_label("1 of 10000+");
        h.key_press(Key::Enter);
        h.run();
        h.get_by_label("2 of 10000+");
        h.get_by_label("Toggle Replace").click();
        h.run();
        assert!(h.get_by_label("Replace All").accesskit_node().is_disabled());
        h.key_press(Key::Escape);
        h.run();
    }

    /// A stop's column at the start of a wrapped row belongs to that row, not to the end of the one
    /// above (#2940): the cursor [`stopped_cursor`] makes lands on the second row, where a plain
    /// one lands on the first, and a column inside a row is the same either way.
    #[test]
    fn a_stop_at_the_start_of_a_wrapped_row_is_on_that_row() {
        let h = egui_kittest::Harness::new_ui(|_| {});
        let ctx = h.ctx.clone();
        let text = "layer.rename {\"layer\": \"Cities\", \"name\": \"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\"}".to_string();
        let galley = ctx.fonts_mut(|f| f.layout(text, egui::FontId::monospace(14.0), egui::Color32::WHITE, 200.0));
        assert!(galley.rows.len() > 1, "the line wraps");
        let first = galley.rows[0].char_count_excluding_newline().0;
        let row_of = |c: egui::text::CCursor| galley.pos_from_cursor(c).min.y;
        let second = galley.rows[1].rect().min.y;
        assert!(row_of(egui::text::CCursor::new(first)) < second, "a plain cursor sits at the end of the first row");
        assert_eq!(row_of(stopped_cursor(first)), row_of(egui::text::CCursor::new(first + 1)), "the stop's is on the second");
        assert_eq!(row_of(stopped_cursor(3)), row_of(egui::text::CCursor::new(3)), "inside a row, the same");
    }

    /// The frame a key is typed in the box, a stop's error is not clickable (#2940): it was read from
    /// the text before the key, which the box has changed by now. (Its mark, painted in the same
    /// frame, is off by the same check; a screenshot is what shows it.)
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_key_typed_over_a_stop_takes_its_error_click_off_that_frame() {
        let mut app = RustGisApp::with_sample();
        let script = "layer.rename {\"layer\": }";
        app.workflow.script = script.to_string();
        let e = app.session.run("script.run", &json!({"script": script})).unwrap_err();
        script_ran(&mut app, crate::Landed::Ran(Err(e.clone())));
        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(900.0, 800.0))
            .build_ui_state(|ui, app: &mut RustGisApp| script_pane(app, ui, &Tokens::light()), app);
        h.run();
        let goes = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            egui_kittest::kittest::NodeT::accesskit_node(&h.get_by_label(&e)).data().supports_action(egui::accesskit::Action::Focus)
        };
        assert!(goes(&h), "while the box holds the script that stopped");
        let box_id = egui::Id::unique("script_text");
        h.ctx.memory_mut(|m| m.request_focus(box_id));
        h.run();
        h.event(egui::Event::Text("x".into()));
        h.step();
        assert_ne!(h.state().workflow.script, script, "the key typed");
        assert!(!goes(&h), "the frame of the key");
    }

    /// A click on a stop's error asks the box to scroll there once; a frame that doesn't show the
    /// stop (a key typed right after) drops the request, so a later stop doesn't scroll by itself.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_scroll_asked_for_a_stop_is_dropped_by_a_key_typed_next() {
        let mut app = RustGisApp::with_sample();
        let script = "layer.rename {\"layer\": }";
        app.workflow.script = script.to_string();
        let e = app.session.run("script.run", &json!({"script": script})).unwrap_err();
        script_ran(&mut app, crate::Landed::Ran(Err(e.clone())));
        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(900.0, 800.0))
            .build_ui_state(|ui, app: &mut RustGisApp| script_pane(app, ui, &Tokens::light()), app);
        h.run();
        let asked = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.ctx.data(|d| d.get_temp::<bool>(egui::Id::unique("script_text").with("go_to_stopped"))).is_some()
        };
        h.get_by_label(&e).click();
        h.step();
        assert!(asked(&h), "asked by the click");
        h.event(egui::Event::Text("x".into()));
        h.step();
        assert!(!asked(&h), "dropped by the frame of the key");
    }

    /// The line and column of a cursor index (#2831): the script's lines, as a run's error names
    /// them, and columns from 1 in characters, as its column; where [`stopped_index`] puts it.
    #[test]
    fn line_col_counts_the_scripts_lines_and_characters() {
        let script = "map.zoomFull\n# café ☕\n\nlayer.rename {}";
        assert_eq!(line_col(script, 0), (1, 1), "the first character");
        assert_eq!(line_col(script, 12), (1, 13), "the end of the first line, before its newline");
        assert_eq!(line_col(script, 13), (2, 1), "just after a newline");
        // Characters, not bytes: `é` and `☕` take two and three bytes.
        assert_eq!(line_col(script, 13 + 8), (2, 9), "the end of a line of characters past ASCII");
        assert_eq!(line_col(script, 13 + 9), (3, 1), "an empty line");
        assert_eq!(line_col(script, 13 + 10 + 15), (4, 16), "the end of the script");
        assert_eq!(line_col(script, 1000), (4, 16), "an index past the end, left from another text");
        assert_eq!(line_col("", 0), (1, 1), "an empty script");
        // A script loaded from a file with Windows line ends keeps their `\r`: no column of its own.
        let crlf = "map.zoomFull\r\nno.such {}";
        assert_eq!(line_col(crlf, 12), (1, 13), "before the `\\r`");
        assert_eq!(line_col(crlf, 13), (1, 13), "after the `\\r`, still the end of the line");
        assert_eq!(line_col(crlf, 14), (2, 1), "after its newline");
        for (line, column) in [(1, None), (2, Some(3)), (4, Some(14))] {
            assert_eq!(line_col(script, stopped_index(script, line, column)), (line, column.unwrap_or(1)));
        }
    }

    /// The Script box says, on the right of a row of its own between it and its buttons (clear of
    /// them in a narrow pane), the line and column of its cursor (#2831): as it moves, as text is
    /// typed, of the caret's end of a selection, of a line that wraps, and still while the box
    /// isn't focused; nothing before it has a cursor.
    #[test]
    fn the_script_box_says_where_its_cursor_is() {
        use egui::text::{CCursor, CCursorRange};
        let mut app = RustGisApp::with_sample();
        // The second line wraps in the box: a long JSON line.
        let long = format!("layer.rename {{\"layer\": \"Cities\", \"name\": \"{}\"}}", "x".repeat(300));
        app.workflow.script = format!("map.zoomFull\n{long}");
        // As narrow as the pane opens beside the map: the row of buttons fills it.
        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(300.0, 800.0))
            .build_ui_state(|ui, app: &mut RustGisApp| script_pane(app, ui, &Tokens::light()), app);
        h.run();
        // Any label of the row. The exact text is pinned below, once the box has a cursor.
        assert!(h.query_by_label_contains("Ln ").is_none(), "no cursor yet");
        let no_cursor = h.get_by_label("Clear").rect();
        let box_id = egui::Id::unique("script_text");
        let set = |h: &mut egui_kittest::Harness<'_, RustGisApp>, range: CCursorRange| {
            crate::widgets::set_cursor_range(&h.ctx, box_id, range);
            h.run();
        };
        // The first position, once the box has a cursor: no selection, so no count.
        set(&mut h, CCursorRange::one(CCursor::new(0)));
        assert!(h.query_by_label("Ln 1, Col 1").is_some(), "the first position");
        // On the wrapped line, past its first row: one line, its column from the line's start.
        set(&mut h, CCursorRange::one(CCursor::new(13 + 250)));
        assert!(h.query_by_label("Ln 2, Col 251").is_some(), "on a wrapped line");
        let label = h.get_by_label("Ln 2, Col 251").rect();
        let clear = h.get_by_label("Clear").rect();
        assert!(!label.intersects(clear) && label.bottom() <= clear.top(), "above the buttons, clear of them: {label:?} {clear:?}");
        assert_eq!(clear, no_cursor, "the buttons stay where they were before the box had a cursor");
        // Not focused, it still says where the cursor is.
        assert!(!h.ctx.memory(|m| m.has_focus(box_id)));
        set(&mut h, CCursorRange::one(CCursor::new(3)));
        assert!(h.query_by_label("Ln 1, Col 4").is_some(), "unfocused");
        // Focused: an arrow key, then a character typed, each in the frame it happens.
        h.ctx.memory_mut(|m| m.request_focus(box_id));
        h.run();
        h.key_press(egui::Key::ArrowRight);
        h.run();
        assert!(h.query_by_label("Ln 1, Col 5").is_some(), "moved");
        h.event(egui::Event::Text("x".into()));
        h.run();
        assert!(h.query_by_label("Ln 1, Col 6").is_some(), "typed");
        // A selection made backwards, from line 2 up to line 1: where its caret is, not its end.
        set(&mut h, CCursorRange { primary: CCursor::new(1), secondary: CCursor::new(14 + 4), h_pos: None });
        assert!(
            h.query_by_label("Ln 1, Col 2 (17 selected)").is_some(),
            "a selection's caret, its count to the other end, a line break in it"
        );
        let label = h.get_by_label("Ln 1, Col 2 (17 selected)").rect();
        let clear = h.get_by_label("Clear").rect();
        assert!(
            !label.intersects(clear) && label.bottom() <= clear.top(),
            "the longer label still clear of the buttons: {label:?} {clear:?}"
        );
        // Forwards, within a line; then all of it.
        set(&mut h, CCursorRange { primary: CCursor::new(5), secondary: CCursor::new(1), h_pos: None });
        assert!(h.query_by_label("Ln 1, Col 6 (4 selected)").is_some(), "forwards");
        let script = h.state().workflow.script.clone();
        let all = script.chars().count();
        let last_line = script.rsplit('\n').next().map_or(0, |l| l.chars().count());
        set(&mut h, CCursorRange { primary: CCursor::new(all), secondary: CCursor::new(0), h_pos: None });
        let lines = script.matches('\n').count() + 1;
        assert!(h.query_by_label(&format!("Ln {lines}, Col {} ({all} selected)", last_line + 1)).is_some(), "everything");
        // A script loaded from a Windows file: the count is the cursor's, so the line break is two.
        h.state_mut().workflow.script = "a\r\nb".into();
        set(&mut h, CCursorRange { primary: CCursor::new(4), secondary: CCursor::new(0), h_pos: None });
        assert!(h.query_by_label("Ln 2, Col 2 (4 selected)").is_some(), "a CRLF line break counts two");
    }

    /// A run stopped by a coded error says its cause in the Script Results window, without the
    /// code, and keeps the whole message under Technical details.
    #[test]
    fn script_details_say_a_coded_stop_without_the_code() {
        let mut app = RustGisApp::with_sample();
        let coded = "[error.unknown-command] line 1: unknown command 'nope.cmd'";
        script_ran(&mut app, crate::Landed::Ran(Err(coded.into())));
        app.workflow.script_details = true;
        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(900.0, 800.0))
            .build_ui_state(|ui, app: &mut RustGisApp| script_details(app, ui.ctx()), app);
        h.run();
        assert!(h.query_by_label("line 1: unknown command 'nope.cmd'").is_some());
        assert!(h.query_by_label_contains("[error.").is_none(), "the code is shown");
        h.get_by_label("Technical details").click();
        h.run();
        assert!(h.query_by_label(coded).is_some(), "the whole message isn't under Technical details");
    }

    /// The pane's line for a coded stop says its cause, without the code; Details… keeps it.
    #[test]
    fn the_script_pane_says_a_coded_stop_without_the_code() {
        let mut app = RustGisApp::with_sample();
        script_ran(&mut app, crate::Landed::Ran(Err("[error.unknown-command] line 1: unknown command 'nope.cmd'".into())));
        let mut h = egui_kittest::Harness::builder()
            .with_size(vec2(900.0, 800.0))
            .build_ui_state(|ui, app: &mut RustGisApp| script_pane(app, ui, &Tokens::light()), app);
        h.run();
        assert!(h.query_by_label("line 1: unknown command 'nope.cmd'").is_some());
        assert!(h.query_by_label_contains("[error.").is_none(), "the code is shown");
    }

    /// Details… opens the last run in a window of its own, each line folded: a result the pane cuts
    /// shows whole there, laid out to read, Copy copies it and Copy All the run; a run that stopped
    /// shows why.
    #[test]
    fn script_details_show_a_runs_whole_results() {
        let mut app = RustGisApp::with_sample();
        let long: serde_json::Map<String, Value> = (0..60).map(|i| (format!("k{i:02}"), json!("xxxxxxxxxx"))).collect();
        let ran = json!([{"line": 1, "command": "raster.gcpFit", "result": long}, {"line": 3, "command": "map.zoomFull", "result": null}]);
        script_ran(&mut app, crate::Landed::Ran(Ok(json!({"ran": ran}))));
        assert!(!app.workflow.script_out[0].0.chars().take(400).collect::<String>().contains("k59"), "the pane cuts it");
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(900.0, 800.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                // The app's fonts, for the results' arrow.
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                script_pane(app, ui, &Tokens::light());
                script_details(app, ui.ctx());
            },
            app,
        );
        h.run();
        assert!(h.query_by_label("Copy All").is_none(), "closed until asked");
        h.get_by_label("Details…").click();
        h.run();
        assert!(h.state().workflow.script_details);
        // Each line folded, its result shown when it's opened.
        assert!(h.query_by_label("line 3: map.zoomFull").is_some());
        assert!(h.query_by_label_contains("\"k59\"").is_none(), "folded");
        h.get_by_label("line 1: raster.gcpFit").click();
        h.run();
        // A key a row, only the rows in view laid out; its Copy has them all.
        assert!(h.query_by_label_contains("\"k00\": \"xxxxxxxxxx\"").is_some(), "laid out to read, one key a row");
        assert!(h.query_by_label_contains("\"k59\"").is_none(), "a row out of view isn't laid out");
        let copied = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            h.output().platform_output.commands.iter().find_map(|c| match c {
                egui::OutputCommand::CopyText(t) => Some(t.clone()),
                _ => None,
            })
        };
        h.get_by_label("Copy").click();
        h.step();
        let one = copied(&h).expect("Copy copies");
        assert!(one.starts_with("{\n  \"k00\"") && one.contains("\"k59\": \"xxxxxxxxxx\"\n}"), "{one}");
        h.get_by_label("Copy All").click();
        h.step();
        let all = copied(&h).expect("Copy All copies");
        assert!(
            all.starts_with("Run #1 (") && all.contains("line 1: raster.gcpFit\n{") && all.contains("line 3: map.zoomFull\nnull"),
            "{all}"
        );
        // A run that stopped: the window, still open, shows why.
        script_ran(h.state_mut(), crate::Landed::Ran(Err("line 2: raster.gcpFit: needs 3 points".into())));
        h.run();
        assert_eq!(h.query_all_by_label("line 2: raster.gcpFit: needs 3 points").count(), 2, "in the pane and the window");
        assert!(h.query_by_label_contains("\"k59\"").is_none(), "the last run only");
        // A script of comments only: the window says nothing ran rather than staying blank.
        script_ran(h.state_mut(), crate::Landed::Ran(Ok(json!({"ran": []}))));
        h.run();
        assert!(h.query_by_label("Nothing ran: the script has no commands.").is_some());
        // Its ✕ closes it, until Details… again.
        h.get_by_label("Close window").click();
        h.run();
        assert!(!h.state().workflow.script_details);
        assert!(h.query_by_label("Copy All").is_none());
    }

    /// A long result is cut as the pane writes it, not after; and in Details a long line (an
    /// export's text, one JSON string) is split into short rows, while Copy keeps it whole.
    #[test]
    fn long_results_are_bounded_where_they_show() {
        let long = json!({"text": "a".repeat(100_000)});
        let shown = preview(&long);
        assert_eq!(shown.chars().count(), SCRIPT_PREVIEW);
        assert!(shown.starts_with("{\"text\":\"aaa"), "{shown}");
        assert_eq!(preview(&json!({"a": 1})), "{\"a\":1}", "a short one whole, as before");
        let wide = preview(&json!("é".repeat(1_000)));
        assert!(wide.chars().count() == SCRIPT_PREVIEW && !wide.contains('\u{FFFD}'), "cut between characters");
        // In rows of at most SCRIPT_ROW_CHARS characters, nothing lost or added.
        let text = pretty(&long);
        let split = rows(&text);
        assert!(split.len() > 500 && split.iter().all(|r| r.chars().count() <= SCRIPT_ROW_CHARS));
        assert_eq!(split.concat(), text.lines().collect::<String>());
        let counts: Vec<usize> = rows(&"é".repeat(450)).iter().map(|r| r.chars().count()).collect();
        assert_eq!(counts, vec![200, 200, 50]);
        assert_eq!(rows("{\n\n}"), vec!["{", "", "}"], "a blank line stays a row");
        // In the window: the long line's rows, and Copy with the whole text.
        let mut app = RustGisApp::with_sample();
        script_ran(&mut app, crate::Landed::Ran(Ok(json!({"ran": [{"line": 1, "command": "data.convert", "result": long}]}))));
        app.workflow.script_details = true;
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(900.0, 800.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                script_details(app, ui.ctx());
            },
            app,
        );
        h.run();
        h.get_by_label("line 1: data.convert").click();
        h.run();
        let made = h.state().workflow.script_last.as_ref().map_or(0, |r| r.ran.iter().map(|l| l.text.len()).sum());
        assert!(made > 500, "laid out in rows: {made}");
        h.get_by_label("Copy").click();
        h.step();
        let copied = h.output().platform_output.commands.iter().find_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        });
        assert_eq!(copied, Some(pretty(&long)), "Copy keeps the long line whole");
    }

    /// A significance level that is no finite number (`NaN`, `inf`, `1e400`) is refused by the form,
    /// not dropped for the default 0.05 (#4583).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn trend_refuses_a_significance_level_that_is_not_a_finite_number() {
        for text in ["NaN", "inf", "1e400"] {
            let mut app = RustGisApp::with_sample();
            app.run("ui.pane.workflows", json!({"section": "trend"})).unwrap();
            app.workflow.trend.test = "hamedRao".into();
            app.workflow.trend.alpha = text.into();
            let mut fonts = false;
            let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).build_ui_state(
                move |ui, app: &mut RustGisApp| {
                    if !fonts {
                        crate::theme::install_fonts(ui.ctx(), &[], None);
                        fonts = true;
                        return;
                    }
                    app.logic(ui.ctx());
                    app.ui(ui);
                },
                app,
            );
            h.run();
            h.get_by_label("Run").click();
            h.run();
            assert_eq!(h.state().workflow.error.as_deref(), Some("The significance level is a number, such as 0.05"), "{text}");
        }
    }

    /// A trend that finishes with another map in view adds nothing to either map and says so; one
    /// that finishes on its own map adds its four layers (#5699).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_trend_that_lands_on_another_map_is_not_added() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster};
        for switch in [true, false] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            app.run("map.new", json!({"name": "Other"})).unwrap();
            app.session.project.active_map = 0;
            let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
            let names: Vec<String> = (2001..2005).map(|y| format!("ndvi {y}-01-01")).collect();
            for (i, name) in names.iter().enumerate() {
                let r = Raster::new(name, 2, 2, vec![vec![i as f32; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
                app.session.map_mut().add_raster(name, rustgis_engine::map::RasterLayer::from_path(r, "x.tif"));
            }
            let layers = |app: &RustGisApp| app.session.project.maps.iter().map(|m| m.layers.len()).collect::<Vec<_>>();
            let had = layers(&app);
            app.run("ui.pane.workflows", json!({"section":"trend"})).unwrap();
            app.workflow.trend.test = "original".into();
            app.workflow.trend.alpha = "0.05".into();
            app.workflow.trend.stack = true;
            app.workflow.trend.ticked = names.to_vec();
            let mut fonts = false;
            let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).build_ui_state(
                move |ui, app: &mut RustGisApp| {
                    if !fonts {
                        crate::theme::install_fonts(ui.ctx(), &[], None);
                        fonts = true;
                        return;
                    }
                    app.logic(ui.ctx());
                    app.ui(ui);
                },
                app,
            );
            h.run();
            h.get_by_label("Run").click();
            h.step();
            assert!(h.state().workflow.trend.running.is_some(), "{:?}", h.state().workflow.error);
            // It lands in a later frame at the earliest, so the switch comes first.
            if switch {
                h.state_mut().session.project.active_map = 1;
            }
            let mark = h.state().session.notice_mark();
            let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while h.state().workflow.trend.running.is_some() {
                assert!(std::time::Instant::now() < end, "the run never landed");
                h.step();
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the trend to land
            }
            let app = h.state();
            let said: Vec<_> = app.session.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
            if switch {
                assert_eq!(layers(app), had, "{said:?}");
                assert_eq!(said, ["The trend finished with another map in view, so it wasn't added"]);
            } else {
                assert_eq!(layers(app), [had[0] + 4, had[1]], "{said:?} {:?}", app.workflow.error);
                assert!(!said.iter().any(|t| t.contains("wasn't added")), "{said:?}");
            }
        }
    }

    /// Ready Trend completions land through the real app frame without replacing another
    /// section's output; Trend still receives its own result/error and Cancel stays quiet.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn trend_completion_preserves_other_workflow_output() {
        for section in ["similar", "trend"] {
            for outcome in ["failure", "project changed", "success", "cancelled"] {
                let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
                let id = app.session.download_started();
                if outcome == "project changed" {
                    app.session.run("project.new", &Value::Null).unwrap();
                }
                app.run("ui.pane.workflows", json!({"section":section})).unwrap();
                let kept = json!({"similar": [{"row":1,"distance":0.5}]});
                app.workflow.result = Some(kept.clone());
                let result = match outcome {
                    "project changed" | "success" => Ok((Vec::new(), 0)),
                    _ => Err("trend test failure".into()),
                };
                app.workflow.trend.running = Some(Trending {
                    total: 1,
                    id,
                    map: app.session.map().instance_id(),
                    params: Value::Null,
                    cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(outcome == "cancelled")),
                    done: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(1)),
                    result: std::sync::Arc::new(std::sync::Mutex::new(Some(result))),
                });
                let mark = app.session.notice_mark();
                let mut fonts = false;
                let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).build_ui_state(
                    move |ui, app: &mut RustGisApp| {
                        if !fonts {
                            crate::theme::install_fonts(ui.ctx(), &[], None);
                            fonts = true;
                            return;
                        }
                        app.logic(ui.ctx());
                        app.ui(ui);
                    },
                    app,
                );
                for _ in 0..4 {
                    h.step();
                }
                assert!(h.state().workflow.trend.running.is_none(), "the real frame consumed the worker completion");
                let notices = h.state().session.notices_since(mark);
                if outcome == "cancelled" || (section == "similar" && outcome == "success") {
                    assert!(h.state().workflow.error.is_none());
                    assert_eq!(h.state().workflow.result, Some(kept));
                    assert!(notices.is_empty());
                } else if outcome == "success" {
                    assert!(h.state().workflow.error.is_none());
                    assert_eq!(h.state().workflow.result, Some(json!({"layers":[],"dates":0})));
                    assert!(notices.is_empty());
                } else {
                    let needle = if outcome == "project changed" { "after another project" } else { "trend test failure" };
                    if section == "similar" {
                        assert!(h.state().workflow.error.is_none(), "Trend's error belongs outside the Similar pane");
                        assert_eq!(h.state().workflow.result, Some(kept));
                        assert_eq!(notices.len(), 1);
                        assert!(notices[0].error && notices[0].text.contains(needle));
                    } else {
                        assert!(h.state().workflow.error.as_deref().is_some_and(|e| e.contains(needle)));
                        assert!(h.state().workflow.result.is_none());
                        assert!(notices.is_empty());
                    }
                }
            }
        }
    }

    /// A command that makes a raster, asked for through the app's dispatch (Command Search) rather
    /// than a section, runs on a thread of its own too: Polygons to Raster from a
    /// text field answers that it started, the pane shows it running, and its layer and class table
    /// land with it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_raster_command_from_the_dispatch_runs_on_a_thread() {
        let mut app = RustGisApp::with_sample();
        // As the app runs, a frame at a time.
        app.reads_off_frame = true;
        let (layers, tables) = (app.session.map().layers.len(), app.session.project.tables.len());
        // One that can't start doesn't open the pane.
        assert!(app.run("raster.rasterize", json!({"layer": "Countries", "field": "name"})).unwrap_err().contains("cellSize is required"));
        assert!(!app.ui.right_open.contains(&crate::RightPane::Workflows));
        let p = json!({"layer": "Countries", "field": "name", "cellSize": 5});
        let started = app.run("raster.rasterize", p.clone()).unwrap();
        assert_eq!(started, json!({"started": "Polygons to Raster"}));
        assert!(app.workflow.job.is_some(), "{:?}", app.workflow.error);
        assert!(app.ui.right_open.contains(&crate::RightPane::Workflows));
        // Its result goes to the section the pane shows (the first: it had never opened).
        assert_eq!(app.workflow.section, "rasterFunctions");
        assert_eq!(app.workflow.job.as_ref().map(|j| j.section), Some("rasterFunctions"));
        // A second, while it runs, is refused and says why.
        let again = app.run("raster.rasterize", p).unwrap_err();
        assert!(again.contains("is still running"), "{again}");
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while land_job(&mut app) {
            assert!(std::time::Instant::now() < end, "the run never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the workflow to land, as above
        }
        assert!(app.workflow.job.is_none() && app.workflow.error.is_none(), "{:?}", app.workflow.error);
        assert!(app.workflow.result.as_ref().is_some_and(|r| r["classTable"].is_string()), "{:?}", app.workflow.result);
        assert_eq!(app.session.map().layers.len(), layers + 1);
        assert_eq!(app.session.project.tables.len(), tables + 1);
    }

    /// A workflow started before Record Task leaves no step in the recording it lands in. One started
    /// in it does, and Stop Recording waits for it (#5806).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_background_workflow_goes_only_to_the_recording_it_was_started_in() {
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let land = |app: &mut RustGisApp| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while land_job(app) {
                assert!(std::time::Instant::now() < end, "the run never landed");
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the workflow to land, as above
            }
            assert!(app.workflow.error.is_none(), "{:?}", app.workflow.error);
        };
        let rasterize = |cell: u32| json!({"layer": "Countries", "field": "name", "cellSize": cell});
        app.run("raster.rasterize", rasterize(5)).unwrap();
        app.run("ui.taskRecord", json!({})).unwrap();
        land(&mut app);
        assert!(app.ws.recording.as_ref().unwrap().is_empty(), "it was started before");

        app.run("raster.rasterize", rasterize(6)).unwrap();
        let waits = app.run("ui.taskRecord", json!({"name": "Early"})).unwrap_err();
        assert!(waits.starts_with("Polygons to Raster is still running"), "{waits}");
        land(&mut app);
        let steps = app.ws.recording.as_ref().unwrap();
        assert_eq!(steps.iter().map(|s| s.params["cellSize"].as_u64()).collect::<Vec<_>>(), [Some(6)]);
        assert_eq!(app.run("ui.taskRecord", json!({"name": "Rasters"})).unwrap()["recording"], false);
    }

    /// A Cancel that comes once the work is done, before the job lands, still holds: nothing is
    /// added, and the GeoTIFF it wrote beside its destination is removed, the destination left as
    /// it was.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_cancel_after_the_work_is_done_drops_what_it_made() {
        let dir = std::env::temp_dir().join(format!("rustgis-late-cancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("burned.tif");
        std::fs::write(&path, b"before").unwrap();
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        let layers = app.session.map().layers.len();
        let p = json!({"layer": "Countries", "field": "name", "cellSize": 5, "path": path.to_string_lossy()});
        app.run("raster.rasterize", p).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !matches!(&app.workflow.job, Some(Job { kind: JobKind::Raster { slot, .. }, .. }) if filled(slot)) {
            assert!(std::time::Instant::now() < end, "the run never finished");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the worker to fill its slot
        }
        // It made its raster (and wrote its file beside the destination): looked at, not taken.
        let Some(Job { kind: JobKind::Raster { slot, .. }, control, .. }) = &app.workflow.job else { panic!("no raster job") };
        assert!(matches!(&*slot.lock().unwrap(), Some(Ok(_))), "the run failed");
        control.cancel();
        assert!(!land_job(&mut app));
        assert!(app.workflow.job.is_none());
        assert!(app.workflow.error.as_deref().is_some_and(|e| e.contains("was cancelled")), "{:?}", app.workflow.error);
        assert_eq!(app.session.map().layers.len(), layers);
        assert_eq!(std::fs::read(&path).unwrap(), b"before");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "a staged file was left");
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(
            app.workflow.error.as_deref().and_then(rustgis_engine::data::error::ErrorCode::from_message).map(|c| c.spec().id),
            Some("error.operation-cancelled")
        );
    }

    /// A raster whose relative `path` was read from the saved project's folder still lands when
    /// the project is saved elsewhere while it runs (#4045): its completion carries the full path
    /// it was started with, so the raster is added and its file is in the first folder.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_raster_lands_after_save_as_moves_the_project_while_it_runs() {
        let dir = std::env::temp_dir().join(format!("rustgis-4045-save-as-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (first, second) = (dir.join("first"), dir.join("second"));
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let mut app = RustGisApp::with_sample();
        app.reads_off_frame = true;
        // Save As writes on a thread of its own too: the project is moved once it lands.
        let save_as = |app: &mut RustGisApp, path: std::path::PathBuf| {
            app.run("project.saveAs", json!({"path": path.to_string_lossy()})).unwrap();
            let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while crate::exportjob::land(app) {
                assert!(std::time::Instant::now() < end, "the save never finished");
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the save's thread to finish
            }
            assert_eq!(app.session.path.as_deref(), Some(path.as_path()));
        };
        save_as(&mut app, first.join("p.rgis"));
        let layers = app.session.map().layers.len();
        app.run("raster.rasterize", json!({"layer": "Countries", "field": "name", "cellSize": 5, "path": "burned.tif"})).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !matches!(&app.workflow.job, Some(Job { kind: JobKind::Raster { slot, .. }, .. }) if filled(slot)) {
            assert!(std::time::Instant::now() < end, "the run never finished");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the worker to fill its slot
        }
        save_as(&mut app, second.join("p.rgis"));
        assert!(!land_job(&mut app));
        assert!(app.workflow.error.is_none(), "{:?}", app.workflow.error);
        assert_eq!(app.session.map().layers.len(), layers + 1);
        assert!(first.join("burned.tif").is_file());
        assert!(!second.join("burned.tif").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The Mosaic Rasters section (#2907) joins its list in order on a thread of its own, from its
    /// button: a layer and a file not on the map, named, written to a GeoTIFF. A layer gone from
    /// the map leaves the list, and fewer than two inputs can't run.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_mosaic_from_its_section_runs_on_a_thread_and_lands() {
        use base64::Engine;
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
        let dir = std::env::temp_dir().join(format!("rustgis-mosaic-pane-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 10 × 10 cells of one value; east starts half way across west.
        let tile = |name: &str, x0: f64, v: f32| {
            let gt = GeoTransform { origin_x: x0, origin_y: 1.0, pixel_width: 0.1, pixel_height: -0.1 };
            Raster::new(name, 10, 10, vec![vec![v; 100]], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap()
        };
        let mut app = RustGisApp::with_sample();
        let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&tile("west", 0.0, 1.0), 0).unwrap());
        app.session.run("layer.addDataBytes", &json!({"fileName": "west.tif", "data": data})).unwrap();
        let west = app.session.map().layers.iter().rev().find(|l| l.is_raster()).unwrap().name.clone();
        let east = dir.join("east.tif");
        std::fs::write(&east, geotiff::write(&tile("east", 0.5, 2.0), 0).unwrap()).unwrap();
        let out = dir.join("joined.tif");
        let layers = app.session.map().layers.len();
        app.workflow.section = "mosaic";
        let m = &mut app.workflow.mosaic;
        m.inputs = vec![("gone".into(), false), (west.clone(), false), (east.display().to_string(), true)];
        m.name = "joined".into();
        m.path = out.display().to_string();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(500.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                workflows(app, ui, &Tokens::light());
            },
            app,
        );
        h.run();
        assert_eq!(h.state().workflow.mosaic.inputs.len(), 2, "a layer gone from the map leaves the list");
        h.get_by_label("Mosaic").click();
        // A few frames, not until it settles: its spinner keeps drawing while it runs.
        h.run_steps(2);
        assert!(h.state().workflow.job.as_ref().is_some_and(|j| j.name == "Mosaic Rasters"), "{:?}", h.state().workflow.error);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while land_job(h.state_mut()) {
            assert!(std::time::Instant::now() < end, "the run never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the mosaic to land
        }
        let app = h.state();
        assert!(app.workflow.error.is_none(), "{:?}", app.workflow.error);
        // One layer more (east was read, not added), 15 cells across, west's cells where they overlap.
        assert_eq!(app.session.map().layers.len(), layers + 1);
        let r = app
            .session
            .map()
            .layer_by_name("joined")
            .and_then(|l| l.raster.as_ref()?.preview_ok("test fixture").cloned())
            .expect("the mosaic");
        assert_eq!((r.width, r.height), (15, 10));
        assert_eq!((r.bands[0].data[7], r.bands[0].data[12]), (1.0, 2.0));
        assert!(out.is_file());
        drop(h);
        // With one input left, the button is off.
        let mut app = RustGisApp::with_sample();
        app.workflow.section = "mosaic";
        app.workflow.mosaic.inputs = vec![(east.display().to_string(), true)];
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(500.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                workflows(app, ui, &Tokens::light());
            },
            app,
        );
        h.run();
        h.get_by_label("Mosaic").click();
        h.run();
        assert!(h.state().workflow.job.is_none());
        drop(h);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The Overlap list (#2595) says what the operator chosen does, and Mosaic runs with it; the
    /// default sends none.
    #[test]
    fn a_mosaic_runs_with_the_operator_its_section_shows() {
        use rustgis_engine::data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
        for (choose, sent, value) in [(None, Value::Null, 1.0), (Some("Mean"), json!("mean"), 1.5), (Some("Last"), json!("last"), 2.0)] {
            let mut app = RustGisApp::with_sample();
            for (name, v) in [("west", 1.0), ("east", 2.0)] {
                let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.1, pixel_height: -0.1 };
                let r = Raster::new(name, 4, 4, vec![vec![v; 16]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
                let bytes = geotiff::write(&r, 0).unwrap();
                let layer = rustgis_engine::map::RasterLayer::from_bytes(r, format!("{name}.tif"), bytes);
                rustgis_engine::cmd::raster::add_raster(&mut app.session, name, layer).unwrap();
            }
            app.workflow.section = "mosaic";
            app.workflow.mosaic.inputs = vec![("west".into(), false), ("east".into(), false)];
            app.workflow.mosaic.name = "joined".into();
            let mut fonts = false;
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(500.0, 900.0)).build_ui_state(
                move |ui, app: &mut RustGisApp| {
                    if !fonts {
                        crate::theme::install_fonts(ui.ctx(), &[], None);
                        fonts = true;
                        return;
                    }
                    workflows(app, ui, &Tokens::light());
                },
                app,
            );
            h.run();
            h.get_by_label("Where tiles overlap, the first in the list with data wins.");
            if let Some(name) = choose {
                h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Overlap").click();
                h.run();
                h.get_by_label(name).click();
                h.run();
                assert!(h.query_by_label("Where tiles overlap, the first in the list with data wins.").is_none());
            }
            h.get_by_label("Mosaic").click();
            h.run_steps(2);
            let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while land_job(h.state_mut()) {
                assert!(std::time::Instant::now() < end, "the run never landed");
                std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polling for the mosaic to land
            }
            let app = h.state();
            assert!(app.workflow.error.is_none(), "{:?}", app.workflow.error);
            let layer = app.session.map().layer_by_name("joined").expect("the mosaic");
            let r = layer.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
            assert_eq!(r.bands[0].data[5], value, "{choose:?}");
            let ran = app.session.log.entries().filter(|e| e.command == "raster.mosaic").last().expect("the run's record").params.clone();
            assert_eq!(ran.get("operator").cloned().unwrap_or(Value::Null), sent, "{choose:?}");
        }
    }

    /// Another project opening, or another map shown, leaves the Mosaic list's layers, a
    /// same-named one there too: they were the old map's. Its files stay, as they are on no map.
    #[test]
    fn another_project_leaves_the_mosaic_list_layers() {
        let mut app = RustGisApp::with_sample();
        app.workflow.mosaic.inputs = vec![("west".to_string(), false), ("tiles/east.tif".to_string(), true)];
        let rasters = ["west".to_string()];
        let ctx = egui::Context::default();
        let draw = |app: &mut RustGisApp| {
            ctx.run_ui(egui::RawInput::default(), |ui| mosaic_section(app, ui, &rasters)).textures_delta.clear();
        };
        draw(&mut app);
        assert_eq!(app.workflow.mosaic.inputs.len(), 2, "kept in its own project");
        app.session.run("project.new", &Value::Null).unwrap();
        draw(&mut app);
        assert_eq!(app.workflow.mosaic.inputs, vec![("tiles/east.tif".to_string(), true)]);
        // Another map of the same project.
        app.workflow.mosaic.inputs.insert(0, ("west".to_string(), false));
        draw(&mut app);
        assert_eq!(app.workflow.mosaic.inputs.len(), 2, "kept on its own map");
        app.session.run("map.new", &json!({"name": "Other"})).unwrap();
        draw(&mut app);
        assert_eq!(app.workflow.mosaic.inputs, vec![("tiles/east.tif".to_string(), true)]);
        // The map shown deleted: the next one takes its place (index 0) and is another map.
        let first = app.session.project.maps[0].name.clone();
        app.session.run("map.activate", &json!({"name": first})).unwrap();
        draw(&mut app);
        app.workflow.mosaic.inputs.insert(0, ("west".to_string(), false));
        draw(&mut app);
        assert_eq!(app.workflow.mosaic.inputs.len(), 2, "kept on its own map");
        app.session.run("map.remove", &json!({"name": first})).unwrap();
        assert_eq!(app.session.project.active_map, 0);
        draw(&mut app);
        assert_eq!(app.workflow.mosaic.inputs, vec![("tiles/east.tif".to_string(), true)]);
    }

    /// Commands find a raster by its name, case aside: a layer whose name another listed one has
    /// isn't offered, as it would be read as that one, and the section says so.
    #[test]
    fn a_name_two_layers_share_is_offered_once() {
        let mut app = RustGisApp::with_sample();
        app.workflow.mosaic.inputs = vec![("DEM".to_string(), false)];
        let rasters = ["DEM".to_string(), "dem".to_string(), "west".to_string()];
        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| mosaic_section(&mut app, ui, &rasters)).textures_delta.clear();
        assert_eq!(app.workflow.mosaic.add, "west", "\"dem\" would be read as \"DEM\"");
        // A raster named as a vector layer before it ("Cities", case aside) is read as that one.
        app.workflow.mosaic.inputs.clear();
        app.workflow.mosaic.add.clear();
        let rasters = ["cities".to_string(), "west".to_string()];
        ctx.run_ui(egui::RawInput::default(), |ui| mosaic_section(&mut app, ui, &rasters)).textures_delta.clear();
        assert_eq!(app.workflow.mosaic.add, "west", "\"cities\" would be read as the vector layer \"Cities\"");
    }

    /// A listed layer whose name another layer comes to have (renamed, or moved before it) can't be
    /// told apart by the command, so Mosaic waits until one of them is renamed.
    #[test]
    fn a_listed_name_another_layer_comes_to_share_holds_the_mosaic() {
        let mut app = RustGisApp::with_sample();
        let (listed, other) = {
            let layers = &app.session.map().layers;
            (layers[0].name.clone(), layers[1].id)
        };
        app.workflow.mosaic.inputs = vec![(listed.clone(), false), ("tiles/east.tif".to_string(), true)];
        let rasters = [listed.clone()];
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(500.0, 600.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                mosaic_section(app, ui, &rasters);
            },
            app,
        );
        h.run();
        let off = |h: &egui_kittest::Harness<'_, RustGisApp>| {
            egui_kittest::kittest::NodeT::accesskit_node(&h.get_by_label("Mosaic")).is_disabled()
        };
        assert!(!off(&h), "two inputs, each its own");
        h.state_mut().session.run("layer.rename", &json!({"layer": other, "name": listed.to_lowercase()})).unwrap();
        h.run();
        assert!(off(&h), "{listed} is now two layers' name");
    }

    /// Interpolate runs on a thread of its own from the pane (#1291 step 3): the pane goes on while
    /// it works, a second run waits for the first, and its layer lands through its command, which
    /// Record Task takes without the raster it handed over (a replay works it out again).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_slow_workflow_runs_on_a_thread_and_lands() {
        let mut app = RustGisApp::with_sample();
        app.ws.recording = Some(Vec::new());
        let layers = app.session.map().layers.len();
        let p = json!({"layer": "Cities", "field": "pop_max", "cellSize": 2});
        run(&mut app, "analysis.interpolate", p.clone());
        assert!(app.workflow.job.is_some() && app.workflow.error.is_none(), "{:?}", app.workflow.error);
        run(&mut app, "analysis.interpolate", p.clone());
        assert!(app.workflow.error.as_deref().is_some_and(|e| e.contains("still running")), "{:?}", app.workflow.error);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while land_job(&mut app) {
            assert!(std::time::Instant::now() < end, "the run never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for workflow completion
        }
        assert!(app.workflow.job.is_none() && app.workflow.error.is_none(), "{:?}", app.workflow.error);
        assert!(app.workflow.result.as_ref().is_some_and(|r| r["layer"].is_u64()), "{:?}", app.workflow.result);
        assert_eq!(app.session.map().layers.len(), layers + 1);
        let steps = app.ws.recording.as_deref().unwrap_or_default();
        let step = steps.last().expect("recorded");
        assert_eq!(step.command, "analysis.interpolate");
        assert!(step.params.get("ran").is_none() && step.params["field"] == "pop_max", "{:?}", step.params);
        // Opening another project stops a run at once, and says so: the pane is free again.
        run(&mut app, "analysis.interpolate", p.clone());
        let control = app.workflow.job.as_ref().map(|j| j.control.clone()).expect("started");
        app.session.run("project.new", &Value::Null).unwrap();
        assert!(!land_job(&mut app));
        assert!(app.workflow.job.is_none() && control.is_cancelled());
        assert!(app.workflow.error.as_deref().is_some_and(|e| e.contains("project was closed")), "{:?}", app.workflow.error);
        // From the map's menu: the pane opens at the section to show it, and a second run, which
        // must wait, is said in the status bar too.
        app.session.run("project.sample", &Value::Null).unwrap();
        run_elsewhere(&mut app, "interpolate", "analysis.interpolate", p.clone());
        assert!(app.workflow.job.is_some() && app.workflow.section == "interpolate");
        assert_eq!(app.ui.right, Some(crate::RightPane::Workflows));
        run_elsewhere(&mut app, "interpolate", "analysis.interpolate", p);
        assert!(app.session.notices.iter().any(|n| n.text.contains("still running")));
        while land_job(&mut app) {
            assert!(std::time::Instant::now() < end, "the run never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for workflow completion
        }
    }

    /// The real Convert button asks for a destination first, starts the export job and lands
    /// its file; dismissing the picker never starts a conversion.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn interop_button_starts_an_export_after_picking_a_file() {
        let mut app = RustGisApp::with_sample();
        app.ui.right = Some(crate::RightPane::Workflows);
        app.workflow.section = "interop";
        app.workflow.layer = "Cities".into();
        app.workflow.format = "wkt".into();
        let dir = std::env::temp_dir().join(format!("rustgis-interop-button-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cities.csv");
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1480.0, 900.0)).with_pixels_per_point(1.3).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                app.ui(ui);
            },
            app,
        );
        h.run();
        let logged = h.state().session.log.entries().len();
        crate::dialogs::PICKED.with(|c| *c.borrow_mut() = None);
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Convert…").click();
        h.run();
        assert!(h.state().export_job.is_none());
        assert_eq!(h.state().session.log.entries().len(), logged, "dismissing the picker does no conversion");
        assert!(h.state().workflow.error.is_none());
        crate::dialogs::PICKED.with(|c| *c.borrow_mut() = Some(path.display().to_string()));
        h.get_by_role_and_label(egui::accesskit::Role::Button, "Convert…").click();
        h.step();
        assert!(h.state().export_job.is_some(), "{:?}", h.state().workflow.error);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while h.state().export_job.is_some() {
            assert!(std::time::Instant::now() < end, "conversion never landed");
            h.step();
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for the export result
        }
        h.run();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("wkt,"));
        assert_eq!(text.lines().count() - 1, h.state().session.map().layer_by_name("Cities").unwrap().dataset.features.len());
        assert_eq!(h.state().session.log.entries().last().unwrap().command, "data.convert");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Every workflow has named inputs, including both weights sharing a row (#790).
    #[test]
    fn every_workflow_names_its_inputs() {
        for &(section, _) in SECTIONS {
            let mut app = RustGisApp::with_sample();
            app.workflow.section = section;
            let mut fonts = false;
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(500.0, 1200.0)).build_ui_state(
                move |ui, app: &mut RustGisApp| {
                    if !fonts {
                        crate::theme::install_fonts(ui.ctx(), &[], None);
                        fonts = true;
                        return;
                    }
                    workflows(app, ui, &Tokens::light());
                },
                app,
            );
            h.run();
            if section == "suitability" {
                assert_eq!(h.query_all_by_role_and_label(egui::accesskit::Role::TextInput, "Weights").count(), 2);
                for label in ["First raster", "Second raster"] {
                    assert!(h.query_by_role_and_label(egui::accesskit::Role::ComboBox, label).is_some());
                }
            }
            if section == "mosaic" {
                assert!(h.query_by_role_and_label(egui::accesskit::Role::TextInput, "Name").is_some());
            }
            if section == "zonalStats" {
                for label in ["Band", "Prefix", "Output"] {
                    assert!(h.query_by_role_and_label(egui::accesskit::Role::TextInput, label).is_some());
                }
            }
        }
    }
}
