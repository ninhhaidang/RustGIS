//! Named checkpoints of the open project, kept in memory until it closes (#4884): an Undo step
//! the user or an agent names, so it outlives the Undo limit and can be gone back to.
use crate::{CmdResult, OpenViews, Project, Session, construction, notice_text::NoticeText, policy, s3_connections, undo_memory};
use rustgis_data::loss::LossCode;
use serde_json::{Value, json};

use std::collections::HashSet;
use std::sync::Arc;

/// Compact summary of what a checkpoint restore did inside the current command/script, shared
/// behind an [`Arc`] so nested guarded steps copy only a reference count (#4884).
#[derive(Clone, Default)]
pub(crate) struct Restored {
    /// Streamed layers `(map_instance_id, layer_id)` left empty by a checkpoint restore.
    pub(crate) empty_streamed: Vec<(u64, u32)>,
    /// Loaded row IDs `(map_instance_id, layer_id, ids)` brought back into editable layers,
    /// deduplicated per layer across repeated restores in the same script.
    pub(crate) source_ids: Vec<(u64, u32, HashSet<u64>)>,
}

/// How many checkpoints a project keeps.
pub(crate) const MAX_CHECKPOINTS: usize = 10;

pub(crate) struct Checkpoint {
    pub(crate) name: String,
    /// When it was taken, in milliseconds since 1970 (UTC).
    time: u64,
    pub(crate) project: Project,
    layout: Option<usize>,
    trust: (policy::Trust, policy::Trust, policy::Trust),
    constructions: construction::Cache,
    s3_pending: Vec<s3_connections::PendingS3>,
    pub(crate) memory: undo_memory::SnapshotMemory,
    /// [`Session::user_steps`] when it was taken.
    pub(crate) user_steps: u64,
    /// How long [`Session::database_saves`] was when it was taken.
    database_saves: usize,
    /// Whether an agent or a plugin took it, and so can delete it. One it takes under the name of
    /// the user's stays the user's.
    by_agent: bool,
}

impl Session {
    /// Save As named the project after its file: the checkpoints that had the old name follow,
    /// so restoring one doesn't bring back the name of the file it was saved from.
    pub(crate) fn name_checkpoints(&mut self, was: &str, name: &str) {
        for checkpoint in &mut self.undo_memory.checkpoints {
            if checkpoint.project.name == was {
                checkpoint.project.name = name.to_string();
            }
        }
    }
}

impl Checkpoint {
    /// After its project changed in place.
    pub(crate) fn remeasure(&mut self) {
        self.memory = undo_memory::SnapshotMemory::of(&self.project);
    }
}

fn name_of(p: &Value) -> Result<String, String> {
    let name = crate::cmd::ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or("name is required")?;
    crate::cmd::within("name", "a checkpoint's name", name, 200)
}

pub(crate) fn take(s: &mut Session, p: &Value) -> CmdResult {
    let name = name_of(p)?;
    let mut project = s.project.clone();
    // As an Undo step does: a layer read in place keeps its source, not the rows of the view.
    crate::strip_windows(&mut project);
    let checkpoint = Checkpoint {
        name: name.clone(),
        time: web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0, |t| t.as_millis() as u64),
        layout: s.active_layout,
        trust: (s.trusted_tasks.clone(), s.trusted_models.clone(), s.trusted_notebooks.clone()),
        constructions: s.constructions.clone(),
        s3_pending: s.s3_pending.clone(),
        memory: undo_memory::SnapshotMemory::of(&project),
        user_steps: s.user_steps,
        database_saves: s.database_saves.len(),
        by_agent: s.is_agent_caller() && s.undo_memory.checkpoints.iter().all(|c| c.name != name || c.by_agent),
        project,
    };
    let list = &mut s.undo_memory.checkpoints;
    let before = list.len();
    list.retain(|c| c.name != name);
    let replaced = list.len() != before;
    list.push(checkpoint);
    if replaced {
        // It stays replaced though a script around this fails, so it stays said.
        let mark = s.notice_mark();
        s.notify_text(NoticeText::format("Checkpoint \"{name}\" was replaced.", [("name", name.clone().into())]), false);
        s.retain_written_notices(mark);
    }
    s.trim_checkpoints();
    s.undo_memory.publish(&s.project, &s.undo, &s.redo, s.state);
    Ok(json!({"name": name, "replaced": replaced, "count": s.undo_memory.checkpoints.len()}))
}

/// Deletes a named checkpoint (#6077). The project, its Undo steps and the others stay as they are.
/// A name no checkpoint has is said, not refused: a script made of the session log may delete one
/// taken before the log began, and its other steps still run.
pub(crate) fn delete(s: &mut Session, p: &Value) -> CmdResult {
    let name = name_of(p)?;
    let list = &mut s.undo_memory.checkpoints;
    let Some(at) = list.iter().position(|c| c.name == name) else {
        let count = list.len();
        s.notify_text(
            NoticeText::format("No checkpoint is named \"{name}\": nothing was deleted.", [("name", name.clone().into())]),
            false,
        );
        return Ok(json!({"name": name, "deleted": false, "count": count}));
    };
    let by_agent = list[at].by_agent;
    if s.is_agent_caller() && !by_agent {
        return Err(format!("an agent cannot delete \"{name}\": the user took it"));
    }
    s.undo_memory.checkpoints.remove(at);
    // It stays deleted though a script around this fails, so it stays said.
    let mark = s.notice_mark();
    s.notify_text(NoticeText::format("Checkpoint \"{name}\" was deleted.", [("name", name.clone().into())]), false);
    s.retain_written_notices(mark);
    s.undo_memory.publish(&s.project, &s.undo, &s.redo, s.state);
    Ok(json!({"name": name, "deleted": true, "count": s.undo_memory.checkpoints.len()}))
}

pub(crate) fn list(s: &mut Session, _: &Value) -> CmdResult {
    let sizes = s.undo_memory.checkpoint_sizes(&s.project);
    let rows = s.undo_memory.checkpoints.iter().zip(sizes).map(|(c, bytes)| json!({"name": c.name, "time": c.time, "bytes": bytes}));
    Ok(Value::Array(rows.collect()))
}

/// Restores a named checkpoint as one Undo step.
///
/// Runs synchronously on the UI thread like `edit.undo` / `edit.redo` and `fresh_source_ids`: it
/// swaps `Session::project`, trust state and constructions atomically inside the session's active
/// transaction without a background copy. Unchanged layers share `Features` by `Arc` in O(1);
/// `restored_source_ids` only scans editable database layers that a transaction running now began
/// with other rows of the checkpoint's own baseline, bounded by `memory::planned` (8-128 MiB,
/// typically tens of milliseconds at peak).
pub(crate) fn restore(s: &mut Session, p: &Value) -> CmdResult {
    let name = name_of(p)?;
    #[cfg(not(target_arch = "wasm32"))]
    if s.journal_replay.is_some() {
        return Err("it went back to a checkpoint, which isn't kept after RustGIS closes".into());
    }
    let Some(checkpoint) = s.undo_memory.checkpoints.iter().find(|c| c.name == name) else {
        return Err(format!("no checkpoint named \"{name}\" (project.checkpoints lists them; they last until the project closes)"));
    };
    // As an agent undoes only its own step: it doesn't take the user's work back with a restore.
    if s.is_agent_caller() && checkpoint.user_steps != s.user_steps {
        return Err(format!("an agent cannot restore \"{name}\": the user changed the project since it was taken"));
    }
    let (mut project, saves) = (checkpoint.project.clone(), checkpoint.database_saves);
    let (layout, trust, constructions, s3_pending) =
        (checkpoint.layout, checkpoint.trust.clone(), checkpoint.constructions.clone(), checkpoint.s3_pending.clone());
    for warning in Session::wait_in_place_point_clouds(&mut project, s.in_place_wait)? {
        s.warn(warning);
    }
    let id_budget = rustgis_data::memory::planned(8 << 20, 128 << 20, 1);
    #[cfg(test)]
    let id_budget = s.restore_budget.unwrap_or(id_budget);
    let restored_ids = restored_source_ids(&s.layers_at_start, &s.project, &project, s.restored_checkpoint.as_deref(), &name, id_budget)?;
    let mut saved = saved_since(&s.project, &project);
    for layer in s.database_saves.get(saves..).unwrap_or_default() {
        if !saved.contains(layer) {
            saved.push(layer.clone());
        }
    }
    // Its rows aren't new ones: an edited database layer keeps their keys ([`crate::fresh_source_ids`]).
    s.restores = s.restores.wrapping_add(1);
    s.merged = None;
    // Checkpoint restore stays in the same project (no files swapped), so swap_project only uses
    // `layout` and leaves the active report, presentation, and notebook selections untouched.
    let (mut current, ..) = s.swap_project(project, OpenViews { layout, ..Default::default() }, trust, constructions, s3_pending, None);
    let kept = s.keep_swapped_rows(&mut current);
    let mut empty_streamed = Vec::new();
    for map in &s.project.maps {
        let map_id = map.instance_id();
        for layer in &map.layers {
            if layer.is_streamed() && layer.dataset.features.is_empty() {
                empty_streamed.push((map_id, layer.id));
            }
        }
    }
    let mut restored = match s.restored_checkpoint.take() {
        Some(prev) => Arc::unwrap_or_clone(prev),
        None => Restored::default(),
    };
    restored.empty_streamed = empty_streamed;
    for (map_id, layer_id, ids) in restored_ids {
        if let Some((_, _, existing)) = restored.source_ids.iter_mut().find(|(m, l, _)| *m == map_id && *l == layer_id) {
            let new_count = ids.iter().filter(|id| !existing.contains(*id)).count();
            existing.try_reserve(new_count).map_err(|e| format!("could not reserve restored row IDs: {e}"))?;
            existing.extend(ids);
        } else {
            restored.source_ids.push((map_id, layer_id, ids));
        }
    }
    s.restored_checkpoint = Some(Arc::new(restored));
    s.touch_geometry_except(&kept);
    #[cfg(not(target_arch = "wasm32"))]
    crate::cmd::connections::came_back(s);

    let mut said = NoticeText::format(
        "Restored checkpoint \"{name}\"; Undo returns to how the project was. The project wasn't saved, and files written since the checkpoint stay as they are.",
        [("name", name.clone().into())],
    );
    if !saved.is_empty() {
        said = NoticeText::format(
            "{restored} Saved or read again from their source since: {layers}. Restoring doesn't take back what was written there.",
            [("restored", said), ("layers", saved.join(", ").into())],
        );
    }
    s.notify_text(said, false);
    Ok(json!({"name": name, "savedSince": saved}))
}

/// The rows an editable database layer had as a transaction started: what [`crate::fresh_source_ids`]
/// compares the layer with as that transaction ends. Both are shared with its snapshot, not copied.
pub(crate) struct Started {
    map: u64,
    layer: u32,
    versions: rustgis_map::source::Versions,
    features: rustgis_data::Features,
}

impl Started {
    pub(crate) fn of(project: &Project) -> impl Iterator<Item = Self> + '_ {
        project.maps.iter().flat_map(|m| {
            m.layers.iter().filter_map(|l| {
                let (versions, features) = (l.edit_versions()?.clone(), l.dataset.features.clone());
                Some(Self { map: m.instance_id(), layer: l.id, versions, features })
            })
        })
    }
}

/// The loaded rows' ids in `checkpoint` that `fresh_source_ids` would take for new rows and give new
/// keys: those a layer lacked as a transaction running now (`started`) began, with the checkpoint's
/// own baseline. With another one (saved or loaded again since) it leaves the layer alone, so none
/// are needed. Those `noted` by an earlier restore in the same command are left out. Runs
/// synchronously on the UI thread inside `project.restore` alongside `swap_project` and
/// `fresh_source_ids`, skipping layers whose rows are still shared, and refuses past `budget` bytes.
fn restored_source_ids(
    started: &[Started],
    current: &Project,
    checkpoint: &Project,
    noted: Option<&Restored>,
    name: &str,
    budget: usize,
) -> Result<Vec<(u64, u32, HashSet<u64>)>, String> {
    let noted = noted.map_or(&[][..], |r| &r.source_ids);
    let mut kept_bytes: usize = noted.iter().map(|(_, _, ids)| crate::source_id_set_bytes(ids.len())).sum();
    let mut out = Vec::new();
    for ma in &checkpoint.maps {
        let map_id = ma.instance_id();
        for la in &ma.layers {
            let Some(versions) = la.edit_versions() else { continue };
            let also = la.postgis.as_ref().and(la.gpkg.as_ref()).map(|g| &g.versions);
            let known = noted.iter().find(|(m, l, _)| *m == map_id && *l == la.id).map(|(_, _, ids)| ids);
            let loaded = |id: &u64| {
                !known.is_some_and(|ids| ids.contains(id)) && (versions.get(*id).is_some() || also.is_some_and(|v| v.get(*id).is_some()))
            };
            let too_large = || {
                let mut layers = current.maps.iter().filter(|m| m.instance_id() == map_id).flat_map(|m| &m.layers);
                let edited = layers.any(|l| l.id == la.id && l.edit_versions().is_some_and(|v| v.shares(versions)));
                // By itself, a restore is compared with the layer as it is now: only these edits
                // would then be in its way.
                if edited {
                    format!(
                        "restoring \"{name}\" needs more memory than planned to keep the row keys of {}: save or discard that layer's edits first, as a command of its own",
                        la.name
                    )
                } else {
                    format!(
                        "restoring \"{name}\" inside a script, a task or another command needs more memory than planned to keep the row keys of {}: run project.restore as a command of its own",
                        la.name
                    )
                }
            };
            let mut brought = HashSet::new();
            for start in started.iter().filter(|b| b.map == map_id && b.layer == la.id && b.versions.shares(versions)) {
                let ids = || la.dataset.features.rows().map(|f| f.id()).filter(loaded);
                // Edits keep the rows' order, so rows it all still had need no set to tell.
                let mut then = start.features.rows().map(|f| f.id());
                if start.features.shares(&la.dataset.features) || ids().all(|id| then.any(|t| t == id)) {
                    continue;
                }
                let set_bytes = crate::source_id_set_bytes(start.features.len());
                if kept_bytes.saturating_add(set_bytes) > budget {
                    return Err(too_large());
                }
                let mut had = HashSet::new();
                had.try_reserve(start.features.len()).map_err(|e| format!("could not reserve source row IDs: {e}"))?;
                had.extend(start.features.rows().map(|f| f.id()));
                for id in ids().filter(|id| !had.contains(id)) {
                    if !brought.contains(&id) {
                        let next_bytes = kept_bytes.saturating_add(crate::source_id_set_bytes(brought.len().saturating_add(1)));
                        if next_bytes.saturating_add(set_bytes) > budget {
                            return Err(too_large());
                        }
                        brought.try_reserve(1).map_err(|e| format!("could not reserve restored row IDs: {e}"))?;
                        brought.insert(id);
                    }
                }
            }
            if !brought.is_empty() {
                kept_bytes = kept_bytes.saturating_add(crate::source_id_set_bytes(brought.len()));
                out.push((map_id, la.id, brought));
            }
        }
    }
    Ok(out)
}

/// The layers whose file or database record changed since `checkpoint`: restoring the project
/// doesn't take back what was written there.
fn saved_since(current: &Project, checkpoint: &Project) -> Vec<String> {
    fn layers(p: &Project) -> impl Iterator<Item = &rustgis_map::Layer> {
        p.maps.iter().flat_map(|m| &m.layers)
    }
    layers(current)
        .filter(|now| {
            layers(checkpoint).find(|then| then.instance_id() == now.instance_id()).is_some_and(|then| {
                now.synced != then.synced
                    || match (now.edit_versions(), then.edit_versions()) {
                        (Some(a), Some(b)) => !a.shares(b),
                        (a, b) => a.is_some() != b.is_some(),
                    }
            })
        })
        .map(|l| l.name.clone())
        .collect()
}

impl Session {
    /// Drops the oldest checkpoints past their limits, and says which.
    pub(crate) fn trim_checkpoints(&mut self) {
        self.undo_memory.trim_checkpoints(&self.project);
        self.say_dropped_checkpoints();
    }

    pub(crate) fn say_dropped_checkpoints(&mut self) {
        let dropped = std::mem::take(&mut self.undo_memory.dropped_checkpoints);
        if dropped.is_empty() {
            return;
        }
        let text = NoticeText::format(
            "Dropped the checkpoints {names}: a project keeps up to {limit}, within its memory budget.",
            [("names", dropped.join(", ").into()), ("limit", MAX_CHECKPOINTS.to_string().into())],
        );
        let mark = self.notice_mark();
        self.notify_loss(LossCode::DroppedCheckpoints, text);
        self.retain_written_notices(mark);
    }
}
