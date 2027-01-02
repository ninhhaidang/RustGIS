//! Project tab (backstage), undo/redo and tool switching.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::ps;
use crate::notice_text::NoticeText;
use crate::{CmdResult, CommandSpec as C, OnACopy, Project, Session, Tool};
use rustgis_data::error::ErrorCode;

pub fn commands() -> Vec<C> {
    vec![
        // Replacing or saving the project isn't an undoable edit: these are `.view()` commands
        // that manage `dirty` and the history themselves.
        C::new("project.new", "New Project", "Project", new).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Replaces)).key("Mod+N").view().params(r#"{"name"?: string}"#),
        C::new("project.sample", "World Atlas Sample", "Project", sample).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Replaces)).view(),
        C::new("project.open", "Open Project", "Project", open).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Replaces).with(crate::policy::Effect::Files)).key("Mod+O").view().read_ahead("Open Project", true, open_ahead).params(r#"{"path": string}"#),
        C::new("project.openText", "Open Project (from text)", "Project", open_text).roles(&[crate::ParamRole { key: "text", role: crate::Role::Document(crate::Document::Project) }]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Replaces).with(crate::policy::Effect::Network)).view().params(r#"{"text": project JSON, "fileName"?: string, "package"?: "true for package contents: never restore saved layer secrets"}"#),
        // An agent's save is made where it runs: the window allows one save at a time, its own.
        C::new("project.save", "Save Project", "Project", save).inputs(save_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).key("Mod+S").view().export("Save Project", save_work).scoped_read(crate::ScopedRead::None).params(r#"{"path"?: string}"#),
        C::new("project.saveAs", "Save Project As", "Project", save_as).inputs(save_as_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).key("Mod+Shift+S").view().export("Save Project As", save_as_work).scoped_read(crate::ScopedRead::None).params(r#"{"path": string}"#),
        C::new("project.rename", "Rename Project", "Project", rename).roles(&[]).effects(crate::policy::Effects::NONE).params(r#"{"name": string}"#),
        C::new("project.coordinateSystem", "Project Coordinate System", "Project", coordinate_system).roles(&[]).effects(crate::policy::Effects::NONE)
            .on_a_copy(OnACopy::UnlessItTouchesFiles)
            .params(r#"{"crs"?: the system new maps are drawn in and new empty layers are held in: EPSG:<code>, ESRI:<code>, WKT, a PROJ string or ENGINEERING (a local engineering drawing in metres) ("" or null: none, as a project starts; omitted: kept), "fromFirstLayer"?: bool (while the project has none, the first layer added with a coordinate system gives it, and an empty map still in Web Mercator is drawn in it; on in a new project; omitted: kept)}"#),
        C::new("edit.undo", "Undo", "Quick Access Toolbar", |s, _| s.move_history(false)).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::History))
            .key("Mod+Z")
            .view()
            .when(|s| if s.can_undo() { None } else { Some("nothing to undo") }),
        C::new("edit.redo", "Redo", "Quick Access Toolbar", |s, _| s.move_history(true)).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::History))
            .key("Mod+Y")
            .view()
            .when(|s| if s.can_redo() { None } else { Some("nothing to redo") }),
        C::new("project.checkpoint", "Save Checkpoint", "Project", crate::checkpoints::take).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Edits))
            .view()
            .params(r#"{"name": string} → {name, replaced, count} (keeps the project as it is now, in memory until it closes, to go back to with project.restore: layers, styles, labels, layouts, data held in the project and the view; data read from files and databases isn't copied. A name used before is replaced. Up to 10 are kept, within the undoBytes budget: the oldest are dropped, and said)"#),
        C::new("project.checkpoints", "List Checkpoints", "Project", crate::checkpoints::list).roles(&[]).effects(crate::policy::Effects::NONE)
            .view()
            .params(r#"{} → [{name, time: milliseconds since 1970 (UTC), bytes: memory it holds beyond the open project}] (the project's checkpoints, oldest first)"#),
        C::new("project.deleteCheckpoint", "Delete Checkpoint", "Project", crate::checkpoints::delete).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Edits))
            .view()
            .params(r#"{"name": string} → {name, deleted, count} (deletes a checkpoint, which can't be undone, and frees the memory only it holds. The project and its Undo steps stay as they are. A name no checkpoint has gives a notice and "deleted": false. An agent can't delete a checkpoint the user took)"#),
        C::new("project.restore", "Restore Checkpoint", "Project", crate::checkpoints::restore).roles(&[]).effects(crate::policy::Effects::NONE)
            .params(r#"{"name": string} → {name, savedSince: [layer name]} (brings the project back to a checkpoint as one Undo step, keeping its file and without saving it. Files written and database edits saved since stay as they are, and the notice names the layers saved to a database or read again since. An agent can't restore a checkpoint the user has changed the project since)"#),
        C::new("tool.set", "Set Map Tool", "Home › Navigate", set_tool).roles(&[]).effects(crate::policy::Effects::NONE)
            .view()
            .params(r#"{"tool": "explore"|"select"|"selectPolygon"|"selectLasso"|"selectRadius"|"zoomIn"|"measure"|"measureArea"|"createPoint"|"createLine"|"createPolygon"|"editVertices"|"rotatedBox"|"circle"|"cutPolygon"|"reshape"|"graphicPoint"|"graphicText"|"graphicLine"|"graphicCurve"|"graphicFreehand"|"graphicPolygon"|"graphicLasso"|"graphicRectangle"|"graphicCircle"|"graphicEllipse"|"graphicPicture"}"#),
        C::new("info.project", "Project Info", "Project", info).inputs(super::tiles::listing_inputs).roles(&[]).effects(crate::policy::Effects::NONE).view().params(r#"{"nameFilter"?: string, "includeFields"?: bool}"#),
        C::new("project.needsAttention", "Needs Attention", "Project", needs_attention).roles(&[]).effects(crate::policy::Effects::NONE).view().params(
            r#"{} → [{kind, map, subject, count, status, cause, action, guide, details, actions: [{cmd, params}]}] (what needs attention in the project: missing or unreadable layer sources, and layers whose features Check Geometry flagged this session). kind is the row's stable identity ("source-unreadable", "geometry-invalid"), not an error code: with map and subject it keys the row (a duplicated map keeps its layer ids), and it stays the same when the cause changes. One row per layer and kind: count is how many features it covers (1 for a source). status is "open", or "needs-rechecking" when the layer's geometry or rows changed after the check, or "not-checked" for a layer with features excluded and no check since the project opened (count 0, actions: Check again; not counted as needing attention). excluded is how many of a geometry row's flagged features are excluded (attention.exclude), which count leaves out (for a not-checked row, how many shapes); a row whose features are all excluded isn't listed unless its layer changed after the check (then it is "needs-rechecking" with count 0 and Check again as its only action, counted as needing attention), and one whose layer is excluded whole never is (attention.exclusions lists the exclusions). cause is one plain sentence. action says what to do: the error code's advice when the cause has a code, otherwise the kind's; guide is the URL of the user guide entry for that advice. For source-unreadable, details is {errorCode: the cause's error code (see rustgis-cli explain), null when the error has none; path: the source path; error: the reader's message, null when the error code already says it}. For geometry-invalid, details is {checked, of: the features checked of those the layer had (fewer when it ran on a selection or a definition query), problems: {problem id: features}}, or {excluded: shapes excluded (features with the same shape share one)} for a not-checked row; attention.features lists the features that aren't excluded, a page at a time ("excluded": true lists those that are). Results of Check Geometry are kept for the session only (run it with gp.run), never saved. Layer subjects are {kind: "layer", id}. Activate the named map before running an action; actions is empty when an earlier map has the same name, until one of them is renamed. Supply a replacement path to run layer.repairSource."#,
        ),
        C::new("attention.features", "Needs Attention Features", "Project", crate::attention::geometry::listed).roles(&[]).effects(crate::policy::Effects::NONE).view().params(
            r#"{"layer": name|id (in the active map), "kind": "geometry-invalid", "offset"?: whole number (default 0), "limit"?: 1 to 500 (default 50), "excluded"?: bool (true: the flagged features that are excluded instead of those that aren't)} → {kind, map, subject, count: flagged features not excluded, excluded: those excluded, status, offset, features: [{subject: {kind: "feature", layer, fingerprint}, id, problems: [problem id], problem: plain words, detail: what is wrong, null unless the feature is as checked and costs at most 500 (vertices, plus one per ring and part), within 25,000 described per request (problem says it otherwise), now: "asChecked"|"notCompared"|"notFound" (notCompared: the layer changed since the check (status "needs-rechecking"), or is read in place, so the feature is listed as the check found it, not compared or described; notFound: it isn't at its row as checked: moved, deleted, or its id changed), reason: why it is excluded, null when it isn't, actions: [{cmd, params}]: Zoom to and Select while asChecked, and attention.include for an excluded one}], omitted: the features this page doesn't list of those it lists from} (the features Check Geometry flagged in a layer of project.needsAttention, in the order it checked them)"#,
        ),
        C::new("attention.select", "Select Flagged Features", "Project", crate::attention::geometry::select).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r#"{"layer": name|id (in the active map), "kind": "geometry-invalid", "fingerprint"?: a feature's, from its subject (default: every flagged feature), "id"?: whole number (with fingerprint: that feature only, not every flagged feature of its shape), "row"?: whole number (with fingerprint: the feature at that row as checked, as a listed feature's action gives it, told apart from an identical one; refused once that row no longer holds it)} → {selected, missing: flagged features that aren't at their rows as checked (moved, deleted, or their ids changed), which it doesn't select} (selects the features Check Geometry flagged, without those excluded unless fingerprint names one; refused while the row needs rechecking, until Check Geometry runs again, and for a layer read in place)"#,
        ),
        C::new("attention.zoomTo", "Zoom To Flagged Feature", "Project", crate::attention::geometry::zoom_to).roles(&[]).effects(crate::policy::Effects::NONE).view().params(
            r#"{"layer": name|id (in the active map), "kind": "geometry-invalid", "fingerprint": a feature's, from its subject, "id"?: whole number (that feature only, not every flagged feature of its shape), "row"?: whole number (the feature at that row as checked, as a listed feature's action gives it; refused once that row no longer holds it)} → {features} (zooms to a feature Check Geometry flagged; refused while the row needs rechecking, until Check Geometry runs again, and for a layer read in place)"#,
        ),
        C::new("attention.exclude", "Exclude From Needs Attention", "Project", crate::attention::exclusions::exclude).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r#"{"layer": name|id (in the active map), "kind": "geometry-invalid", "scope": "feature"|"layer" (feature: the features with these fingerprints; layer: every feature, so the kind's row for the layer goes), "fingerprints"?: [a feature's fingerprint, from its subject] (scope feature: required, 1 to 250,000; scope layer: not given), "reason": text (required: why they are fine, one line of at most 500 characters)} → {excluded: exclusions added, reworded: already excluded, now with this reason, flagged: fingerprints that match a feature the layer's latest Check Geometry flagged (scope layer: every feature it flagged), notFlagged: those that don't (excluded too, for a later check), null when the layer wasn't checked since the project opened} (says the features, or the layer, need no attention for the kind: they leave project.needsAttention's rows and count, saved with the project; one Undo step. Refused when it would change nothing: each already excluded with this reason. A feature is matched by its geometry's fingerprint: after an edit to its shape the next check flags it again)"#,
        ),
        C::new("attention.include", "Include In Needs Attention", "Project", crate::attention::exclusions::include).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r#"{"layer": name|id (in the active map), "kind": "geometry-invalid", "scope": "feature"|"layer", "fingerprints"?: [a feature's fingerprint] (scope feature: those features), "reason"?: text (scope feature: the features excluded with this reason; with fingerprints, only those of both)} → {included} (takes exclusions back, so their features need attention again; one Undo step. Scope feature needs fingerprints or reason; scope layer takes neither. Refused when it would take back none)"#,
        ),
        C::new("attention.exclusions", "Needs Attention Exclusions", "Project", crate::attention::exclusions::list).roles(&[]).effects(crate::policy::Effects::NONE).view().params(
            r#"{"layer"?: name|id (in the active map; default: every layer of every map)} → [{map, subject: {kind: "layer", id}, kind, scope: "feature"|"layer", reason, count: features excluded that the layer's latest Check Geometry flagged (1 for the layer) or, when flagged is null, shapes excluded (features with the same shape share one), flagged: features the layer's latest Check Geometry flagged that it covers, null when the layer wasn't checked since the project opened or, for scope feature, when only some of its features were, status: "applied", actions: [{cmd: "attention.include", params}]}, or {map, subject, kind, scope, reason (each null when not text), status: "unused" (from a newer RustGIS, or damaged: kept unchanged when the project is saved, never applied), actions: []}] (the project's exclusions from Needs attention, grouped per layer, kind, scope and reason)"#,
        ),
        C::new("info.commands", "List Commands", "Help", list).roles(&[]).effects(crate::policy::Effects::NONE).view(),
        // The session log (#797): read, written out, emptied, turned on or off. It sits outside
        // the project, so none of these changes the project or takes an undo step.
        C::new("project.log", "Session Log", "Project", log).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).view().params(
            r#"{"since"?: milliseconds since 1970 (UTC), "until"?: milliseconds, "command"?: "a command id, or the start of one (layer.)", "failed"?: bool (true: only those that failed; false: only those that succeeded), "limit"?: entries, a whole number (default 100, the newest; 1 to 1000)} → {"entries": [{"at", "command", "params", "ok", "error"?, "millis", "project": the project open when it ran, "partial"?: true when params were cut or had secrets taken out, "plugin"?: the session plugin that asked for it between its commands}], "count": matching, "total": in the log, "on": bool}"#,
        ),
        C::new("project.exportLog", "Export Session Log", "Project", export_log).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .view()
            .params(r#"{"path": ".csv, .jsonl or .ndjson file", "format"?: "csv"|"jsonl" (for a path with no extension; one given must match the extension)}"#),
        C::new("project.clearLog", "Clear Session Log", "Project", clear_log).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved)).view(),
        C::new("project.logCommands", "Log Commands", "Project", log_commands).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved)).view().params(r#"{"on"?: bool (default: turn it the other way)}"#),
    ]
}

/// `project.needsAttention` is cheap on the UI thread: it inspects layer metadata and what the
/// session's geometry checks kept, reads no feature and does no I/O.
fn needs_attention(s: &mut Session, _: &Value) -> CmdResult {
    Ok(Value::Array(crate::attention::rows(s)))
}

/// `project.log`: the log's entries that match, newest last.
fn log(s: &mut Session, p: &Value) -> CmdResult {
    // Milliseconds as a whole number or not (1.7e12), never below 0.
    let num = |k: &str| -> Result<Option<u64>, String> {
        match p.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v
                .as_f64()
                .filter(|n| n.is_finite() && *n >= 0.0)
                .map(|n| Some(n as u64))
                .ok_or_else(|| ErrorCode::InvalidParameter.message(format!("{k} must be a number, 0 or more"))),
        }
    };
    let (since, until) = (num("since")?, num("until")?);
    let command = match p.get("command") {
        None | Some(Value::Null) => None,
        Some(v) => {
            Some(v.as_str().ok_or_else(|| ErrorCode::InvalidParameter.message("command must be a command id, or the start of one"))?.trim())
                .filter(|c| !c.is_empty())
        }
    };
    let failed = match p.get("failed") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_bool().ok_or_else(|| ErrorCode::InvalidParameter.message("failed must be true or false"))?),
    };
    // At most a thousand (some 4 MB at the most), so one answer can't fill an assistant's
    // context or a script's memory; `count` still says how many match.
    let limit = match p.get("limit") {
        None | Some(Value::Null) => 100,
        Some(v) => match v.as_f64().filter(|n| n.is_finite() && *n >= 1.0 && n.fract() == 0.0) {
            Some(n) => n.min(1_000.0) as usize,
            None => return Err(ErrorCode::InvalidParameter.message("limit must be a whole number, 1 or more")),
        },
    };
    let keep = |e: &crate::project_log::LogEntry| {
        since.is_none_or(|t| e.at >= t)
            && until.is_none_or(|t| e.at <= t)
            && command.is_none_or(|c| e.command == c || (c.ends_with('.') && e.command.starts_with(c)))
            && failed.is_none_or(|f| e.ok != f)
    };
    let (shown, count, total) = s.log.select(keep, limit);
    Ok(json!({"entries": shown, "count": count, "total": total, "on": s.log.on()}))
}

/// `project.exportLog`: the log written out, as CSV (one row an entry, the parameters as a JSON
/// column) or JSON Lines (one entry a line).
fn export_log(s: &mut Session, p: &Value) -> CmdResult {
    let path = PathBuf::from(ps(p, "path").ok_or_else(|| super::required_parameter(p, "path", "path is required"))?);
    let kind = |f: &str| match f {
        "csv" => Some("csv"),
        "jsonl" | "ndjson" => Some("jsonl"),
        _ => None,
    };
    // The path's extension, when it has one, is the format's whatever `format` says: the log
    // never goes over a project, a JSON document or any other kind of file.
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    let by_ext = match ext.as_deref() {
        None => None,
        Some(e) => Some(kind(e).ok_or_else(|| {
            ErrorCode::InvalidParameter
                .message(format!("the log is written to a .csv or .jsonl file, not a .{e} one (JSON Lines isn't one JSON document)"))
        })?),
    };
    let asked = ps(p, "format").map(str::to_ascii_lowercase);
    let format = match (asked.as_deref(), by_ext) {
        (Some(f), by_ext) => {
            let f = kind(f).ok_or_else(|| ErrorCode::InvalidParameter.message("format is csv or jsonl"))?;
            if by_ext.is_some_and(|e| e != f) {
                return Err(ErrorCode::InvalidParameter
                    .message(format!("format {f} doesn't match the path's .{}", ext.as_deref().unwrap_or_default())));
            }
            f
        }
        (None, Some(e)) => e,
        (None, None) => return Err(ErrorCode::InvalidParameter.message("give a .csv or .jsonl path, or a format (csv or jsonl)")),
    };
    // Written entry by entry, so a long log isn't held as text first; a failure part way leaves
    // an existing file as it was.
    let n = s.log.len();
    // Entries dropped past the log's limits aren't in the file: said.
    let dropped = s.log.dropped_said().map(|d| format!("; not in it: {d}")).unwrap_or_default();
    let said = |path: &str| format!("Exported the session log ({n} entries) to {path}{dropped}");
    let answer = |path: &str| json!({"path": path, "entries": n, "format": format});
    if s.downloads_files() {
        return super::exports::download_command(s, "project.exportLog", p, |s, out| {
            let bytes = out.file(|w| s.log.write(w, format == "csv").map_err(|e| super::exports::io_error(&e, out.path)))?;
            let path = out.path;
            Ok(super::exports::Made { done: Some(said(path)), ..super::exports::Made::new(bytes, answer(path)) })
        });
    }
    rustgis_data::io::write_atomic_with(&path, |w| s.log.write(w, format == "csv"))
        .map_err(|e: std::io::Error| super::exports::io_error(&e, path.display()))?;
    let path = path.display().to_string();
    s.notify_written(said(&path));
    Ok(answer(&path))
}

/// `project.clearLog`: empties the log, which then holds this command's own entry, so a cleared
/// log says it was cleared.
fn clear_log(s: &mut Session, _: &Value) -> CmdResult {
    let n = s.log.clear();
    Ok(json!({"cleared": n}))
}

/// `project.logCommands`: turns the log on or off; off, nothing more goes in (what is there stays).
fn log_commands(s: &mut Session, p: &Value) -> CmdResult {
    let on = match p.get("on") {
        None | Some(Value::Null) => !s.log.on(),
        Some(v) => v.as_bool().ok_or_else(|| ErrorCode::InvalidParameter.message("on must be true or false"))?,
    };
    s.log.set_on(on);
    Ok(json!({"on": on}))
}

/// Replaces the project, clearing history and per-project state.
pub(crate) fn reset_to(s: &mut Session, p: Project) -> Result<(), String> {
    reset(s, p)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn install_replayed_project(s: &mut Session, p: Project) -> Result<(), String> {
    // The replay session already reported opening-time view notices.
    reset_with_reports(s, p, false, true)
}

/// One kind of loss on opening, gathered over the layers that said it.
struct ConversionLoss {
    layers: usize,
    first: String,
    /// The first layer's note, said as it is when no other note joins it.
    note: rustgis_data::loss::Note,
    /// The notes' total, or `None` once any count is unknown or the total too large to hold; for
    /// notes without a tally, unused.
    total: Option<u64>,
    /// Whether the first layer gave several notes of this kind (GDAL's integer overflows, one
    /// per value), so its note alone doesn't say its count.
    merged: bool,
    /// The code the group says: any of its notes' (a definite count is coded where an unknown
    /// one of the same kind isn't, and the group still holds that loss).
    loss: Option<rustgis_data::loss::LossCode>,
}

impl ConversionLoss {
    fn new(first: &str, note: rustgis_data::loss::Note, total: Option<u64>, merged: bool) -> Self {
        let loss = note.loss;
        Self { layers: 1, first: first.into(), note, total, merged, loss }
    }

    fn add(&mut self, amount: Option<u64>, loss: Option<rustgis_data::loss::LossCode>) {
        self.layers += 1;
        self.loss = self.loss.or(loss);
        self.total = self.total.zip(amount).and_then(|(total, amount)| total.checked_add(amount));
    }

    /// What is said: the first layer's note for one layer; for several, or for one whose notes of
    /// the kind were joined, the tally's words with the total, or, for notes that count nothing,
    /// the note they all said.
    fn notice(self) -> rustgis_data::loss::Note {
        let Self { layers, first, note, total, merged, loss } = self;
        if layers == 1 && !merged {
            return note.prefixed(&first);
        }
        let tally = note.tally.map(|tally| Box::new(rustgis_data::loss::Tally { count: total, ..*tally }));
        let text = tally.as_deref().map_or(note.text, rustgis_data::loss::Tally::text);
        let text = if layers == 1 { format!("{first}: {text}") } else { format!("{layers} layers: {text}; first: {first}") };
        rustgis_data::loss::Note { text, loss, tally }
    }
}

/// Waits for the saved conversions still opening off the frame (a date scan), where the session
/// waits in place ([`Session::in_place_wait`]), all of them sharing one deadline, then says what
/// they and the others opened lost ([`say_conversion_fallbacks`]): each one's note once it has
/// opened (#5113). One that failed is said with the other sources' failures as the command ends
/// (`Session::notice_landed_pixels`). For what opens a project's or a layer file's layers; the
/// pass after every command waits for nothing.
pub(crate) fn settle_saved_conversions(s: &mut Session) {
    #[cfg(not(target_arch = "wasm32"))]
    if s.in_place_wait {
        let deadline = web_time::Instant::now() + rustgis_data::raster::IN_PLACE_WAIT;
        for l in s.project.maps.iter_mut().flat_map(|m| &mut m.layers) {
            if let Some(source) = l.source.as_mut().filter(|source| source.saved_conversion_opening()) {
                // The source keeps its failure.
                let _ = source.wait_open_in_place(deadline.saturating_duration_since(web_time::Instant::now()));
            }
        }
    }
    say_conversion_fallbacks(s);
}

/// Says fresh opening losses once per kind, adding up their counts only when all are known, and
/// saved-conversion fallbacks once with the layer count and first failure. Notes are grouped by
/// what they count ([`rustgis_data::loss::Tally`]) and their code, never by their words; notes
/// that count nothing are grouped only with the same note. Ordinary source notes are not opening
/// conversion diagnostics.
pub(crate) fn say_conversion_fallbacks(s: &mut Session) {
    let mut fallback: Option<(usize, String, String)> = None;
    let mut said = Vec::new();
    for l in s.project.maps.iter_mut().flat_map(|m| &mut m.layers) {
        let Some(source) = l.source.as_mut() else { continue };
        if let Some(note) = source.take_conversion_fallback() {
            match &mut fallback {
                Some((count, _, _)) => *count += 1,
                None => fallback = Some((1, l.name.clone(), note)),
            }
        }
        let notes = source.take_conversion_notes();
        if !notes.is_empty() {
            said.push((l.name.clone(), notes));
        }
    }
    if let Some((count, name, note)) = fallback {
        let text = if count == 1 {
            format!("{name}: {note}")
        } else {
            format!("{count} layers could not re-read their originals and are showing saved conversions; first: {name}: {note}")
        };
        s.notify(text, false);
    }
    for note in conversion_notices(said) {
        s.say(note);
    }
}

/// The notices for each layer's opening notes: one per kind of loss, a layer counted once for
/// each.
pub(crate) fn conversion_notices(layers: Vec<(String, rustgis_data::loss::Notes)>) -> Vec<rustgis_data::loss::Note> {
    use rustgis_data::loss::{Counted, Finder};
    type Key = (Option<(Finder, Counted)>, Option<String>, Option<&'static str>);
    let mut losses = std::collections::BTreeMap::<Key, ConversionLoss>::new();
    for (name, notes) in layers {
        // A layer's notes of one kind are added up first, so the layer joins its kind once.
        let mut mine = std::collections::BTreeMap::<Key, (rustgis_data::loss::Note, Option<u64>, bool)>::new();
        for note in notes {
            // A tallied note by what it counts alone: a known count and an unknown one of the
            // same kind are one loss, its total unknown.
            let key: Key = match &note.tally {
                Some(t) => (Some((t.by, t.counted.clone())), None, None),
                None => (None, Some(note.text.clone()), note.loss.map(|c| c.spec().id)),
            };
            let amount = note.tally.as_ref().and_then(|t| t.count);
            match mine.get_mut(&key) {
                // The same words, said twice, are one note.
                Some(_) if key.1.is_some() => {}
                Some((first, total, merged)) => {
                    *total = total.zip(amount).and_then(|(total, amount)| total.checked_add(amount));
                    *merged = true;
                    first.loss = first.loss.or(note.loss);
                }
                None => {
                    mine.insert(key, (note, amount, false));
                }
            }
        }
        for (key, (note, amount, merged)) in mine {
            match losses.get_mut(&key) {
                Some(loss) => loss.add(amount, note.loss),
                None => {
                    losses.insert(key, ConversionLoss::new(&name, note, amount, merged));
                }
            }
        }
    }
    losses.into_values().map(ConversionLoss::notice).collect()
}

/// Why a block with `extent` can't be drawn on the DEM `dem` (its name, its box and its footprint,
/// as `cmd/view.rs` refuses it): no box fits the DEM and the block has none, or its box lies off the
/// DEM's footprint. None when it can be drawn.
pub(super) fn off_dem(extent: Option<[f64; 4]>, dem: Option<&(String, Option<[f64; 4]>, Option<[f64; 4]>)>) -> Option<String> {
    let (n, bbox, footprint) = dem?;
    match (*bbox, extent) {
        (None, None) => Some(format!("no box fits inside '{n}'s extent on the map: give the block an extent [xmin, ymin, xmax, ymax]")),
        (_, Some(e)) => {
            let d = (*footprint)?;
            rustgis_render::terrain::box_off_footprint(e, d).then(|| {
                format!(
                    "the block's box doesn't overlap '{n}', whose footprint spans [{:.0}, {:.0}, {:.0}, {:.0}] in Web Mercator metres",
                    d[0], d[1], d[2], d[3]
                )
            })
        }
        _ => None,
    }
}

/// What a block's walls layer (#1914), walls' top band (#2607) and water bed (#2434) can't be
/// drawn from in the project's maps `range` says: as a project opens ([`reset`]) and as maps are
/// imported (`map.import`), each kept by name so a layer of that name brings it back.
pub(crate) fn say_block_layers(s: &mut Session, range: std::ops::Range<usize>) {
    // A block whose walls layer (#1914) is missing, holds no polygons, is read a view at a time or
    // shares its name with another layer draws its walls in their own colour (`block::runs`, as
    // the terrain command refuses such a layer): said, and kept, so a polygon layer of that name
    // colours them again.
    let plain: Vec<String> = s
        .project
        .maps
        .get(range.clone())
        .unwrap_or_default()
        .iter()
        .filter_map(|m| {
            let l = m.view.terrain.as_ref()?.block.as_ref()?.walls_layer.as_ref()?;
            rustgis_render::terrain::walls_layer(m, l).is_none().then(|| format!("{} ('{l}')", m.name))
        })
        .collect();
    match plain.as_slice() {
        [] => {}
        [one] => s.notify(
            format!("{one}: the block diagram's walls layer is missing, isn't a polygon layer, holds its features only a view at a time, or shares its name with another layer, so its walls are one colour"),
            false,
        ),
        _ => s.notify(
            format!(
                "{} block diagrams have a walls layer that is missing, isn't a polygon layer, holds its features only a view at a time, or shares its name with another layer, so their walls are one colour: {}",
                plain.len(),
                plain.join(", ")
            ),
            false,
        ),
    }
    // So does a walls' top band (#2607) whose layer can't be read: no band, said, and kept.
    let bandless: Vec<String> = s
        .project
        .maps
        .get(range.clone())
        .unwrap_or_default()
        .iter()
        .filter_map(|m| {
            let l = &m.view.terrain.as_ref()?.block.as_ref()?.walls_top.as_ref()?.layer;
            rustgis_render::terrain::walls_layer(m, l).is_none().then(|| format!("{} ('{l}')", m.name))
        })
        .collect();
    match bandless.as_slice() {
        [] => {}
        [one] => s.notify(
            format!("{one}: the block diagram's walls' top layer is missing, isn't a polygon layer, holds its features only a view at a time, or shares its name with another layer, so its walls have no top band"),
            false,
        ),
        _ => s.notify(
            format!(
                "{} block diagrams have a walls' top layer that is missing, isn't a polygon layer, holds its features only a view at a time, or shares its name with another layer, so their walls have no top band: {}",
                bandless.len(),
                bandless.join(", ")
            ),
            false,
        ),
    }
    // A block's water bed (#2434) that is missing, isn't a raster layer or shares its name with
    // another layer gives no floor (`block::water_runs` reads it as the terrain command takes it):
    // said, and kept, so a raster layer of that name brings it back.
    let unread: Vec<String> = s
        .project
        .maps
        .get(range.clone())
        .unwrap_or_default()
        .iter()
        .filter_map(|m| {
            let bed = m.view.terrain.as_ref()?.block.as_ref()?.water.as_ref()?.bed.as_ref()?;
            let mut named = m.layers.iter().filter(|l| l.name.eq_ignore_ascii_case(bed));
            let read = named.next().filter(|l| l.raster.is_some()).is_some() && named.next().is_none();
            (!read).then(|| format!("{} ('{bed}')", m.name))
        })
        .collect();
    match unread.as_slice() {
        [] => {}
        [one] => s.notify(
            format!("{one}: the block's water bed is missing, isn't a raster layer, or shares its name with another layer, so its walls show the water down to its depth or field (none without either)"),
            false,
        ),
        _ => s.notify(
            format!(
                "{} block diagrams have a water bed that is missing, isn't a raster layer, or shares its name with another layer, so their walls show the water down to its depth or field (none without either): {}",
                unread.len(),
                unread.join(", ")
            ),
            false,
        ),
    }
}

/// Replaces project authority, clearing the exchange record, item trust and active connections.
fn reset(s: &mut Session, p: Project) -> Result<(), String> {
    reset_with_reports(s, p, true, true)
}

/// [`reset`] for Open Project, which leaves the open project's logins in place while it reads:
/// nothing was set aside, so a landing that fails has nothing to give back, and a password
/// typed meanwhile (the desktop reads on a thread) stays.
fn reset_opened(s: &mut Session, p: Project) -> Result<(), String> {
    reset_with_reports(s, p, true, false)
}

fn reset_with_reports(s: &mut Session, mut p: Project, report_views: bool, set_aside: bool) -> Result<(), String> {
    // A reader that set the open project's logins aside gives them back if the landing fails.
    let give_back = |s: &mut Session| {
        if set_aside {
            super::connections::restore_active(s);
        }
    };
    // Complete the new project's point cloud opens under the authority that started them.
    let warnings = match Session::wait_in_place_point_clouds(&mut p, s.in_place_wait) {
        Ok(warnings) => warnings,
        Err(error) => {
            give_back(s);
            return Err(error);
        }
    };
    #[cfg(not(target_arch = "wasm32"))]
    let (in_steps, mut unread_rasters) = {
        // Counted with the rasters the project's read couldn't read, for one notice (said below).
        let mut unread = std::mem::take(&mut p.unread_rasters);
        // A task's, a notebook's, a script's or a plugin's next step, or an agent's next call (the
        // Assistant's, an MCP client's), may read its rasters, and no frame lands them before it:
        // read here, waited for, as before #4383. Only the user's own open shows first.
        let in_steps = s.task_running || s.notebook_running || s.steps_running > 0 || !s.policy_user();
        if defer_point_clouds(s) && in_steps {
            let mut converted = false;
            for layer in p.maps.iter_mut().flat_map(|m| &mut m.layers) {
                if raster_needs_open(layer)
                    && let Some(rl) = layer.raster.as_mut()
                    && let Err(e) = rl.reload()
                {
                    log::warn!("{}: {e}", layer.name);
                    if !rl.reads_off_window() {
                        unread.add(1, &layer.name);
                    }
                }
                // Its GDAL layers and DuckDB tables whose conversion is gone or not kept are
                // converted in place too, as before #4605; a failure stays with the layer, which
                // the session says.
                if reconversion_needs_open(layer) {
                    converted = true;
                    // Inside the read's password scope, as when `repair` converted it: the
                    // outgoing project's saved logins aren't seen.
                    if let Err(e) = rustgis_data::source::duckdb::with_isolated_passwords(|| layer.open_saved_source(false)) {
                        log::warn!("{}: {e}", layer.name);
                    }
                }
            }
            // Converted where the project's read used to convert them, before its last look at
            // Cancel: one cancelled meanwhile cancels the open, which keeps the project open now.
            if converted && let Err(e) = rustgis_data::progress::check() {
                give_back(s);
                return Err(e.to_string());
            }
        }
        (in_steps, unread)
    };
    #[cfg(not(target_arch = "wasm32"))]
    let (deferred_point_clouds, deferred_databases, deferred_rasters, deferred_reconversions) = {
        let layers = || p.maps.iter().flat_map(|map| &map.layers);
        let defers = defer_point_clouds(s);
        let clouds = defers && layers().any(point_cloud_needs_open);
        let databases = defers && layers().any(database_needs_open);
        let rasters = defers && !in_steps && layers().any(raster_needs_open);
        let reconversions = defers && !in_steps && layers().any(reconversion_needs_open);
        if clouds || databases || rasters || reconversions {
            use rustgis_data::source::remote::{check_still, current_still};

            if let Err(error) = check_still(&current_still()) {
                give_back(s);
                return Err(error);
            }
            let still = s.replacement_still();
            (
                clouds.then(|| still.clone()),
                databases.then(|| still.clone()),
                rasters.then(|| still.clone()),
                reconversions.then_some(still),
            )
        } else {
            (None, None, None, None)
        }
    };
    let outgoing_opened = s.opened;
    let outgoing_open_reads = collect_abandoned_open_reads(s);
    s.exchange = None;
    super::connections::clear_active();
    s.database_logins.clear_activations();
    s.database_logins.clear_requests();
    // Kept until the command ends: a failure gives the project back with its history.
    s.put_aside();
    s.defer_abandoned_open_reads(outgoing_opened, outgoing_open_reads);
    s.project = p;
    // A project replaced inside a running transaction brings its own starting maps (e.g. a new
    // project's empty map), independent of the outgoing project's maps or coordinate system.
    if s.first_layer_maps.is_some() {
        s.first_layer_maps = Some(map_ids(&s.project));
    }
    // Its database layers open once its saved logins are in (`connections::resolve_project`).
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.deferred_databases = deferred_databases;
        s.opening_databases.clear();
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.recovery_file = None;
    }
    for warning in warnings {
        s.warn(warning);
    }
    // Reads begun for the previous project aren't joined by the new one's layers.
    #[cfg(not(target_arch = "wasm32"))]
    s.zarr_reads.forget_shared(None);
    say_project_read_notices(s);
    s.opened_package = None;
    s.opened = s.opened.wrapping_add(1);
    s.sync_policy_generation();
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(still) = deferred_point_clouds {
        rustgis_data::source::remote::with_captured_still(Some(still), || {
            let mut warnings = Vec::new();
            for layer in s.project.maps.iter_mut().flat_map(|m| &mut m.layers) {
                if point_cloud_needs_open(layer)
                    && let Err(error) = layer.open_saved_source(true)
                {
                    if let Some(source) = layer.source.as_mut() {
                        source.error = Some(error.clone());
                    }
                    warnings.push(format!("{}: {error}", layer.name));
                }
            }
            for warning in warnings {
                s.warn(warning);
            }
        });
    }
    // Its GDAL layers and DuckDB tables whose conversion is gone or not kept are converted again
    // off the frame, landing as the window draws with the status row's Cancel; their failures
    // and notes are said then (`Session::notice_landed_rasters`), as for a layer converted in
    // place (#4605, #5113).
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(still) = deferred_reconversions {
        rustgis_data::source::remote::with_captured_still(Some(still), || {
            for layer in s.project.maps.iter_mut().flat_map(|m| &mut m.layers) {
                if reconversion_needs_open(layer)
                    && let Some(source) = layer.source.as_mut()
                    && let Err(error) = source.reconvert_off_frame()
                {
                    log::warn!("{}: {error}", layer.name);
                    source.error.get_or_insert(error);
                }
            }
        });
    }
    // Its rasters start now under its own generation, so the window shows the project before they
    // are read and they land as it draws, with the status row's Cancel (#4383): files read whole,
    // rasters the project holds, large tiled GeoTIFFs read in place and terrain blocks' DEMs
    // (`defers_at_open`). A login-wrapped address was downloaded with the project, as before.
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(still) = deferred_rasters {
        rustgis_data::source::remote::with_captured_still(Some(still), || {
            for layer in s.project.maps.iter_mut().flat_map(|m| &mut m.layers) {
                if !raster_needs_open(layer) {
                    continue;
                }
                let Some(rl) = layer.raster.as_mut() else { continue };
                // The session log lists the files the open read; plain local files read whole off
                // the window get the mark until their read lands and adds them to the entry
                // ([`Session::apply_landed_open_inputs`]). Remote downloads and reads that don't
                // capture inputs keep no mark; a synchronous failure marks the file with why.
                match rl.begin_reload() {
                    Ok(()) => {
                        if rl.records_read_inputs()
                            && let Some(path) = &rl.path
                        {
                            rustgis_data::provenance::incomplete(std::path::Path::new(path), crate::project_log::OPEN_READ_MARK);
                        }
                    }
                    Err(e) => {
                        // A raster the project holds reads no file: none is marked.
                        if let Some(path) = rl.path.as_ref().filter(|_| rl.embedded.is_none())
                            && !rustgis_data::login_address::is_wrapper(path)
                            && !rustgis_data::s3_address::is_wrapper(path)
                            && !path.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("s3://"))
                        {
                            let why = crate::project_log::open_read_failed_mark(Session::redacted(&e).as_str());
                            rustgis_data::provenance::incomplete(std::path::Path::new(path), &why);
                        }
                        log::warn!("{}: {e}", layer.name);
                        if !rl.reads_off_window() {
                            unread_rasters.add(1, &layer.name);
                        }
                    }
                }
            }
        });
    }
    // A saved block whose DEM is read after the project shows is checked against it when it
    // lands, as the open checks it against one read with the project: dropped then, if it must
    // be, as part of the open (`terrain_blocks::landed`).
    super::terrain_blocks::opened_with_dems_unread(s);
    // What it started reading after it showed lands in its log entry, which its command writes.
    s.note_open_reads();
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(notice) = unread_rasters.raster_read_warning() {
        s.say_read(notice);
    }
    s.active_layer = s.map().layers.first().map(|l| l.id);
    s.table_layer = None;
    s.table_standalone = None;
    // The layout open when it was saved; one the file doesn't have is the map view (#3446).
    s.active_layout = s.project.saved_open_layout();
    s.active_report = None;
    s.active_presentation = None;
    s.active_notebook = None;
    s.tool = Tool::Explore;
    s.clear_history();
    // Drop any cached network graph whose owning layer left with the replaced project or its undo history.
    rustgis_analysis::network::purge_dead_cache();
    s.file_identity = s.state();
    s.history_from_file = s.project.gp_history.len();
    // Zarr layers that follow the time slider read the step it is at.
    super::zarr::follow_time(s);
    // The sources that read an S3 bucket through a saved connection wait for it (or its choice):
    // nothing of the new project is fetched before.
    s.s3_pending.clear();
    crate::s3_connections::resolve_project_s3(s);
    // Its rasters read in place, begun together as it was read: waited for where the session
    // waits (the command line, Python), landing as the map draws on the desktop.
    s.wait_in_place_raster_reads();
    say_opened_raster_losses(s);
    repair_and_report_opened_views(s, report_views);
    say_opened_source_notes(s);
    Ok(())
}

/// Collects the pending or already-landed open reads of the project about to be replaced: those
/// that landed carry their observed inputs, and those still being read carry why they never
/// landed. Applied immediately unless the replacement can still be rolled back ([`Session::put_aside`]).
fn collect_abandoned_open_reads(s: &mut Session) -> Vec<crate::project_log::LandedOpenInput> {
    let opened = s.opened;
    let mut gone = Vec::new();
    for rl in s.project.maps.iter_mut().flat_map(|m| m.layers.iter_mut()).filter_map(|l| l.raster.as_mut()) {
        let Some(path) = rl.path.clone() else { continue };
        if let Some((read_id, landed)) = rl.take_landed_inputs() {
            gone.push(crate::project_log::LandedOpenInput::new(opened, read_id, path, landed));
        } else if let Some(read_id) = rl.abandon_read_inputs() {
            gone.push(crate::project_log::LandedOpenInput::new(
                opened,
                read_id,
                path,
                Err(crate::project_log::OPEN_READ_REPLACED.to_string()),
            ));
        }
    }
    gone
}

fn say_opened_raster_losses(s: &mut Session) {
    // What reading a raster left out (a colour table, names, a sidecar's scale) is said again as
    // the project opens, as when it was added. One still read in the background isn't here yet.
    let mut lost: Vec<(String, rustgis_data::loss::Note)> = Vec::new();
    for l in s.project.maps.iter_mut().flat_map(|m| &mut m.layers) {
        if let Some(rl) = &mut l.raster {
            lost.extend(rl.lost_unsaid().into_iter().map(|what| (l.name.clone(), what)));
        }
    }
    super::raster::say_losses(s, lost);
}

/// Drains each layer's queued read notes (including saved-source opening notes) as the project
/// opens. Pending local opens in headless sessions have already landed in
/// `wait_in_place_point_clouds` and `settle_saved_conversions`; a source still opening off the
/// window is said by [`Session::notice_landed_rasters`] when it lands.
fn say_opened_source_notes(s: &mut Session) {
    let notes: Vec<_> = s
        .project
        .maps
        .iter_mut()
        .flat_map(|map| &mut map.layers)
        .flat_map(|layer| {
            let name = layer.name.clone();
            layer
                .source
                .as_mut()
                .map(|source| source.take_read_notes())
                .unwrap_or_default()
                .into_iter()
                .map(move |note| note.prefixed(&name))
        })
        .collect();
    for note in notes {
        s.say(note);
    }
}

fn repair_and_report_opened_views(s: &mut Session, report_views: bool) {
    settle_saved_conversions(s);
    clamp_opened_terrain_exaggeration(s, 0..s.project.maps.len());
    drop_invalid_terrain_blocks(s);
    if report_views {
        say_terrain_blocks(s);
    }
    repair_terrain_water(s);
    if report_views {
        say_shared_dem_names(s);
    }
}

fn say_project_read_notices(s: &mut Session) {
    for notice in s.project.take_read_notices(&crate::project::ALL_PARTS) {
        s.say_read(notice);
    }
    s.say_unread_styles();
}

/// A terrain saved with an exaggeration outside what it takes (a hand edit, a script) in the
/// project's maps `range` is drawn at the nearest limit, and the map holds what is drawn, so the
/// exports agree with the picture (#4561): as a project opens ([`reset`]) and as maps are imported
/// (`map.import`). Said as `map.terrain` says it, but as a loss (`changed.repaired`: the file's value is replaced, which `--strict`, Python and MCP see), and once, counted, for several maps. The field
/// bring-back reads a package's layers only, not its map's terrain.
pub(crate) fn clamp_opened_terrain_exaggeration(s: &mut Session, range: std::ops::Range<usize>) {
    use rustgis_data::loss::LossCode;
    use rustgis_map::view::{MAX_EXAGGERATION, drawn_exaggeration};
    let mut clamped: Vec<(String, f64, f64)> = Vec::new();
    for m in s.project.maps.get_mut(range).unwrap_or_default() {
        let Some(t) = m.view.terrain.as_mut() else { continue };
        let drawn = drawn_exaggeration(t.exaggeration);
        if t.exaggeration.is_finite() && t.exaggeration != drawn {
            clamped.push((m.name.clone(), t.exaggeration, drawn));
        }
        // A value that is no number is set to 1, as the terrain draws it, without a word: the
        // project text can't hold one (serde_json refuses 1e400), so no file reaches this.
        t.exaggeration = drawn;
    }
    match clamped.as_slice() {
        [] => {}
        [(_, asked, drawn)] => s.notify_loss(LossCode::ChangedRepaired, super::view::exaggeration_clamped(*asked, *drawn)),
        _ => {
            let maps = NoticeText::list_capped(clamped.iter().map(|(map, asked, _)| format!("{map} ({asked})").into()).collect());
            s.notify_loss(
                LossCode::ChangedRepaired,
                NoticeText::format(
                    "Terrain: {count} maps have an exaggeration outside 0 to {max}, so each is drawn at the nearest limit: {maps}",
                    [("count", clamped.len().to_string().into()), ("max", MAX_EXAGGERATION.to_string().into()), ("maps", maps)],
                ),
            );
        }
    }
}

fn drop_invalid_terrain_blocks(s: &mut Session) {
    // A block diagram the terrain command would refuse (a box turned inside out, say) is dropped
    // as the project opens, and said: the terrain then draws the whole map.
    let mut dropped: Vec<(String, String)> = Vec::new();
    for m in s.project.maps.iter_mut() {
        let Some(t) = m.view.terrain.as_ref() else { continue };
        // Over elevation tiles there is no layer's extent to cut the block to, so it needs a box.
        let over_tiles = matches!(t.source, rustgis_map::view::TerrainSource::Tiles { .. });
        // The DEM's boxes, when its data is loaded (as the terrain command reads them).
        let dem = match &t.source {
            rustgis_map::view::TerrainSource::Layer(n) => m
                .layer_by_name(n)
                .and_then(|l| l.raster.as_ref())
                .and_then(|r| r.preview_ok("checking terrain bounds from the held grid").cloned())
                .map(|r| (n.clone(), rustgis_render::terrain::raster_box(&r), rustgis_render::terrain::raster_footprint(&r))),
            _ => None,
        };
        let Some(e) = t.block.as_ref().and_then(|b| {
            b.check().err().or_else(|| {
                (over_tiles && !b.own_box())
                    .then(|| "over elevation tiles a block needs an extent box [xmin, ymin, xmax, ymax]".to_string())
                    // A block cut to polygons off its DEM is kept, for when they change: the
                    // landing check after the project opens says it (`terrain_blocks`).
                    .or_else(|| {
                        let polygons = matches!(b.shape, rustgis_map::view::BlockShape::Polygon { .. });
                        (!polygons).then(|| off_dem(super::terrain_blocks::own_box(m, b), dem.as_ref())).flatten()
                    })
            })
        }) else {
            continue;
        };
        if let Some(t) = m.view.terrain.as_mut() {
            t.block = None;
        }
        dropped.push((m.name.clone(), e));
    }
    match dropped.as_slice() {
        [] => {}
        [(map, e)] => s.notify(format!("{map}: a block diagram on its terrain was dropped ({e}); the terrain draws the whole map"), false),
        _ => {
            let maps: Vec<String> = dropped.iter().map(|(map, e)| format!("{map} ({e})")).collect();
            s.notify(
                format!(
                    "{} maps have a block diagram on their terrain that was dropped: {}; their terrains draw the whole map",
                    dropped.len(),
                    maps.join(", ")
                ),
                false,
            );
        }
    }
}

fn say_terrain_blocks(s: &mut Session) {
    // A block cut to polygons (#2318) whose layer is missing or picks no polygon with an area
    // isn't drawn: said, and kept, so a polygon layer of that name, or an edit, brings it back.
    // One whose outline was simplified to stay under 65 535 sides is said as `map.terrain` says
    // it. Each outline is read once.
    let (mut uncut, mut simplified) = (Vec::new(), Vec::new());
    for m in &s.project.maps {
        let Some(rustgis_map::view::BlockShape::Polygon { layer, filter }) =
            m.view.terrain.as_ref().and_then(|t| t.block.as_ref()).map(|b| &b.shape)
        else {
            continue;
        };
        let Some(o) = rustgis_render::terrain::Outline::of(m, layer, filter.as_deref()) else {
            uncut.push(format!("{} ('{layer}')", m.name));
            continue;
        };
        simplified.extend(super::view::outline_simplified(layer, &o, "block").map(|said| format!("{}: {said}", m.name)));
    }
    match simplified.as_slice() {
        [] => {}
        [one] => s.notify(one.clone(), false),
        _ => s.notify(
            format!("{} block diagrams cut to polygons have simplified outlines: {}", simplified.len(), simplified.join("; ")),
            false,
        ),
    }
    if !uncut.is_empty() {
        s.notify(
            format!(
                "{} block diagram{} cut to a layer that is missing, isn't a polygon layer, holds its features only a view at a time, shares its name with another layer or picks no polygon with an area, so no block is drawn: {}",
                uncut.len(),
                if uncut.len() == 1 { "" } else { "s" },
                uncut.join(", ")
            ),
            false,
        );
        super::terrain_blocks::told_uncut(s);
    }
    say_block_layers(s, 0..s.project.maps.len());
    super::raster::say_relief_out_of_range(s, 0..s.project.maps.len(), |_| true);
}

fn repair_terrain_water(s: &mut Session) {
    // Water on a layer read a view at a time (#2305), which `map.terrain` refuses, would come
    // from the rows the view holds (the map draws none from it): dropped and said, as the project
    // opens.
    let mut streamed_water: Vec<(String, String)> = Vec::new();
    for m in s.project.maps.iter_mut() {
        let Some(name) = m.view.terrain.as_ref().and_then(|t| t.water.as_ref()).map(|w| w.layer.clone()) else { continue };
        if m.layer_by_name(&name).is_some_and(|l| l.is_streamed()) {
            if let Some(t) = m.view.terrain.as_mut() {
                t.water = None;
            }
            streamed_water.push((m.name.clone(), name));
        }
    }
    match streamed_water.as_slice() {
        [] => {}
        [(map, layer)] => s.notify(
            format!("{map}: the terrain's water layer '{layer}' is read a view at a time, so the water was dropped; load all its features and set the water again"),
            false,
        ),
        _ => {
            let maps: Vec<String> = streamed_water.iter().map(|(map, layer)| format!("{map} ('{layer}')")).collect();
            s.notify(
                format!(
                    "{} maps have a terrain water layer read a view at a time, so their water was dropped: {}; load all their features and set the water again",
                    streamed_water.len(),
                    maps.join(", ")
                ),
                false,
            );
        }
    }
    // The water's level field (#1915) and the block's water depth field (#2317) are numeric fields
    // of the water layer, as `map.terrain` checks them: one the layer lost, or holds as text, since
    // the project was saved (its data replaced outside RustGIS) is cleared and said, as
    // `edit.deleteField` does. A field matching but for case is kept; a water layer that isn't
    // there is left alone (the water keeps its name for a layer of that name).
    let (mut levels, mut depths) = (Vec::new(), Vec::new());
    for m in s.project.maps.iter_mut() {
        let Some(t) = m.view.terrain.as_ref() else { continue };
        let Some(w) = t.water.as_ref() else { continue };
        let Some(l) = m.layer_by_name(&w.layer) else { continue };
        let numeric = |f: &str| l.dataset.field_index(f).and_then(|i| l.dataset.fields.get(i)).is_some_and(|f| f.ty.is_numeric());
        let level = w.level.clone().filter(|f| !numeric(f));
        // The block's own depth, or its bed (#2434), takes the field's place; else no water.
        let depth = t
            .block
            .as_ref()
            .and_then(|b| b.water.as_ref())
            .and_then(|bw| bw.field.clone().filter(|f| !numeric(f)).map(|f| (f, bw.depth, bw.bed.clone())));
        let layer = l.name.clone();
        let Some(t) = m.view.terrain.as_mut() else { continue };
        if let Some(field) = level {
            if let Some(w) = t.water.as_mut() {
                w.level = None;
            }
            levels.push((m.name.clone(), field, layer.clone()));
        }
        if let Some((field, d, bed)) = depth {
            if let Some(b) = t.block.as_mut() {
                if d.is_some() || bed.is_some() {
                    if let Some(bw) = b.water.as_mut() {
                        bw.field = None;
                    }
                } else {
                    b.water = None;
                }
            }
            depths.push((m.name.clone(), field, layer, d, bed));
        }
    }
    let lit = |s: &String| -> NoticeText { s.clone().into() };
    match levels.as_slice() {
        [] => {}
        [(map, field, layer)] => s.notify_text(
            NoticeText::format(
                "{map}: the terrain's water level field '{field}' isn't a numeric field of '{layer}', so its lakes lie at their shores' lowest heights",
                [("map", lit(map)), ("field", lit(field)), ("layer", lit(layer))],
            ),
            false,
        ),
        _ => {
            let maps = NoticeText::list(levels.iter().map(|(map, field, layer)| {
                NoticeText::format("{map} ('{field}' of '{layer}')", [("map", lit(map)), ("field", lit(field)), ("layer", lit(layer))])
            }));
            s.notify_text(
                NoticeText::format(
                    "{count} maps have a terrain water level field that isn't a numeric field of their water layer, so their lakes lie at their shores' lowest heights: {maps}",
                    [("count", levels.len().to_string().into()), ("maps", maps)],
                ),
                false,
            );
        }
    }
    match depths.as_slice() {
        [] => {}
        [(map, field, layer, d, bed)] => {
            let (key, mut args) = match (d, bed) {
                (Some(d), Some(bed)) => (
                    "{map}: the block's water depth field '{field}' isn't a numeric field of '{layer}', so its walls show the bed '{bed}' where it has heights and the water {depth} m deep elsewhere",
                    vec![("bed", lit(bed)), ("depth", d.to_string().into())],
                ),
                (Some(d), None) => (
                    "{map}: the block's water depth field '{field}' isn't a numeric field of '{layer}', so its walls show all the water {depth} m deep",
                    vec![("depth", d.to_string().into())],
                ),
                (None, Some(bed)) => (
                    "{map}: the block's water depth field '{field}' isn't a numeric field of '{layer}', so its walls show water only where the bed '{bed}' has heights",
                    vec![("bed", lit(bed))],
                ),
                (None, None) => (
                    "{map}: the block's water depth field '{field}' isn't a numeric field of '{layer}', so its walls show no water",
                    vec![],
                ),
            };
            args.extend([("map", lit(map)), ("field", lit(field)), ("layer", lit(layer))]);
            s.notify_text(NoticeText::format(key, args), false);
        }
        _ => {
            let maps = NoticeText::list(depths.iter().map(|(map, field, layer, d, bed)| {
                let args = [("map", lit(map)), ("field", lit(field)), ("layer", lit(layer))];
                match (d, bed) {
                    (Some(d), Some(bed)) => NoticeText::format(
                        "{map} ('{field}' of '{layer}', its walls showing the bed '{bed}' where it has heights and the water {depth} m deep elsewhere)",
                        args.into_iter().chain([("bed", lit(bed)), ("depth", d.to_string().into())]),
                    ),
                    (Some(d), None) => NoticeText::format(
                        "{map} ('{field}' of '{layer}', its walls showing all the water {depth} m deep)",
                        args.into_iter().chain([("depth", d.to_string().into())]),
                    ),
                    (None, Some(bed)) => NoticeText::format(
                        "{map} ('{field}' of '{layer}', its walls showing water only where the bed '{bed}' has heights)",
                        args.into_iter().chain([("bed", lit(bed))]),
                    ),
                    (None, None) => NoticeText::format("{map} ('{field}' of '{layer}', its walls showing no water)", args),
                }
            }));
            s.notify_text(
                NoticeText::format(
                    "{count} maps have a block water depth field that isn't a numeric field of their water layer: {maps}",
                    [("count", depths.len().to_string().into()), ("maps", maps)],
                ),
                false,
            );
        }
    }
}

fn say_shared_dem_names(s: &mut Session) {
    // A terrain saved on a DEM name two layers share draws the first of them: said, as the
    // project opens (its layers keep their names).
    let shared: Vec<(String, String)> = s
        .project
        .maps
        .iter()
        .filter_map(|m| match &m.view.terrain {
            Some(rustgis_map::view::Terrain { source: rustgis_map::view::TerrainSource::Layer(n), .. })
                if m.layers.iter().filter(|l| l.name.eq_ignore_ascii_case(n)).count() > 1 =>
            {
                Some((m.name.clone(), n.clone()))
            }
            _ => None,
        })
        .collect();
    // One notice, with a count when several maps are so.
    match shared.as_slice() {
        [] => {}
        [(map, dem)] => s.notify(
            format!("{map}: its terrain's DEM name '{dem}' is shared by two layers, so the first of them gives the heights; rename one and turn Terrain on again"),
            false,
        ),
        _ => {
            let maps: Vec<String> = shared.iter().map(|(map, dem)| format!("{map} ('{dem}')")).collect();
            s.notify(
                format!(
                    "{} maps have a terrain whose DEM name is shared by two layers, so the first of them gives the heights: {}; rename one and turn Terrain on again",
                    shared.len(),
                    maps.join(", ")
                ),
                false,
            );
        }
    }
}

/// Window sessions start saved local point cloud opens under the replacement generation.
pub(crate) fn defer_point_clouds(s: &Session) -> bool {
    cfg!(not(target_arch = "wasm32")) && !s.in_place_wait
}

#[cfg(not(target_arch = "wasm32"))]
fn point_cloud_needs_open(layer: &rustgis_map::Layer) -> bool {
    layer.source.as_ref().is_some_and(|src| {
        src.reopens_point_cloud()
            && !src.is_open()
            && !src.is_pending()
            && src.error.is_none()
            && !src.path.as_deref().is_some_and(crate::s3_connections::is_s3_backed)
    })
}

/// A saved GDAL layer or DuckDB table whose conversion is gone or not kept, which a window
/// converts again off the frame
/// ([`rustgis_map::source::SourceLayer::reconvert_off_frame`]).
#[cfg(not(target_arch = "wasm32"))]
fn reconversion_needs_open(layer: &rustgis_map::Layer) -> bool {
    layer
        .source
        .as_ref()
        .is_some_and(|src| src.reconverts_at_open() && !src.path.as_deref().is_some_and(crate::s3_connections::is_s3_backed))
}

/// A saved raster a window reads off the frame once its project is in: one repair left unread
/// ([`crate::project::raster_needs_read`]) and not failed already (its folder unknown).
#[cfg(not(target_arch = "wasm32"))]
fn raster_needs_open(layer: &rustgis_map::Layer) -> bool {
    layer.raster.as_ref().is_some_and(|rl| crate::project::raster_needs_read(rl) && rl.error.is_none())
}

/// A saved database layer a window opens off the frame ([`rustgis_map::source::open_databases`]).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn database_needs_open(layer: &rustgis_map::Layer) -> bool {
    layer
        .source
        .as_ref()
        .is_some_and(|src| crate::connections::defers_database(src) && !src.is_open() && !src.is_pending() && src.error.is_none())
}

fn new(s: &mut Session, p: &Value) -> CmdResult {
    let mut project = Project::new(super::ps(p, "name").unwrap_or("Untitled"));
    if let Some(basemap) = s.new_map_basemap {
        super::navigate::set_new_look(project.map_mut(), basemap, s.new_map_paper);
    }
    let shown = super::navigate::set_new_view(project.map_mut(), &s.new_map_view, s.view_size);
    reset(s, project)?;
    if !shown {
        s.notify(super::navigate::NEW_VIEW_BEYOND, false);
    }
    s.path = None;
    Ok(Value::Null)
}

fn sample(s: &mut Session, _: &Value) -> CmdResult {
    reset(s, crate::sample::world_project())?;
    s.active_layer = s.map().layer_by_name("Countries").map(|l| l.id);
    s.path = None;
    Ok(Value::Null)
}

/// Largest project package opened (1 GiB).
const MAX_PACKAGE: u64 = 1 << 30;

/// Where a project file opens from, and what kind it is: a field package or a package (both
/// opened unsaved, from where they are), else a project file (from its full path).
struct OpenPlace {
    is_field: bool,
    is_package: bool,
    origin: PathBuf,
}

impl OpenPlace {
    fn of(path: &std::path::Path) -> Result<Self, String> {
        // An Esri package isn't a project RustGIS opens: said by name, with how to get at its data
        // (#4159): on the desktop, Add Data opens it.
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(what) =
            path.extension().and_then(|e| e.to_str()).and_then(|e| rustgis_data::formats::esri_package(&e.to_ascii_lowercase()))
        {
            return Err(rustgis_data::error::ErrorCode::UnsupportedPackage.message(format!(
                "{}: {what}: it isn't a RustGIS project; add it with Add Data (layer.addData), which unpacks it and adds the data it holds",
                path.display()
            )));
        }
        if let Some(refused) = rustgis_data::formats::package_refusal(path) {
            return Err(rustgis_data::error::ErrorCode::UnsupportedPackage.message(format!("{}: {refused}", path.display())));
        }
        // A field package opens as a package does, from where it is unpacked.
        let is_field = super::field::is_field_package(&path.to_string_lossy());
        let is_package = is_field || path.extension().is_some_and(|e| e.eq_ignore_ascii_case("rgispkg"));
        let origin = if is_package { path.canonicalize() } else { std::path::absolute(path) }
            .map_err(|error| rustgis_data::DataError::from(error).with_context(path.display()))?;
        Ok(Self { is_field, is_package, origin })
    }
}

/// A project as its file was read: the project, what it names held to where it came from, what
/// unpacking a field package said, and the file's stamp for recovery (when it was taken).
struct Opened {
    project: Project,
    named: crate::received::Named,
    notes: Vec<String>,
    #[cfg(not(target_arch = "wasm32"))]
    stamp: Option<rustgis_data::provenance::FileStamp>,
}

/// What reading a project file needs of the session, taken as the open is asked, so the read can
/// run on a thread of its own ([`open_ahead`]) or here.
struct OpenRead {
    path: PathBuf,
    is_field: bool,
    is_package: bool,
    reach: crate::render::rustgis_tiles::address::Reach,
    defer_point_clouds: bool,
    /// Hashing the file as it is read, for the desktop's recovery of the user's own project.
    #[cfg(not(target_arch = "wasm32"))]
    observed: bool,
}

impl OpenRead {
    fn new(s: &Session, p: &Value, path: PathBuf, place: &OpenPlace) -> Self {
        Self {
            #[cfg(not(target_arch = "wasm32"))]
            observed: s.capture_recovery_file && s.policy_user() && crate::project::is_project_file(&path.to_string_lossy()),
            is_field: place.is_field,
            is_package: place.is_package,
            // What it names is held within this as it is read, before anything it names is read.
            reach: s.file_reach(p),
            defer_point_clouds: defer_point_clouds(s),
            path,
        }
    }

    /// Reads and parses the file: the long part of an open, which needs no session.
    fn read(self) -> Result<Opened, String> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            rustgis_data::source::duckdb::with_isolated_passwords(|| self.read_file())
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.read_file()
        }
    }

    fn read_file(self) -> Result<Opened, String> {
        let Self {
            path,
            is_field,
            is_package,
            reach,
            defer_point_clouds,
            #[cfg(not(target_arch = "wasm32"))]
            observed,
        } = self;
        let opened = |(project, named), notes| Opened {
            project,
            named,
            notes,
            #[cfg(not(target_arch = "wasm32"))]
            stamp: None,
        };
        if is_field {
            let bytes = crate::project::read_file(&path, MAX_PACKAGE)?;
            let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let (dir, text, notes) = super::field::unpack(&bytes, &stem)?;
            return Ok(opened(super::field::project_in_within(&text, &dir, reach, defer_point_clouds)?, notes));
        }
        if is_package {
            let bytes = crate::project::read_file(&path, MAX_PACKAGE)?;
            return Ok(opened(
                Project::from_import_json_within(&super::items::package_text(&bytes)?, None, reach, defer_point_clouds)?,
                Vec::new(),
            ));
        }
        #[cfg(not(target_arch = "wasm32"))]
        if observed {
            let (project, named, stamp) = Project::load_observed(&path, Some(reach), defer_point_clouds)?;
            return Ok(Opened { project, named, notes: Vec::new(), stamp });
        }
        Ok(opened(Project::load_within(&path, Some(reach), defer_point_clouds)?, Vec::new()))
    }
}

/// The key `project.open` takes its read by: the file as asked for.
fn open_key(path: &std::path::Path) -> String {
    format!("project.open {}", path.display())
}

/// `project.open`'s read, made on a thread of its own in the desktop app: the file read and
/// parsed, as [`open`] would read it here. A path [`open`] refuses, or no regular file, is refused
/// here, before the desktop's queue cancels an open under way for it.
fn open_ahead(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    // Refused here, before the queue cancels an open under way for it: a path it would refuse
    // as it lands, or no file it can read.
    let path = super::ps(p, "path")
        .map(PathBuf::from)
        .ok_or_else(|| rustgis_data::error::ErrorCode::MissingParameter.message("path is required"))?;
    let place = OpenPlace::of(&path)?;
    // A regular file, by its metadata, before it is opened: opening a named pipe would wait for a
    // writer on the window's thread. Then opened, so one it can't read is refused before it replaces
    // an open asked for earlier. Opening a regular file on a local disk doesn't wait; on a network
    // mount that doesn't answer it can, as asking for its metadata already can.
    if !std::fs::metadata(&path).map_err(|e| rustgis_data::DataError::from(e).with_context(path.display()))?.is_file() {
        return Err(format!("{}: not a file", path.display()));
    }
    std::fs::File::open(&path).map_err(|e| rustgis_data::DataError::from(e).with_context(path.display()))?;
    let key = open_key(&path);
    let read = OpenRead::new(s, p, path, &place);
    Ok(Some(super::reads::ahead("Open Project", key, move || read.read())).into())
}

/// `project.open`: a project file, or a package (`.rgispkg`, or a field package, `.rgisfield`)
/// opened unsaved; either must be a regular file within its limit.
///
/// The desktop app reads and parses the file on a thread of its own, with progress and Cancel
/// ([`open_ahead`]), and the command takes what it read. Run on the session it reads here: by a
/// script or model, the Assistant and MCP, plugins, the command line and Python. Those run their
/// commands on the session, one after another, so the next one sees the project opened. The copy
/// a script or model runs ahead on ([`super::workflows::ahead_on_copy`]) records what its tools
/// read and made for the session to take; an open is no tool's result but replaces the session
/// itself, so it can't be taken that way. Either way the project is put in place here: its repairs,
/// notices and logins as before.
///
/// A package is one read, and a field package's unpacking one write of each file it holds (its
/// tile archives, up to its limit), with no Cancel between them.
fn open(s: &mut Session, p: &Value) -> CmdResult {
    let path =
        PathBuf::from(super::ps(p, "path").ok_or_else(|| rustgis_data::error::ErrorCode::MissingParameter.message("path is required"))?);
    let place = OpenPlace::of(&path)?;
    let read = match super::reads::take::<Result<Opened, String>>(s, &open_key(&path)) {
        Some(read) => read,
        None => OpenRead::new(s, p, path.clone(), &place).read(),
    };
    let Opened {
        project: proj,
        named,
        notes,
        #[cfg(not(target_arch = "wasm32"))]
        stamp,
    } = read?;
    let OpenPlace { is_field, is_package, origin } = place;
    reset_opened(s, proj)?;
    // The rows a package from home gave are kept on this device. The app keeps them on a thread of
    // its own (it runs `offline.keepRows` next); a script or the command line keeps them here.
    #[cfg(not(target_arch = "wasm32"))]
    let window = s.statistics_window_thread == Some(std::thread::current().id());
    #[cfg(target_arch = "wasm32")]
    let window = true;
    if s.project.given.is_some()
        && !window
        && let Err(e) = super::field_changes::keep_rows(s, &Value::Null)
    {
        s.warn(e);
    }
    let legacy_field = is_package && legacy_field_package(&s.project);
    unlink_partial_copies(s, is_field || legacy_field);
    // A package opens as a new, unsaved project (saving writes a plain project file).
    if !is_package {
        name_from_file(s, &path);
    }
    if is_package {
        s.opened_package = Some(origin);
        s.path = None;
    } else {
        #[cfg(not(target_arch = "wasm32"))]
        s.remember_recovery_file(&origin, stamp);
        s.path = Some(origin);
    }
    s.notify(format!("Opened {}", s.project.name), false);
    named.say(s, &format!("the project '{}'", s.project.name));
    for note in notes {
        s.warn(note);
    }
    super::connections::resolve_project(s);
    super::connections::note_waiting(s);
    Ok(Value::Null)
}

/// Before `field_origin`, the field writer named the project after the area and put only
/// its `<area> (offline)` map in it, without any saved offline areas. Use that signature
/// for packages even when the extension or the archive's README is unavailable.
fn legacy_field_package(project: &Project) -> bool {
    project.field_origin.is_none()
        && project.offline_areas.is_empty()
        && matches!(project.maps.as_slice(), [map] if map.name.strip_suffix(super::field::OFFLINE) == Some(project.name.as_str()))
}

/// Unlinks the maps of the project just opened that hold only some of a table's rows from the
/// GeoPackage or PostGIS tables they were loaded from, as offline copies made now are, and says so:
/// every map of a field project (`field`, opened from a field package, or one with a field
/// origin), else a home project's offline maps. Saved before offline copies
/// were unlinked, they would delete from the table every row they lack.
fn unlink_partial_copies(s: &mut Session, field: bool) {
    if field || s.project.field_origin.is_some() {
        let unbound = s.project.maps.iter_mut().map(super::workspace::unbind_map_table_edits).sum();
        super::workspace::note_unbound(s, unbound, "this field project");
    } else {
        let unbound = super::workspace::unbind_offline_maps(&mut s.project);
        super::workspace::note_unbound(s, unbound, "this project's offline maps");
    }
}

/// Opens project JSON, including a browser package's extracted project. Package imports skip
/// saved secret restoration and protect legacy field copies without needing their archive.
fn open_text(s: &mut Session, p: &Value) -> CmdResult {
    let text = super::ps(p, "text").ok_or("text is required")?;
    let package = super::b(p, "package").unwrap_or(false);
    super::connections::clear_active();
    // What it names is held within this as it is read, before anything it names is read.
    let reach = s.file_reach(p);
    let defer_point_clouds = defer_point_clouds(s);
    let proj = if package || !s.policy_user() {
        Project::from_import_json_within(text, None, reach, defer_point_clouds)
    } else {
        Project::from_json_within(text, reach, defer_point_clouds)
    };
    let (proj, named) = match proj {
        Ok(proj) => proj,
        Err(error) => {
            super::connections::restore_active(s);
            return Err(error);
        }
    };
    reset(s, proj)?;
    let legacy_field = package && legacy_field_package(&s.project);
    unlink_partial_copies(s, legacy_field);
    // The browser opens files by name and contents: the name still names the project.
    if let Some(file) = super::ps(p, "fileName") {
        name_from_file(s, std::path::Path::new(file));
    }
    s.path = None;
    s.notify(format!("Opened {}", s.project.name), false);
    named.say(s, &format!("the project '{}'", s.project.name));
    super::connections::resolve_project(s);
    super::connections::note_waiting(s);
    Ok(Value::Null)
}

/// Loads the private recovery base in an isolated session. Installation and connection
/// activation belong to the live session, after the desktop accepts the replay result.
#[cfg(not(target_arch = "wasm32"))]
pub fn recovery_base(text: &str, package: bool) -> Result<Session, String> {
    recovery_base_in(text, package, None)
}

/// Parses the verified file buffer with the same recovery restrictions, resolving relative
/// paths from the original project folder.
#[cfg(not(target_arch = "wasm32"))]
pub fn recovery_base_in(text: &str, package: bool, dir: Option<&std::path::Path>) -> Result<Session, String> {
    let (project, named) = Project::from_import_json_within(text, dir, crate::render::rustgis_tiles::address::Reach::Local, false)?;
    let mut s = Session::new(project);
    s.log.set_on(false);
    // Match Open's persisted repairs before any command takes an Undo snapshot. Keep
    // live login activation and project replacement out of the isolated replay session.
    say_project_read_notices(&mut s);
    s.wait_in_place_raster_reads();
    say_opened_raster_losses(&mut s);
    repair_and_report_opened_views(&mut s, true);
    let legacy_field = package && legacy_field_package(&s.project);
    unlink_partial_copies(&mut s, legacy_field);
    let title = s.project.name.clone();
    named.say(&mut s, &format!("the project '{title}'"));
    Ok(s)
}

/// Save's work ([`save`], and Save As with `rename`): writes a copy of the project as it is now
/// to `path` (`.rgis` added when it has no extension), which becomes the project's file once
/// written. The state copied is the saved state undo can return to; a change made while it is
/// written stays unsaved. The desktop writes it on a thread of its own, with progress and
/// Cancel; elsewhere it is written in place. The copy shares the layers' rows with the project.
///
/// The path must name a project file (`.rgis`, or the legacy `.rgisx`, in any case), so a save
/// never goes over a data file, a package or any other kind of file, including when the
/// project was opened from a file with another extension.
fn write_work(s: &Session, p: &Value, rename: bool) -> Result<super::exports::Work, String> {
    let path = if rename {
        PathBuf::from(ps(p, "path").ok_or_else(|| rustgis_data::error::ErrorCode::MissingParameter.message("path is required"))?)
    } else {
        save_path(s, p)?
    };
    let path = project_path(path)?;
    let destination = std::path::absolute(&path).map_err(|error| super::exports::io_error(&error, path.display()))?;
    let construction_notes = s.construction_output_notes()?;
    let mut project = s.project.clone();
    // The file holds the name Save As gives the project; the project takes it once written.
    let named = path.file_stem().and_then(|x| x.to_str()).filter(|_| rename).map(str::to_string);
    if let Some(name) = &named {
        project.name.clone_from(name);
    }
    let was = s.project.name.clone();
    #[cfg(not(target_arch = "wasm32"))]
    let stamped = s.capture_recovery_file && s.policy_user();
    let snapshot = s.save_snapshot();
    // The edits the file holds: those made while it is written stay counted as unsaved.
    let counted = s.edit_counts.clone();
    Ok(Box::new(move || {
        // Written a megabyte at a time, counted and stopped by Cancel, whether or not recovery
        // keeps the file's stamp.
        #[cfg(not(target_arch = "wasm32"))]
        let (report, stamp) = {
            let (report, stamp) = project.save_stamped(&destination)?;
            (report, stamp.filter(|_| stamped))
        };
        #[cfg(target_arch = "wasm32")]
        let report = project.save(&destination)?;
        drop(project);
        let destination_text = destination.display().to_string();
        let shown = path.display().to_string();
        let answer = json!({"path": shown, "stripped": report.layer_addresses()});
        let then: super::exports::Then = Box::new(move |s: &mut Session, _: &mut Value| {
            // Another project opened while this one was written: the file is written, and the
            // project open now is neither saved nor given it.
            if let Some(name) = &named {
                s.name_saved_snapshot(&snapshot, &was, name);
            }
            if s.mark_snapshot_saved(snapshot) {
                if let Some(name) = named.filter(|_| s.project.name == was) {
                    s.project.name = name;
                }
                // Recovery replays from the file only at the state it holds: not once the
                // project changed while it was written.
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let held = !s.dirty();
                    s.remember_recovery_file(&destination, stamp.filter(|_| held));
                }
                for (layer, saved) in counted {
                    if let Some(now) = s.edit_counts.get_mut(&layer) {
                        now.added = now.added.saturating_sub(saved.added);
                        now.modified = now.modified.saturating_sub(saved.modified);
                        now.deleted = now.deleted.saturating_sub(saved.deleted);
                        if *now == super::design::EditCounts::default() {
                            s.edit_counts.remove(&layer);
                        }
                    }
                }
                s.path = Some(destination);
            }
            let written = s.notice_mark();
            s.notify_written(format!("Saved {shown}"));
            crate::durable::notify(s, &report);
            for note in construction_notes {
                s.say(note);
            }
            s.retain_written_notices(written);
            Ok(())
        });
        Ok(super::exports::Wrote {
            answer,
            notes: Default::default(),
            diagnostics: Vec::new(),
            refused_notes: Default::default(),
            written_path: Some(destination_text),
            download: None,
            then: Some(then),
            #[cfg(not(target_arch = "wasm32"))]
            owner: None,
            #[cfg(not(target_arch = "wasm32"))]
            crs_used: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            crs_converted: Vec::new(),
        })
    }))
}

/// [`write_work`] for Save.
pub(crate) fn save_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    write_work(s, p, false)
}

/// [`write_work`] for Save As.
pub(crate) fn save_as_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    write_work(s, p, true)
}

/// `path` as the project file a save writes (`.rgis` added when it has no extension), refused
/// when it names another kind of file.
pub fn project_path(path: PathBuf) -> Result<PathBuf, String> {
    let path = if path.extension().is_none() { path.with_extension(crate::project::EXTENSION) } else { path };
    if !crate::project::is_project_file(&path.to_string_lossy()) {
        let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        return Err(if ext == crate::project::PACKAGE_EXTENSION {
            "a project saves to a .rgis file; Package Project (project.package) writes a .rgispkg package".into()
        } else if ext.is_empty() || ext == crate::project::EXTENSION {
            // `foo.` and `a.rgis.` end in a bare dot; `atlas.rgis/` names a folder.
            "a project saves to a .rgis file".into()
        } else {
            format!("a project saves to a .rgis file, not a .{ext} one")
        });
    }
    Ok(path)
}

/// [`write`] where files are downloaded: the project downloads as the file `path` names, and with
/// `rename` (Save As) takes that file's name once the download is taken, unless it was renamed
/// meanwhile. It isn't marked saved, and no file becomes the project's: the browser doesn't say
/// whether it saved the download.
fn download(s: &mut Session, command: &str, path: PathBuf, rename: bool) -> CmdResult {
    let path = project_path(path)?.to_string_lossy().into_owned();
    super::exports::download_command(s, command, &json!({"path": path}), |s, out| {
        let file = out.path;
        let construction_notes = s.construction_output_notes()?;
        let old = s.project.name.clone();
        let stem = std::path::Path::new(file).file_stem().and_then(|x| x.to_str()).map(str::trim).filter(|x| !x.is_empty());
        let name = match stem {
            Some(stem) if rename => stem.chars().take(200).collect(),
            _ => old.clone(),
        };
        // The file holds the name Save As gives the project; the project takes it with the download.
        s.project.name.clone_from(&name);
        let saved = s.project.saved_with(None, |p| {
            let max = crate::project::max_bytes();
            let most = usize::try_from(max).unwrap_or(usize::MAX);
            let too_large = || crate::project::too_large_to_save(max);
            let text = out.file_up_to(most, too_large, |w| serde_json::to_writer(w, p).map_err(|e| e.to_string()))?;
            String::from_utf8(text).map_err(|e| e.to_string())
        });
        s.project.name.clone_from(&old);
        let (text, report) = saved?;
        if let Some(n) = stem.map(|stem| stem.chars().count()).filter(|n| rename && *n > 200) {
            s.notify(
                format!("Save Project As: the file's name is {n} characters, so the project's name is its first 200 characters"),
                false,
            );
        }
        crate::durable::notify(s, &report);
        for note in construction_notes {
            s.say(note);
        }
        let answer = json!({"path": file, "stripped": report.layer_addresses()});
        let done = format!("Download offered: {file}. The browser doesn't say whether it saved the file.");
        let taken: Box<dyn FnOnce(&mut Session) + Send> = Box::new(move |s: &mut Session| {
            if name != old && s.project.name == old {
                s.name_checkpoints(&old, &name);
                s.project.name = name;
                s.mark_unsaved();
            }
        });
        Ok(super::exports::Made { done: Some(done), taken: Some(taken), ..super::exports::Made::new(text.into_bytes(), answer) })
    })
}

/// Names the project after its file, as Save As does, so a renamed or copied file opens under
/// its own name. A file name over 200 characters is cut to 200, and that is said.
fn name_from_file(s: &mut Session, file: &std::path::Path) {
    if let Some(stem) = file.file_stem().and_then(|x| x.to_str()).map(str::trim).filter(|x| !x.is_empty()) {
        s.project.name = stem.chars().take(200).collect();
        let n = stem.chars().count();
        if n > 200 {
            s.notify(format!("Open Project: the file's name is {n} characters, so the project's name is its first 200 characters"), false);
        }
    }
}

/// Saves the project to the path given, else to its own file ([`write_work`]).
fn save(s: &mut Session, p: &Value) -> CmdResult {
    let path = save_path(s, p)?;
    if s.downloads_files() {
        return download(s, "project.save", path, false);
    }
    super::exports::write_here(s, p, "project.save")
}

/// Saves with the destination's name ([`write_work`]).
fn save_as(s: &mut Session, p: &Value) -> CmdResult {
    let path =
        PathBuf::from(super::ps(p, "path").ok_or_else(|| rustgis_data::error::ErrorCode::MissingParameter.message("path is required"))?);
    if s.downloads_files() {
        return download(s, "project.saveAs", path, true);
    }
    super::exports::write_here(s, p, "project.saveAs")
}

fn rename(s: &mut Session, p: &Value) -> CmdResult {
    let n = super::ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or("name is required")?;
    s.project.name = super::within("name", "a project's name", n, 200)?;
    Ok(Value::Null)
}

/// Sets the project's coordinate system and whether the first layer added gives it one. Maps
/// and layers already in the project keep their own systems: it is what new ones start in.
fn coordinate_system(s: &mut Session, p: &Value) -> CmdResult {
    let given = p.get("crs");
    let from_first = p.get("fromFirstLayer").filter(|v| !v.is_null());
    if given.is_none() && from_first.is_none() {
        return Err("give crs, fromFirstLayer or both".into());
    }
    let crs = match given {
        None => s.project.coordinate_system,
        Some(Value::Null) => None,
        Some(Value::String(t)) if t.trim().is_empty() => None,
        // What reading it assumed is said, as for any command's crs (a unitless LOCAL_CS read in
        // metres, #1971).
        Some(Value::String(t)) => Some(super::parse_crs(s, super::within("crs", "a coordinate system", t, 64 * 1024)?.as_str())?),
        Some(_) => {
            return Err(
                rustgis_data::error::ErrorCode::InvalidParameter.message("crs is a coordinate system's code, WKT or PROJ string, or null")
            );
        }
    };
    let from_first = match from_first {
        None => s.project.crs_from_first_layer,
        Some(v) => v.as_bool().ok_or("fromFirstLayer is true or false")?,
    };
    s.project.coordinate_system = crs;
    s.project.crs_from_first_layer = from_first;
    // A system chosen, or the option off: rasters waiting for their pixels were added before it,
    // and give none later (cleared again, or the option on again).
    if crs.is_some() || !from_first {
        s.project.first_layer.settle();
    }
    Ok(project_crs_json(&s.project))
}

/// Text `crs` reads back as the same system: an EPSG or ESRI code, else a custom system's WKT when
/// it was given one (its PROJ definition alone can leave out what places points, such as angles in
/// grads), else its PROJ definition.
pub fn crs_text(crs: rustgis_data::raster::Crs) -> String {
    let label = crs.label();
    if label.starts_with("ESRI:") { label } else { crs.definition_text() }
}

/// The project's coordinate system as commands give it: text that `crs` reads back as the same
/// system ([`crs_text`]), its name, whether a map can be drawn in it, and whether the first layer
/// added gives it one.
pub(crate) fn project_crs_json(project: &crate::project::Project) -> Value {
    let crs = project.coordinate_system;
    json!({
        "crs": crs.map(crs_text),
        "label": crs.map(|c| c.label()),
        "mapsCanUse": crs.map(|c| super::navigate::map_projection_for(c).is_ok()),
        "fromFirstLayer": project.crs_from_first_layer,
    })
}

/// Commands that add data from outside the project without being under Home › Add.
const ADDS_DATA: &[&str] = &["map.import", "layer.paste", "offline.open"];

/// The layers in the project before a step that adds data (a command of Home › Add: a file, a
/// URL, a service, a database; or [`ADDS_DATA`]), when the project is to take its coordinate
/// system from the first layer added ([`Project::crs_from_first_layer`]) and has none yet; else
/// `None`, and nothing is looked at. A tool's output isn't a layer added: a raster made from one
/// whose system was assumed would name WGS 84 as if it had been given. Undo and Redo change
/// nothing (they are views of history), and a project opened or started brings its own setting.
/// A raster added with its pixels still to come (read in place, or from a server) gives none until
/// they land, unless it is drawn meanwhile from a header that says its system (a large GeoTIFF
/// file's): [`take_first_layer_system`] keeps it waiting, and any later step that changes the
/// project, not only one adding data, looks at those waiting.
///
/// [`Project::crs_from_first_layer`]: crate::project::Project::crs_from_first_layer
pub(crate) fn first_layer_watch(s: &Session, spec: &crate::CommandSpec) -> Option<FirstLayerWatch> {
    let p = &s.project;
    if !spec.mutates || !p.crs_from_first_layer || p.coordinate_system.is_some() {
        return None;
    }
    let adds_data = spec.location.starts_with("Home › Add") || ADDS_DATA.contains(&spec.id);
    if !adds_data && p.first_layer.pending.is_empty() {
        return None;
    }
    let waiting = &p.first_layer.pending;
    let before =
        p.maps.iter().flat_map(|m| m.layers.iter()).map(rustgis_map::Layer::instance_id).filter(|id| !waiting.contains(id)).collect();
    // Only maps already in Web Mercator before the step may follow the system, and not the active
    // map when `map.projection` is explicitly choosing its projection.
    // Of those, only maps there when the outermost mutating transaction started (or when it
    // replaced the project): one a step inside it made (an imported project's map, a script's or
    // plugin's new map) keeps the projection it was given.
    let explicit_projection = if spec.id == "map.projection" { p.maps.get(p.active_map).map(rustgis_map::Map::instance_id) } else { None };
    let maps = p
        .maps
        .iter()
        .filter(|m| m.projection == rustgis_map::Projection::WebMercator && Some(m.instance_id()) != explicit_projection)
        .map(rustgis_map::Map::instance_id)
        .filter(|id| s.first_layer_maps.as_ref().is_none_or(|outer| outer.contains(id)))
        .collect();
    Some(FirstLayerWatch { opened: s.opened, before, maps, adds_data })
}

/// The instance ids of the project's maps, captured when an outermost mutating transaction starts
/// or replaces the project ([`Session::first_layer_maps`]).
pub(crate) fn map_ids(project: &crate::project::Project) -> std::collections::HashSet<u64> {
    project.maps.iter().map(rustgis_map::Map::instance_id).collect()
}

/// What [`first_layer_watch`] saw before a step, for [`take_first_layer_system`] after it.
pub(crate) struct FirstLayerWatch {
    opened: u64,
    before: std::collections::HashSet<u64>,
    /// The maps already in Web Mercator before the step and before the command it is a step of
    /// (excluding an active map whose projection `map.projection` is choosing): one the step or
    /// command made (Import Map, an imported project's) or explicitly projected keeps the projection
    /// it was given.
    maps: std::collections::HashSet<u64>,
    /// The step adds data: the layers it added are looked at, besides the rasters waiting.
    adds_data: bool,
}

/// The coordinate system a layer says it is in: a raster's, or the one a feature layer was read
/// in. `None` for a layer in WGS 84 longitude/latitude, whether its file named it or named nothing
/// (a reader leaves `Dataset::crs` empty for such a feature layer, and a raster whose coordinates
/// look like degrees is read as WGS 84), and for a scan not yet placed: as the first layer of a new
/// project, the ordinary case, it leaves the project as it was. So does a feature layer in EPSG:4979,
/// which is WGS 84 longitude/latitude with a height: a file with heights names it for the same places.
/// A raster that names another system in degrees gives that.
pub fn layer_system(l: &rustgis_map::Layer) -> Option<rustgis_data::raster::Crs> {
    match &l.raster {
        Some(r) => {
            r.drawing_grid().filter(|d| d.georeferenced && !d.crs_assumed && d.crs != rustgis_data::raster::Crs::LonLat).map(|d| d.crs)
        }
        None => l.dataset.crs.filter(|c| *c != rustgis_data::raster::Crs::Epsg(4979)),
    }
}

/// After a step: the project takes the coordinate system of the first layer it added that has
/// one, in the maps' order, and says so ([`first_layer_watch`]). Each layer is looked at once, by
/// the innermost step that added it, so a step around it (a script and its lines) doesn't take it
/// again; a raster whose pixels are still to come waits for them, unless the header it is drawn
/// from already says its system. What was looked at is kept with the project
/// ([`crate::project::FirstLayerSeen`]), so Undo and a rolled-back command restore it.
///
/// A map that was there before the step, is still in Web Mercator and holds only layers looked at
/// for the first time now (it was empty: the map of a new project) is drawn in the system too, so
/// the layer is drawn as it is stored rather than through a Web Mercator copy of it. A map whose
/// projection was changed keeps it, as does one already holding a layer that gave no system (in
/// longitude/latitude), whose view was made in Web Mercator, and one a step of the same command made.
pub(crate) fn take_first_layer_system(s: &mut Session, FirstLayerWatch { opened, before, maps, adds_data }: &FirstLayerWatch) {
    if s.opened != *opened || !s.project.crs_from_first_layer || s.project.coordinate_system.is_some() {
        return;
    }
    let p = &mut s.project;
    let (mut found, mut waiting) = (None, Vec::new());
    let is_candidate = |seen: &crate::project::FirstLayerSeen, l: &rustgis_map::Layer| {
        let id = l.instance_id();
        (if *adds_data { !before.contains(&id) } else { seen.pending.contains(&id) }) && !seen.considered.contains(&id)
    };
    // The maps that follow the system, if one is found: decided before the layers are marked.
    let fresh: Vec<usize> = p
        .maps
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            maps.contains(&m.instance_id())
                && m.projection == rustgis_map::Projection::WebMercator
                && !m.layers.is_empty()
                && m.layers.iter().all(|l| is_candidate(&p.first_layer, l))
        })
        .map(|(i, _)| i)
        .collect();
    for l in p.maps.iter().flat_map(|m| m.layers.iter()) {
        if !is_candidate(&p.first_layer, l) {
            continue;
        }
        let id = l.instance_id();
        let system = layer_system(l);
        if system.is_none() && l.raster.as_ref().is_some_and(|r| r.data.is_none()) {
            waiting.push(id);
            continue;
        }
        p.first_layer.considered.insert(id);
        if found.is_none() {
            found = system.map(|crs| (crs, l.name.clone()));
        }
    }
    // Waiting: those still to come, and only layers still in the project (Undo restores the list
    // with a layer it brings back).
    let present: std::collections::HashSet<u64> =
        p.maps.iter().flat_map(|m| m.layers.iter()).map(rustgis_map::Layer::instance_id).collect();
    let considered = &p.first_layer.considered;
    p.first_layer.pending.retain(|id| present.contains(id) && !considered.contains(id));
    for id in waiting {
        if !p.first_layer.pending.contains(&id) {
            p.first_layer.pending.push(id);
        }
    }
    if let Some((crs, name)) = found {
        p.coordinate_system = Some(crs);
        p.first_layer.settle();
        // A system a map can't be drawn in (one in degrees) leaves the maps in Web Mercator, as
        // `map.new` does when it makes one. Each map is also checked against `projection_refused`
        // so a map holding geographic data never switches to an engineering projection (#1971).
        let mut removed_tiles = Vec::new();
        let said = match super::navigate::map_projection_for(crs) {
            Ok(projection) => {
                let mut drawn = Vec::new();
                for i in fresh {
                    if let Some(m) = p.maps.get_mut(i) {
                        if super::navigate::projection_refused(m, &projection).is_some() {
                            continue;
                        }
                        if projection == rustgis_map::Projection::Engineering {
                            let tiles = super::navigate::ready_drawing_map(m);
                            if tiles > 0 {
                                removed_tiles.push((m.name.clone(), tiles));
                            }
                        }
                        m.set_projection(projection.clone());
                        drawn.push(format!("'{}'", m.name));
                    }
                }
                let maps = match drawn.as_slice() {
                    [] => String::new(),
                    [one] => format!("map {one} is now drawn in it, "),
                    many => format!("maps {} are now drawn in it, ", many.join(", ")),
                };
                format!("{maps}new maps are drawn in it and new layers held in it")
            }
            Err(why) => format!("new layers are held in it, and maps keep their projections: {why}"),
        };
        for (map, tiles) in removed_tiles {
            super::navigate::say_tiles_removed(s, &map, tiles);
        }
        s.notify(format!("The project's coordinate system is now {}, from layer '{name}': {said}", crs.label()), false);
    }
}

/// Picks the map tool: a Create tool needs a layer of its kind selected, and the tools that
/// change features (Edit Vertices, Cut Polygon, Reshape) need editing on.
fn set_tool(s: &mut Session, p: &Value) -> CmdResult {
    let t = parse_tool(p)?;
    if t.creates() {
        let id = s.layer_id(&Value::Null).map_err(|_| "select the layer to edit in the Layers pane first".to_string())?;
        let gt = s.map().layer(id).map(|l| l.geometry_type());
        let ok = matches!(
            (t, gt),
            (Tool::CreatePoint, Some(rustgis_data::GeometryType::Point))
                | (Tool::CreateLine, Some(rustgis_data::GeometryType::Polyline))
                | (Tool::CreatePolygon, Some(rustgis_data::GeometryType::Polygon))
        );
        if !ok {
            return Err(format!("{} needs a {} layer", t.label(), t.label().trim_start_matches("Create ").to_lowercase()));
        }
    }
    if matches!(t, Tool::EditVertices | Tool::CutPolygon | Tool::Reshape) && !s.map().editing.settings.enabled {
        return Err(rustgis_data::error::ErrorCode::EditingDisabled.message(crate::cmd::design::EDITING_DISABLED));
    }
    if t == Tool::RotatedBox {
        crate::box_edit::check_tool(s, s.layer_id(&Value::Null)?)?;
    }
    if t == Tool::Circle {
        crate::circle_edit::check_tool(s, s.layer_id(&Value::Null)?)?;
    }
    s.tool = t;
    Ok(Value::Null)
}

fn parse_tool(p: &Value) -> Result<Tool, String> {
    let name = ps(p, "tool").ok_or("tool is required")?;
    Tool::from_code(name).ok_or_else(|| format!("unknown tool '{name}'"))
}

/// A transparency (or any `f32` setting) for JSON, rounded to 4 decimals: widened as it is, 33.3
/// would read 33.299999237060547 to the Assistant and plugins.
pub(crate) fn percent(v: f32) -> Value {
    let wide = f64::from(v);
    let rounded = (wide * 10_000.0).round() / 10_000.0;
    json!(if rounded.is_finite() { rounded } else { wide })
}

/// A longitude/latitude extent as `[west, south, east, north]`, or null when there is none.
pub(crate) fn bbox(e: rustgis_geom::Extent) -> Value {
    // Rounded outwards, so the bounds still hold every coordinate.
    let (down, up) = (|v: f64| (v * 1e6).floor() / 1e6, |v: f64| (v * 1e6).ceil() / 1e6);
    if e.is_empty() { Value::Null } else { json!([down(e.min_x), down(e.min_y), up(e.max_x), up(e.max_y)]) }
}

fn field_list(fields: &[rustgis_data::Field]) -> Value {
    json!(fields.iter().map(|f| format!("{} ({})", f.name, f.ty.label())).collect::<Vec<_>>())
}

/// How many of a feature layer's features have heights (Z), and how many measures (M): "none",
/// "some" or "all" (#726). A layer read in place answers for the features loaded now, and `None`
/// when none are.
pub fn heights_and_measures(layer: &rustgis_map::Layer) -> (Option<&'static str>, Option<&'static str>) {
    let rows = &layer.dataset.features;
    if layer.is_raster() || (layer.is_streamed() && rows.is_empty()) {
        return (None, None);
    }
    // The first look after a geometry change scans every row on the calling thread, without Cancel:
    // about 15 ms per million rows, once, then kept (see `panes.rs`, which says the same).
    let held = rows.layer_zm();
    (Some(held.z.code()), Some(held.m.code()))
}

/// The common layer metadata used by the inventory and Assistant mentions.
pub fn layer_description(layer: &rustgis_map::Layer, include_fields: bool) -> Value {
    layer_description_with_fields(layer, include_fields.then_some(&layer.dataset.fields))
}

/// Describe a layer with a caller-selected subset of its fields.
pub fn layer_description_with_fields(layer: &rustgis_map::Layer, fields: Option<&[rustgis_data::Field]>) -> Value {
    let mut description = if layer.is_raster() {
        json!({"id": layer.id, "name": layer.name, "type": "Raster", "extent": bbox(layer.extent())})
    } else {
        let mut description = json!({
            "id": layer.id, "name": layer.name, "type": layer.geometry_type().label(),
            "features": layer.feature_count(), "extent": bbox(layer.extent()),
        });
        let (heights, measures) = heights_and_measures(layer);
        description["heights"] = json!(heights);
        description["measures"] = json!(measures);
        // Those two are of the features loaded, where `features` is the source's.
        if layer.is_streamed() {
            description["streamed"] = json!(true);
            description["loaded"] = json!(layer.dataset.features.len());
        }
        if let Some(fields) = fields {
            description["fields"] = field_list(fields);
        }
        description
    };
    // A local engineering drawing has no place on the globe (#1971): its box is in its own metres.
    if super::navigate::placed_system(layer) == Some(rustgis_data::raster::Crs::Engineering) {
        let own = match layer.raster.as_ref().and_then(|r| r.preview_ok("reading a layer's coordinate metadata")) {
            Some(d) => d.extent(),
            None => layer.dataset.extent(),
        };
        description["extent"] = Value::Null;
        description["localExtent"] = bbox(own);
    }
    description
}

/// Everything about the open project in one call (the AI Assistant's and MCP's `list_layers`).
/// Layers are in table-of-contents order, top first. `nameFilter` keeps the layers and tables
/// whose name holds it (ignoring case); `includeFields: false` leaves out their fields.
/// A feature layer's `features` is its size: for a layer read in place (`streamed`) its source's
/// total, `null` when the source doesn't say or isn't open; `loaded` is what is in memory now.
/// `heights` and `measures` say how many features have heights (Z) and measures (M): "none", "some"
/// or "all" of those with a geometry; for a layer read in place, of those loaded (null when none are).
/// With a definition query, `shown` is how many features it lets through and `shownExtent` their
/// longitude/latitude box (null when it lets none through), by the definition query alone, read
/// with no map scale (`@map_scale` is null), time window or display filters, as `layer.zoomTo`
/// frames (`features` and `extent` stay the table's); for a layer read in place `shown` counts the features loaded now (`shownOf: "loaded"`) and
/// `shownExtent` is the source's whole extent, which a query doesn't narrow. A local engineering
/// drawing (#1971) has no longitude/latitude box: `extent` and `shownExtent` are null, and
/// `localExtent` is its box in its own metres; so are the map's `center` and `extent` on its map.
/// Project inventory; additive element addresses leave existing map-frame summaries intact.
fn info(s: &mut Session, p: &Value) -> CmdResult {
    info_with_archive_metadata(s, p, true)
}

/// Project metadata that is entirely in memory. Archive-internal source-layer names are omitted,
/// so this cannot start an MBTiles or PMTiles metadata read.
pub fn info_without_archive_metadata(s: &mut Session, p: &Value) -> CmdResult {
    info_with_archive_metadata(s, p, false)
}

fn info_with_archive_metadata(s: &mut Session, p: &Value, archive_metadata: bool) -> CmdResult {
    let filter = ps(p, "nameFilter").map(|f| f.trim().to_lowercase()).filter(|f| !f.is_empty());
    let named = |name: &str| filter.as_deref().is_none_or(|f| name.to_lowercase().contains(f));
    let fields = super::b(p, "includeFields").unwrap_or(true);
    // Addresses lose passwords, keys and tokens: the AI Assistant sends this to its provider.
    let source = |l: &rustgis_map::Layer| -> Option<String> {
        let from = match (&l.raster, &l.source) {
            (Some(r), _) => r.path.clone().or_else(|| r.file_name.clone()),
            (None, Some(src)) => src.path.clone().or_else(|| src.file_name.clone()),
            (None, None) => l.dataset.source.clone(),
        };
        from.filter(|f| !f.is_empty()).map(|f| crate::sources::redact(&f))
    };
    let extent = super::workspace::view_extent(s);
    let m = s.map();
    let active = s.active_layer.and_then(|id| m.layer(id)).map(|l| json!({"id": l.id, "name": l.name}));
    let layers: Vec<Value> = m
        .layers
        .iter()
        .filter(|l| named(&l.name))
        .map(|l| {
            let extra = match &l.raster {
                Some(rl) => json!({
                    "visible": l.visible, "renderer": rl.style.renderer.label(),
                    "size": rl.preview_ok("reporting the held grid size").map(|d| json!([d.width, d.height, d.band_count()])),
                    "missing": rl.data.is_none(),
                }),
                None => json!({
                    "loaded": l.dataset.features.len(), "streamed": l.is_streamed(), "visible": l.visible, "renderer": l.renderer.kind_label(), "selected": l.selection.len(),
                    "definitionQuery": l.definition_query.as_deref().filter(|q| !q.trim().is_empty()),
                    // The text expression it labels by while that reads, as the map draws, else its field.
                    "labels": l.labels.enabled.then(|| {
                        let d = &l.labels.default;
                        d.by.text.as_deref().filter(|t| rustgis_data::query::parse_fields(t, &l.dataset).is_ok())
                            .or(Some(d.field.as_str()).filter(|f| !f.is_empty()))
                    }).flatten(),
                    "labelClasses": label_classes_set(&l.labels)
                        .then(|| l.labels.in_order().map(|c| json!({"name": c.name, "where": c.where_, "field": c.field, "text": c.by.text, "visible": c.visible})).collect::<Vec<_>>()),
                }),
            };
            let mut v = layer_description(l, fields);
            if let (Some(o), Value::Object(extra)) = (v.as_object_mut(), extra) {
                o.extend(extra);
                o.insert("group".into(), json!(m.group_of(l.id).map(|g| g.name.as_str())));
                o.insert("transparency".into(), json!(percent(l.transparency)));
                if let Some(tone) = &l.tone {
                    o.insert("tone".into(), super::effects::tone_json(tone));
                }
                o.insert("source".into(), json!(source(l)));
                // A definition query: what the map draws, beside the table's own `features` and `extent`.
                if l.raster.is_none() && l.definition_query.as_deref().is_some_and(|q| !q.trim().is_empty()) {
                    // ponytail: runs the query once for the count and again inside `shown_extent`; O(rows) per filtered layer.
                    o.insert("shown".into(), json!(l.visible_rows().iter().filter(|v| **v).count()));
                    // Read in place: the source's whole extent, as the tool describes, not what a
                    // zoom measured last.
                    // (None for a local engineering drawing, which has no place on the globe.)
                    let placed = super::navigate::placed_system(l) != Some(rustgis_data::raster::Crs::Engineering);
                    let shown = placed.then(|| bbox(if l.is_streamed() { l.extent() } else { l.shown_extent() }));
                    o.insert("shownExtent".into(), json!(shown));
                    if l.is_streamed() {
                        o.insert("shownOf".into(), json!("loaded"));
                    }
                }
            }
            v
        })
        .collect();
    let layouts: Vec<Value> = s
        .project
        .layouts
        .iter()
        .map(|lo| {
            let frames: Vec<Value> = lo
                .elements
                .iter()
                .filter_map(|e| match &e.kind {
                    rustgis_map::layout::ElementKind::MapFrame { map, scale, theme, .. } => {
                        let mut frame = json!({"id": e.id, "name": e.name, "map": map, "scale": scale.round()});
                        // The map theme it follows, when it follows one (#4887).
                        if let Some(theme) = theme {
                            frame["theme"] = json!(theme);
                        }
                        Some(frame)
                    }
                    _ => None,
                })
                .collect();
            // The page in millimetres, as `layout.page` sets it.
            json!({"name": lo.name, "width": lo.width, "height": lo.height, "mapFrames": frames, "elements": super::layout::element_list(lo)})
        })
        .collect();
    let (tile_layers, skipped_archives) =
        if archive_metadata { (super::tiles::list(s, true), 0) } else { super::tiles::list_without_archive_metadata(s, true) };
    let out = json!({
        "name": s.project.name,
        "path": s.path.as_ref().map(|p| p.display().to_string()),
        "coordinateSystem": project_crs_json(&s.project),
        "unsaved": s.dirty(),
        "maps": s.project.maps.iter().map(|m| m.name.clone()).collect::<Vec<_>>(),
        "activeMap": m.name,
        "basemap": m.basemap.code(),
        "projection": m.projection.code(),
        "scale": m.scale().round(),
        // A local engineering drawing's map shows no place on the globe (#1971).
        "center": (m.projection != rustgis_map::Projection::Engineering).then(|| {
            let c = m.center_lonlat();
            json!({"lon": c.x, "lat": c.y})
        }),
        "extent": (m.projection != rustgis_map::Projection::Engineering).then(|| bbox(extent)),
        "bearing": m.camera.bearing,
        "pitch": m.camera.pitch,
        "activeLayer": active,
        "layers": layers,
        "groups": m.groups.iter().map(|g| json!({
            "id": g.id, "name": g.name, "visible": g.visible, "transparency": percent(g.transparency),
            "minScale": g.min_scale, "maxScale": g.max_scale, "layers": g.children, "parent": g.parent,
        })).collect::<Vec<_>>(),
        // Web tile layers (XYZ, WMS, vector tiles, styles, archives), each drawn over the map layer
        // its `over` names, or under them all.
        // Their addresses lose keys and tokens: the AI Assistant sends this to its provider.
        "tileLayers": tile_layers,
        "tables": s.project.tables.iter().filter(|t| named(&t.name)).map(|t| {
            let mut v = json!({"id": t.id, "name": t.name, "rows": t.features.len(), "fields": field_list(&t.fields)});
            if let Some(o) = v.as_object_mut() {
                if !fields {
                    o.remove("fields");
                }
                if let Some(q) = t.definition_query.as_deref().filter(|q| !q.trim().is_empty()) {
                    o.insert("definitionQuery".into(), json!(q));
                }
            }
            v
        }).collect::<Vec<_>>(),
        "layouts": layouts,
    });
    if !archive_metadata && skipped_archives > 0 {
        let noun = if skipped_archives == 1 { "tile archive" } else { "tile archives" };
        s.notify(
            format!("Source-layer names were not read for {skipped_archives} {noun}: archive metadata needs approval or access here."),
            false,
        );
    }
    Ok(out)
}

fn list(s: &mut Session, _: &Value) -> CmdResult {
    let builtin = s
        .registry
        .commands
        .iter()
        .map(|c| json!({"id": c.id, "label": c.label, "location": c.location, "shortcut": c.shortcut, "params": s.command_help(c)}));
    let plugins = rustgis_plugins::commands().into_iter().map(|c| {
        json!({"id": c.id, "label": c.decl.label, "location": format!("Plugins › {}", c.plugin.manifest.name), "shortcut": "", "params": c.decl.params})
    });
    Ok(Value::Array(builtin.chain(plugins).collect()))
}

/// Whether a layer's labels go beyond a plain Default class: other classes, or a Default that
/// is renamed, hidden or has a clause of its own. Then `info.project` lists the classes.
fn label_classes_set(labels: &rustgis_map::Labeling) -> bool {
    let d = &labels.default;
    !labels.classes.is_empty()
        || !d.visible
        || d.name != rustgis_map::symbology::DEFAULT_LABEL_CLASS
        || d.where_.as_deref().is_some_and(|w| !w.trim().is_empty())
}

/// Save uses the explicit string path, otherwise the current native project path. Its errors
/// mustn't depend on the disk: the policy gives them below Full access too ([`saved_place`]).
fn save_path(input: &impl super::InputSource, p: &Value) -> Result<PathBuf, String> {
    let context = input.input_context();
    let s = &context;
    match super::ps(p, "path") {
        Some(x) => Ok(PathBuf::from(x)),
        None => s.path.clone().ok_or_else(|| {
            rustgis_data::error::ErrorCode::ProjectPathRequired
                .message("this project hasn't been saved yet; use Save As (project.saveAs with a path)")
        }),
    }
}
/// Binds the full exported project and the same implicit destination used by Save.
fn save_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let mut inputs = super::items::project_inputs(input, p)?;
    let path = save_path(input, p)?;
    // A path that isn't UTF-8 is bound as its lossy text: `json!` of the path itself would panic.
    inputs.state = json!({ "path": path.to_string_lossy() });
    saved_place(input, &mut inputs, path);
    Ok(inputs)
}
/// Save As requires its explicit path; there is no stored-path fallback.
fn save_as_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let mut inputs = super::items::project_inputs(input, p)?;
    let path = ps(p, "path").ok_or_else(|| rustgis_data::error::ErrorCode::MissingParameter.message("path is required"))?;
    inputs.state = json!({ "path": path });
    saved_place(input, &mut inputs, PathBuf::from(path));
    Ok(inputs)
}

/// The file a save to `path` writes: `.rgis` added when it has none ([`project_path`]).
pub(crate) fn saved_file(path: PathBuf) -> PathBuf {
    project_path(path.clone()).unwrap_or(path)
}

/// Binds the file a save writes ([`write`]). Its temporary copy goes in the same folder, and a
/// link there is followed: the policy's check of this path covers both. Left unlisted, so the
/// save asks at Full access, with the reason, unless the file is new or the open project's own,
/// which is what `rustgis-cli run --save` writes (#3985).
fn saved_place(input: &super::InputContext<'_>, inputs: &mut super::Inputs, named: PathBuf) {
    use super::Unlisted;
    let path = saved_file(named.clone());
    // A name a project can't take is refused as such, whatever is on disk: the save refuses it too.
    // Every refusal here is decided without the disk: the policy gives it below Full access too.
    // No file is given for it, so its place (protected, a broken link) doesn't replace the reason.
    if let Err(refused) = project_path(named) {
        inputs.unlisted = Unlisted::Refused(refused);
        return;
    }
    inputs.file_given = Some(path.clone());
    // The browser binds no files (the policy holds none back there): its disk isn't probed.
    if cfg!(target_arch = "wasm32") {
        inputs.file_places = Some(vec![path]);
        return;
    }
    let mine = input.path.as_deref().map(|p| p.canonicalize().ok());
    // Only a file that is certainly not there is new: an error that can't tell counts as one there.
    let unlisted = match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => Some(Unlisted::Unchecked(path.clone())),
        Ok(_) => match (path.canonicalize(), mine) {
            (Ok(file), Some(Some(mine))) if file == mine => None,
            (Err(_), _) | (_, Some(None)) => Some(Unlisted::Unchecked(path.clone())),
            _ => Some(Unlisted::Replaces(path.clone())),
        },
    };
    match unlisted {
        None => inputs.file_places = Some(vec![path]),
        Some(unlisted) => inputs.unlisted = unlisted,
    }
}

#[cfg(test)]
mod conversion_loss_tests {
    use super::*;
    use rustgis_data::loss::{Counted, Finder, LossCode, Note, Notes, Tally};

    fn other(count: Option<u64>) -> Note {
        let code = count.map(|_| LossCode::DroppedFeature);
        Note::tallied(code, Tally::new(Finder::Gdal, Counted::OtherGeometryType, count))
    }

    fn texts(notes: &[Note]) -> Vec<&str> {
        notes.iter().map(|n| n.text.as_str()).collect()
    }

    #[test]
    fn grouped_counts_sum_and_a_single_layer_keeps_its_note() {
        let unread = |n| Note::tallied(None, Tally::new(Finder::Rustgis, Counted::UnreadableRows, Some(n)));
        let mut loss = ConversionLoss::new("First", unread(3), Some(3), false);
        loss.add(Some(4), None);
        assert_eq!(loss.notice().text, "2 layers: 7 rows could not be read while checking the replacement; first: First");

        let mut loss = ConversionLoss::new("First", other(Some(3)), Some(3), false);
        loss.add(Some(4), Some(LossCode::DroppedFeature));
        let notice = loss.notice();
        assert_eq!(notice.text, "2 layers: GDAL: 7 features of another geometry type were left out; first: First");
        assert_eq!(notice.loss, Some(LossCode::DroppedFeature));
        assert_eq!(
            ConversionLoss::new("First", other(Some(3)), Some(3), false).notice().text,
            "First: GDAL: 3 features of another geometry type were left out"
        );
    }

    #[test]
    fn a_known_and_an_unknown_count_of_one_kind_are_one_notice_in_either_order() {
        for counts in [[Some(3), None], [None, Some(3)]] {
            let notices = conversion_notices(vec![
                ("First".into(), Notes::from(vec![other(counts[0])])),
                ("Second".into(), Notes::from(vec![other(counts[1])])),
            ]);
            assert_eq!(
                texts(&notices),
                ["2 layers: GDAL: an unknown number of features of another geometry type may have been left out; first: First"]
            );
            // The known count's loss is still in the group, so it keeps its code.
            assert_eq!(notices[0].loss, Some(LossCode::DroppedFeature));
        }
    }

    #[test]
    fn notes_that_count_nothing_group_only_with_the_same_note() {
        let notices = conversion_notices(vec![
            ("A".into(), Notes::from(vec!["the same note", "only A's"])),
            ("B".into(), Notes::from(vec!["the same note"])),
        ]);
        assert_eq!(texts(&notices), ["A: only A's", "2 layers: the same note; first: A"]);
    }

    #[test]
    fn a_layers_notes_of_one_kind_add_up_before_it_joins_the_others() {
        let overflow = |line: &str, n| {
            Note::plain(format!("GDAL: {line} ({n} occurrence(s))")).with_tally(Tally::new(Finder::Gdal, Counted::IntegerOverflow, Some(n)))
        };
        let a = || Notes::from(vec![overflow("Integer overflow on 3000000000", 2), overflow("Integer overflow on 4000000000", 3)]);
        assert_eq!(texts(&conversion_notices(vec![("A".into(), a())])), ["A: GDAL: 5 integer overflow warning(s)"]);
        let notices =
            conversion_notices(vec![("A".into(), a()), ("B".into(), Notes::from(vec![overflow("Integer overflow on 5000000000", 4)]))]);
        assert_eq!(texts(&notices), ["2 layers: GDAL: 9 integer overflow warning(s); first: A"]);
        // One line alone is said in GDAL's words.
        let one = conversion_notices(vec![("B".into(), Notes::from(vec![overflow("Integer overflow on 5000000000", 4)]))]);
        assert_eq!(texts(&one), ["B: GDAL: Integer overflow on 5000000000 (4 occurrence(s))"]);
    }

    /// The acceptance test of #2371: rewording or translating a note changes how many notices are
    /// said, their codes and their totals not at all.
    #[test]
    fn rewording_the_notes_changes_no_grouping_code_or_total() {
        let layers =
            |reword: bool| {
                let reworded = |n: Note| if reword { n.map_text(|t| format!("reworded: {}", t.len())) } else { n };
                let crs =
                    |layer: &str| {
                        Note::loss(LossCode::AssumedCrs, format!("GDAL: '{layer}' has no declared coordinate system"))
                            .with_tally(Tally::new(Finder::Gdal, Counted::NoDeclaredCrs, Some(1)))
                    };
                let duckdb = |n| Note::tallied(None, Tally::new(Finder::Duckdb, Counted::OtherGeometryType, Some(n)));
                ["A", "B", "C"]
                    .into_iter()
                    .zip(1u64..)
                    .map(|(name, n)| {
                        let notes: Notes = [other(Some(n)), crs(name), duckdb(n)].into_iter().map(reworded).collect();
                        (name.to_string(), notes)
                    })
                    .collect::<Vec<_>>()
            };
        let said = conversion_notices(layers(false));
        let reworded = conversion_notices(layers(true));
        assert_eq!(said.len(), 3, "{:?}", texts(&said));
        assert_eq!(said, reworded, "grouped notices are said from their tallies");
        assert!(texts(&said).contains(&"3 layers: GDAL: 6 features of another geometry type were left out; first: A"));
        assert!(texts(&said).contains(&"3 layers: DuckDB: 6 rows of another geometry type were left out; first: A"));
    }
}
