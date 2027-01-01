//! ArcGIS Pro documents use the project import worker without a service-login scan.
use super::{ps, qgis};
use crate::{
    CommandSpec, Session,
    notice_text::NoticeText,
    policy::{Effect, Effects},
};
use base64::Engine;
use rustgis_map::{cim, qgis::Report};
use serde_json::Value;

pub(crate) const ID: &str = "project.importArcgisPro";
pub(super) const LABEL: &str = "Import ArcGIS Pro Layers";

pub(super) fn command() -> CommandSpec {
    CommandSpec::new(ID, LABEL, "Project › Import", |s,p| qgis::import_document(s,p,true))
        .roles(&[])
        .effects(Effects::NONE.with(Effect::Reserved).with(Effect::Files))
        .read_ahead(LABEL,true,prepare)
        .params(r#"{"path"?: "*.lyrx|*.mapx", "text"?: "ArcGIS Pro layer or map document, JSON or XML", "data"?: "base64 document", "dir"?: "folder for relative data paths, defaulting to the document's folder"} → {map, layers, notes}. Reads local files named by the document on desktop."#)
}

#[cfg(target_arch = "wasm32")]
use super::reads::no_read as prepare;

#[cfg(not(target_arch = "wasm32"))]
fn prepare(s: &mut Session, p: &Value, ctx: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    check_size(p)?;
    Ok(ctx.native.then(|| qgis::import_worker(s, p.clone(), None)).into())
}

pub(crate) fn check_size(p: &Value) -> Result<(), String> {
    if ps(p, "text").is_some_and(|s| s.len() > cim::MAX_BYTES)
        || ps(p, "data").is_some_and(|s| s.len() > cim::MAX_BYTES.div_ceil(3) * 4)
        || ["dir", "path"].iter().any(|k| ps(p, k).is_some_and(|s| s.len() > 4096))
    {
        return Err(cim::TOO_LARGE.into());
    }
    Ok(())
}

pub(super) fn parse(p: &Value) -> Result<qgis::Parsed, String> {
    check_size(p)?;
    let owned;
    let bytes = match (ps(p, "text"), ps(p, "data"), ps(p, "path")) {
        (Some(t), None, None) => t.as_bytes(),
        (None, Some(d), None) => {
            owned = base64::engine::general_purpose::STANDARD.decode(d.trim()).map_err(|_| "Invalid base64 document")?;
            &owned
        }
        (None, None, Some(path)) => {
            owned = crate::project::read_file(std::path::Path::new(path), cim::MAX_BYTES as u64)?;
            &owned
        }
        _ => return Err("Give one of path, text or data".into()),
    };
    let mut report = Report::default();
    let project = cim::read(bytes, qgis::project_dir(p).as_deref().unwrap_or_default(), &mut report)?;
    Ok(qgis::Parsed { project, report })
}

/// One translated notice per code, with an exact total. The result lists every affected layer.
pub(super) fn notify(s: &mut Session, report: &Report) {
    use rustgis_data::loss::{LossCode, LossKind};
    use std::collections::{BTreeMap, BTreeSet};
    let mut groups = BTreeMap::new();
    for (i, n) in report.notes.iter().enumerate() {
        let count = report.unnotified_count(i);
        if count == 0 {
            continue;
        }
        let code = n.loss.unwrap_or(match n.kind {
            rustgis_map::qgis::NoteKind::Skipped => LossCode::DroppedArcgisSetting,
            rustgis_map::qgis::NoteKind::Approximated => LossCode::ApproximatedArcgisSetting,
        });
        let (_, total, names) = groups.entry(code.spec().id).or_insert_with(|| (code, 0usize, BTreeSet::new()));
        *total += count;
        names.insert(if n.layer.is_empty() { "ArcGIS Pro" } else { &n.layer });
    }
    for (code, count, names) in groups.into_values() {
        let template = match (code, count) {
            (LossCode::DroppedArcgisPopup, 1) => "The import skipped 1 pop-up in {names}.",
            (LossCode::DroppedArcgisPopup, _) => "The import skipped {count} pop-ups in {names}.",
            (LossCode::DroppedArcgisLayer, 1) => "The import could not read 1 layer or data source in {names}.",
            (LossCode::DroppedArcgisLayer, _) => "The import could not read {count} layers or data sources in {names}.",
            (LossCode::DroppedArcgisExpression, 1) => "The import skipped 1 expression in {names}.",
            (LossCode::DroppedArcgisExpression, _) => "The import skipped {count} expressions in {names}.",
            (LossCode::DroppedArcgisSymbol, 1) => "The import skipped 1 symbol detail in {names}.",
            (LossCode::DroppedArcgisSymbol, _) => "The import skipped {count} symbol details in {names}.",
            (LossCode::ApproximatedArcgisSymbol, 1) => "The import approximated 1 symbol detail in {names}.",
            (LossCode::ApproximatedArcgisSymbol, _) => "The import approximated {count} symbol details in {names}.",
            (LossCode::ApproximatedMapProjection, 1) => "The import used a different map projection for {names}.",
            (LossCode::ApproximatedMapProjection, _) => "The import used different map projections for {count} maps in {names}.",
            (LossCode::ApproximatedArcgisSetting, 1) => "The import approximated 1 setting in {names}.",
            (LossCode::ApproximatedArcgisSetting, _) => "The import approximated {count} settings in {names}.",
            (LossCode::DroppedArcgisSetting, 1) => "The import skipped 1 setting in {names}.",
            (LossCode::DroppedArcgisSetting, _) => "The import skipped {count} settings in {names}.",
            _ => match (code.spec().kind, count) {
                (LossKind::Dropped, 1) => "The import left out 1 item in {names}.",
                (LossKind::Dropped, _) => "The import left out {count} items in {names}.",
                (LossKind::Changed, 1) => "The import changed 1 item in {names}.",
                (LossKind::Changed, _) => "The import changed {count} items in {names}.",
                (LossKind::Approximated, 1) => "The import approximated 1 item in {names}.",
                (LossKind::Approximated, _) => "The import approximated {count} items in {names}.",
                (LossKind::Assumed, 1) => "The import made 1 assumption in {names}.",
                (LossKind::Assumed, _) => "The import made {count} assumptions in {names}.",
            },
        };
        let names = NoticeText::list_capped(names.into_iter().map(|name| name.chars().take(100).collect::<String>().into()).collect());
        s.notify_loss(code, NoticeText::format(template, [("count", count.to_string().into()), ("names", names)]));
    }
}

/// Distinguish a missing file geodatabase from an existing directory
/// without a readable table. Recheck only after a failed open and under
/// the same path guard. Do not echo connection strings in diagnostics.
pub(super) fn source_failure(layer: &rustgis_map::qgis::ProjectLayer) -> &'static str {
    if let rustgis_map::qgis::Source::File { path, .. } = &layer.source
        && rustgis_data::source::is_gdb_name(path)
    {
        let path = std::path::Path::new(path);
        if rustgis_data::open_guard::check(path).is_ok() && matches!(path.try_exists(), Ok(false)) {
            return rustgis_data::error::ErrorCode::FileNotFound.spec().id;
        }
    }
    "dataConnection"
}

/// Apply display metadata to imported columns and report settings the destination cannot hold.
pub(super) fn apply_field_display(
    layer: &rustgis_map::qgis::ProjectLayer,
    fields: &mut [rustgis_data::Field],
    missing_data: bool,
    report: &mut Report,
) -> Result<(), String> {
    use rustgis_data::loss::LossCode::DroppedArcgisSetting;
    use rustgis_map::qgis::NoteKind::Skipped;

    let mut pending = layer.style.field_display.clone();
    // A hidden source field is a loss when it becomes a visible column.
    for field in fields {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        if let Some(display) = pending.remove(&field.name.to_ascii_lowercase()) {
            if display.hidden {
                report.lost(&layer.name, Skipped, DroppedArcgisSetting, "hidden field");
            }
            if display.alias.is_some() {
                field.alias = display.alias;
            }
        }
    }
    for display in pending.into_values() {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        if missing_data && display.hidden {
            report.lost(
                &layer.name,
                Skipped,
                DroppedArcgisSetting,
                "field visibility could not be applied because the data is unavailable",
            );
        }
        if display.alias.is_some() {
            let reason = if missing_data {
                "field alias could not be applied because the data is unavailable"
            } else {
                "alias with no matching field in the data"
            };
            report.lost(&layer.name, Skipped, DroppedArcgisSetting, reason);
        }
    }
    Ok(())
}

/// A missing file must not take the layer and its appearance with it.
pub(super) fn placeholder(s: &mut Session, layer: &rustgis_map::qgis::ProjectLayer) -> Result<String, String> {
    use rustgis_data::GeometryType;
    let geometry = layer.style.geometry_hint.unwrap_or(GeometryType::Point);
    let id = super::layer::add_dataset(s, rustgis_data::Dataset::new(&layer.name, geometry, vec![]));
    let added = s.map_mut().layer_mut(id).ok_or("Missing imported layer")?;
    added.visible = layer.visible;
    layer.style.apply(added);
    Ok(added.name.clone())
}

#[cfg(test)]
mod tests;
