//! Exclusions from Needs attention: the user says a flagged feature, or a whole layer, is fine for
//! a kind, with why (`attention.exclude`, `attention.include`, `attention.exclusions`). They live
//! on the layer ([`rustgis_map::exclusions`]), are saved with the project and undone like any
//! other change to it. A layer's copies (Duplicate Map, Copy and Paste of a layer) keep them; an
//! export of its features doesn't carry them.
//!
//! An excluded feature is matched by its fingerprint, which covers its geometry: once its shape
//! is edited, the next check flags it again under its new fingerprint.

use super::{AttentionKind, geometry, name_taken};
use crate::{CmdResult, Session};
use rustgis_data::error::ErrorCode;
use rustgis_data::subject::{Fingerprint, Subject};
use rustgis_map::Layer;
use rustgis_map::exclusions::{Kind, Scope};
use rustgis_map::graphics::count as thousands;
use serde_json::{Value, json};
use std::collections::HashMap;

/// The most fingerprints one command takes: the pane's "exclude these" is one Undo step for up to
/// this many of the features a row lists. Kept where the command stays near 100 ms on the window's
/// thread: a million took 380 ms into an empty table and 420 ms into one of a million (release
/// build, 2026-12-21); this many, 96–105 ms and 106–116 ms.
pub const MAX_FINGERPRINTS: usize = 250_000;

fn kind(p: &Value) -> Result<Kind, String> {
    let id = p
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| ErrorCode::MissingParameter.message("kind is required: the row's kind, \"geometry-invalid\""))?;
    match AttentionKind::from_id(id) {
        Some(AttentionKind::GeometryInvalid) => Ok(Kind::GeometryInvalid),
        _ => Err(ErrorCode::InvalidParameter
            .message(format!("kind must be \"geometry-invalid\", the only kind whose features can be excluded, not '{id}'"))),
    }
}

fn scope(p: &Value) -> Result<Scope, String> {
    let id = p
        .get("scope")
        .and_then(Value::as_str)
        .ok_or_else(|| ErrorCode::MissingParameter.message("scope is required: \"feature\" or \"layer\""))?;
    Scope::from_id(id).ok_or_else(|| ErrorCode::InvalidParameter.message(format!("scope must be \"feature\" or \"layer\", not '{id}'")))
}

/// The fingerprints `p` gives, sorted, each once; `None` when it gives none.
fn fingerprints(p: &Value) -> Result<Option<Vec<Fingerprint>>, String> {
    let list = match p.get("fingerprints") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Array(list)) => list,
        Some(_) => {
            return Err(ErrorCode::InvalidParameter.message("fingerprints must be a list of features' fingerprints, from their subjects"));
        }
    };
    if list.is_empty() {
        return Err(ErrorCode::InvalidParameter.message("fingerprints is empty: give at least one feature's fingerprint"));
    }
    if list.len() > MAX_FINGERPRINTS {
        return Err(ErrorCode::InvalidParameter.message(format!(
            "fingerprints lists {}; one command takes at most {}",
            thousands(list.len()),
            thousands(MAX_FINGERPRINTS)
        )));
    }
    let mut out = Vec::new();
    out.try_reserve_exact(list.len()).map_err(|_| "not enough memory for the fingerprints".to_string())?;
    for item in list {
        let text = item.as_str().ok_or_else(|| ErrorCode::InvalidParameter.message("each fingerprint is text: 32 hexadecimal digits"))?;
        out.push(text.parse::<Fingerprint>().map_err(|e| ErrorCode::InvalidParameter.message(e))?);
    }
    out.sort_unstable();
    out.dedup();
    Ok(Some(out))
}

/// The active map's layer `p` names, which must hold features.
pub(crate) fn vector_layer(s: &Session, p: &Value) -> Result<u32, String> {
    let id = s.layer_id(p)?;
    let layer = s.map().layer(id).ok_or("no such layer")?;
    if layer.raster.is_some() {
        return Err(ErrorCode::InvalidParameter.message(format!("{} is a raster layer: only features can be excluded", layer.name)));
    }
    Ok(id)
}

/// What an `attention.exclude` asks for: its kind, scope, reason and the shapes it names, each once.
/// The Assistant's approval card reads them here too, so it never asks about one the command
/// refuses.
pub(crate) fn asked(p: &Value) -> Result<(Kind, Scope, String, Option<Vec<Fingerprint>>), String> {
    let kind = kind(p)?;
    let scope = scope(p)?;
    let reason = match p.get("reason") {
        Some(Value::String(r)) => {
            rustgis_map::exclusions::checked_reason(r).map_err(|e| ErrorCode::InvalidParameter.message(e))?.to_string()
        }
        None | Some(Value::Null) => {
            return Err(ErrorCode::MissingParameter.message("reason is required: say why these are fine, in a few words"));
        }
        Some(_) => return Err(ErrorCode::InvalidParameter.message("reason must be text")),
    };
    let fingerprints = fingerprints(p)?;
    match (scope, &fingerprints) {
        (Scope::Feature, None) => {
            Err(ErrorCode::MissingParameter.message("fingerprints is required for scope \"feature\": the features' fingerprints"))
        }
        (Scope::Layer, Some(_)) => {
            Err(ErrorCode::InvalidParameter.message("fingerprints is for scope \"feature\": scope \"layer\" excludes every feature"))
        }
        _ => Ok((kind, scope, reason, fingerprints)),
    }
}

/// `attention.exclude`: excludes features of a layer by their fingerprints, or the whole layer,
/// from a kind, with a reason. One Undo step. Fingerprints the latest check didn't flag are kept
/// too (an earlier check, or one to come, may), and the result says how many matched.
/// Runs on the window's thread: it mutates the live layer's exclusion table in place as one atomic
/// Undo step (no background command registry handles layer-metadata edits) and reads no feature
/// geometries, attributes, or files. Its work is bounded by [`MAX_FINGERPRINTS`] (parsing, sorting,
/// and merging the fingerprints given, plus a lookup per flagged feature).
pub(crate) fn exclude(s: &mut Session, p: &Value) -> CmdResult {
    let (kind, scope, reason, fingerprints) = asked(p)?;
    let id = vector_layer(s, p)?;
    let (matched, checked) = {
        let layer = s.map().layer(id).ok_or("no such layer")?;
        let instance = layer.instance_id();
        match geometry::checked(&s.project, &s.geometry_checks, s.opened).find(|row| row.layer.instance_id() == instance) {
            // The whole layer covers every feature the check flagged.
            Some(row) => (Some(fingerprints.as_deref().map_or(row.count() + row.excluded(), |f| row.matching(f))), true),
            None => (None, geometry::was_checked(&s.geometry_checks, layer, s.opened)),
        }
    };
    let layer = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    let changed = match (scope, &fingerprints) {
        (Scope::Feature, Some(f)) => layer.exclusions.exclude_features(kind, f, &reason),
        (Scope::Layer, None) => layer.exclusions.exclude_layer(kind, &reason),
        // [`asked`] refuses these; never a whole layer for want of fingerprints.
        (Scope::Feature, None) | (Scope::Layer, Some(_)) => {
            return Err(ErrorCode::InvalidParameter.message("scope \"feature\" takes fingerprints, and scope \"layer\" none"));
        }
    }
    .map_err(|e| ErrorCode::InvalidParameter.message(e))?;
    if changed.added == 0 && changed.reworded == 0 {
        let what = match scope {
            Scope::Feature => "these features are",
            Scope::Layer => "the layer is",
        };
        return Err(format!("nothing to exclude: {what} already excluded from {} with that reason", kind.id()));
    }
    let given = fingerprints.as_ref().map_or(0, Vec::len);
    Ok(json!({
        "excluded": changed.added,
        "reworded": changed.reworded,
        "flagged": matched.unwrap_or(0),
        "notFlagged": if checked { json!(given.saturating_sub(matched.unwrap_or(0))) } else { Value::Null },
    }))
}

/// `attention.include`: takes back exclusions: features by their fingerprints or reason, or the
/// whole layer's. One Undo step. Refused when it would take back none.
/// Runs on the window's thread: it mutates the live layer's exclusion table in place as one atomic
/// Undo step (no background command registry handles layer-metadata edits), reads no features or
/// files, and takes one pass over the layer's exclusions.
pub(crate) fn include(s: &mut Session, p: &Value) -> CmdResult {
    let kind = kind(p)?;
    let scope = scope(p)?;
    let fingerprints = fingerprints(p)?;
    let reason = match p.get("reason") {
        None | Some(Value::Null) => None,
        // Blank, as a form sends it empty: no reason to filter by.
        Some(Value::String(r)) => Some(r.trim().to_string()).filter(|r| !r.is_empty()),
        Some(_) => return Err(ErrorCode::InvalidParameter.message("reason must be text")),
    };
    let id = vector_layer(s, p)?;
    let layer = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    let name = layer.name.clone();
    let changed = match scope {
        Scope::Feature => {
            if fingerprints.is_none() && reason.is_none() {
                return Err(ErrorCode::MissingParameter
                    .message("fingerprints or reason is required for scope \"feature\": which features to take back"));
            }
            layer.exclusions.include_features(kind, fingerprints.as_deref(), reason.as_deref())
        }
        Scope::Layer => {
            if fingerprints.is_some() || reason.is_some() {
                return Err(ErrorCode::InvalidParameter
                    .message("scope \"layer\" takes back the whole layer's exclusion: give no fingerprints or reason"));
            }
            layer.exclusions.include_layer(kind)
        }
    };
    if changed.removed == 0 {
        return Err(format!("nothing to include: {name} has no such exclusion from {}", kind.id()));
    }
    Ok(json!({"included": changed.removed}))
}

/// One group of a layer's exclusions, as `attention.exclusions` and the pane list them.
pub struct ExclusionGroup<'a> {
    pub map: &'a rustgis_map::Map,
    pub layer: &'a Layer,
    pub kind: Kind,
    pub scope: Scope,
    pub reason: &'a str,
    /// The features it excludes that the layer's latest check flagged, or, until the whole layer
    /// is checked since the project opened (`flagged` is `None`), the shapes it excludes: features
    /// with the same shape share one, and which features have them isn't known until a check reads
    /// them all. 1 for the whole layer.
    pub count: usize,
    /// How many features the layer's latest check flagged that it covers; `None` when the layer
    /// wasn't checked since the project opened or, for features, not all of it was.
    pub flagged: Option<usize>,
    /// Checks since the project opened read only some of the layer's features.
    pub partly_checked: bool,
    map_name_taken: bool,
}

impl ExclusionGroup<'_> {
    /// The command that takes the group back, bound to its layer; none while its map can't be told
    /// apart from an earlier one of the same name.
    pub fn include(&self) -> Option<(&'static str, Value)> {
        if self.map_name_taken {
            return None;
        }
        let params = match self.scope {
            Scope::Feature => json!({"layer": self.layer.id, "kind": self.kind.id(), "scope": "feature", "reason": self.reason}),
            Scope::Layer => json!({"layer": self.layer.id, "kind": self.kind.id(), "scope": "layer"}),
        };
        Some(("attention.include", params))
    }

    fn row(&self) -> Value {
        let actions: Vec<Value> = self.include().into_iter().map(|(cmd, params)| json!({"cmd": cmd, "params": params})).collect();
        json!({
            "map": self.map.name,
            "subject": Subject::Layer { id: self.layer.id },
            "kind": self.kind.id(),
            "scope": self.scope.id(),
            "reason": self.reason,
            "count": self.count,
            "flagged": self.flagged,
            "status": "applied",
            "actions": actions,
        })
    }
}

/// Every group of exclusions in the project, layer by layer. Visits each layer's exclusions and,
/// for a layer checked this session, a lookup per flagged feature.
pub fn groups<'a>(s: &'a Session) -> Vec<ExclusionGroup<'a>> {
    let mut out = Vec::new();
    let checked: HashMap<u64, geometry::GeometryAttention<'a>> = geometry::checked(&s.project, &s.geometry_checks, s.opened)
        .filter(|row| !row.layer.exclusions.is_empty())
        .map(|row| (row.layer.instance_id(), row))
        .collect();
    for (i, map) in s.project.maps.iter().enumerate() {
        for layer in map.layers.iter().filter(|layer| !layer.exclusions.is_empty()) {
            let row = checked.get(&layer.instance_id());
            let by_reason = row.map(geometry::GeometryAttention::excluded_by_feature_reason);
            let was_checked = row.is_some() || geometry::was_checked(&s.geometry_checks, layer, s.opened);
            let partly_checked = was_checked && !geometry::whole_checked(&s.geometry_checks, layer, s.opened);
            for group in layer.exclusions.groups() {
                let flagged = match (&by_reason, group.scope) {
                    // The whole layer covers every flagged feature not excluded by itself too.
                    (Some(_), Scope::Layer) => row.map(|row| row.excluded()),
                    (_, Scope::Feature) if partly_checked => None,
                    (Some(by), Scope::Feature) => Some(by.get(group.reason).copied().unwrap_or(0)),
                    (None, _) => was_checked.then_some(0),
                };
                out.push(ExclusionGroup {
                    map,
                    layer,
                    kind: group.kind,
                    scope: group.scope,
                    reason: group.reason,
                    count: match group.scope {
                        Scope::Feature => flagged.unwrap_or(group.count),
                        Scope::Layer => group.count,
                    },
                    flagged,
                    partly_checked,
                    map_name_taken: name_taken(&s.project, i, map),
                });
            }
        }
    }
    out
}

/// `attention.exclusions`: the project's exclusions, grouped per layer, kind, scope and reason,
/// with what the latest check flagged of them, and what this version keeps but can't use.
pub(crate) fn list(s: &mut Session, p: &Value) -> CmdResult {
    let only = match p.get("layer") {
        None | Some(Value::Null) => None,
        Some(_) => {
            let id = s.layer_id(p)?;
            Some(s.map().layer(id).ok_or("no such layer")?.instance_id())
        }
    };
    let mut rows: Vec<Value> =
        groups(s).iter().filter(|g| only.is_none_or(|i| g.layer.instance_id() == i)).map(ExclusionGroup::row).collect();
    for map in &s.project.maps {
        for layer in map.layers.iter().filter(|l| only.is_none_or(|i| l.instance_id() == i)) {
            for kept in layer.exclusions.unused() {
                let text = |key: &str| kept.get(key).and_then(Value::as_str).map(str::to_string);
                rows.push(json!({
                    "map": map.name,
                    "subject": Subject::Layer { id: layer.id },
                    "kind": text("kind"),
                    "scope": text("scope"),
                    "reason": text("reason"),
                    "status": "unused",
                    "actions": [],
                }));
            }
        }
    }
    Ok(Value::Array(rows))
}

/// What reading a project's, map's, layer's, or group's layers says of their exclusions: entries
/// kept but not used (from a newer RustGIS, or damaged), once (until [`Layer::clear_read_counts`]),
/// with a `dropped.exclusion` loss code, count, and the first few layers.
pub(crate) fn read_notices<'a>(
    layers: impl IntoIterator<Item = &'a Layer>,
) -> Option<(rustgis_data::loss::LossCode, crate::notice_text::NoticeText)> {
    let (mut n, mut names) = (0usize, Vec::new());
    for layer in layers {
        let unused = layer.exclusions.unread();
        if unused > 0 {
            n += unused;
            names.push(layer.name.as_str());
        }
    }
    if n == 0 {
        return None;
    }
    let mut layers = names.iter().take(3).copied().collect::<Vec<_>>().join(", ");
    if names.len() > 3 {
        layers.push_str(&format!(" and {} more", names.len() - 3));
    }
    let exclusions = if n == 1 { "1 exclusion".to_string() } else { format!("{n} exclusions") };
    let text = format!(
        "{exclusions} from Needs attention this version can't use (from a newer RustGIS, or damaged): not applied, and kept unchanged when the project is saved: {layers}"
    );
    Some((rustgis_data::loss::LossCode::DroppedExclusion, text.into()))
}

#[cfg(test)]
mod tests {
    use crate::{Project, Session};
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_geom::Coord;
    use serde_json::{Value, json};

    fn ring(points: &[(f64, f64)]) -> Geometry {
        Geometry::Polygon(vec![vec![points.iter().map(|&(x, y)| Coord::new(x, y)).collect()]])
    }

    /// A ring that crosses itself, `at` degrees east.
    fn bowtie(at: f64) -> Geometry {
        ring(&[(at, 0.0), (at + 1.0, 1.0), (at + 1.0, 0.0), (at, 1.0), (at, 0.0)])
    }

    fn square(at: f64) -> Geometry {
        ring(&[(at, 0.0), (at + 1.0, 0.0), (at + 1.0, 1.0), (at, 1.0), (at, 0.0)])
    }

    /// "Parcels": `n` bowties and a square, checked.
    fn checked(n: usize) -> Session {
        let mut s = Session::new(Project::default());
        let mut ds = Dataset::new("Parcels", GeometryType::Polygon, vec![Field::new("n", FieldType::Integer)]);
        for i in 0..n {
            ds.push(Some(bowtie(i as f64 * 2.0)), vec![V::Int(i as i64)]);
        }
        ds.push(Some(square(-4.0)), vec![V::Int(-1)]);
        crate::cmd::layer::add_dataset(&mut s, ds);
        check(&mut s);
        s
    }

    fn check(s: &mut Session) {
        s.run("gp.run", &json!({"tool": "checkGeometry", "params": {"input": "Parcels"}})).unwrap();
    }

    fn rows(s: &mut Session) -> Vec<Value> {
        s.run("project.needsAttention", &Value::Null).unwrap().as_array().unwrap().clone()
    }

    /// The fingerprints of the features listed, in the order checked.
    fn fingerprints(s: &mut Session, excluded: bool) -> Vec<Value> {
        let page = s.run("attention.features", &json!({"layer": "Parcels", "kind": "geometry-invalid", "excluded": excluded})).unwrap();
        page["features"].as_array().unwrap().iter().map(|f| f["subject"]["fingerprint"].clone()).collect()
    }

    /// The saved layer named Parcels.
    fn parcels(saved: &mut Value) -> &mut Value {
        let layers = saved["maps"].as_array_mut().unwrap().iter_mut().flat_map(|m| m["layers"].as_array_mut().unwrap().iter_mut());
        layers.into_iter().find(|l| l["name"] == "Parcels").unwrap()
    }

    fn exclude(s: &mut Session, fingerprints: &[Value], reason: &str) -> Value {
        let p = json!({"layer": "Parcels", "kind": "geometry-invalid", "scope": "feature", "fingerprints": fingerprints, "reason": reason});
        s.run("attention.exclude", &p).unwrap()
    }

    #[test]
    fn excluded_features_leave_the_count_and_undo_brings_them_back() {
        let mut s = checked(5);
        let all = fingerprints(&mut s, false);
        let done = exclude(&mut s, &all[..2], "drawn this way on purpose");
        assert_eq!(done, json!({"excluded": 2, "reworded": 0, "flagged": 2, "notFlagged": 0}));
        // The same again changes nothing: refused, with no Undo step and the project as it was.
        let (depth, state) = (s.undo_depth(), s.state());
        let again = json!({"layer": "Parcels", "kind": "geometry-invalid", "scope": "feature", "fingerprints": all[..2], "reason": "drawn this way on purpose"});
        assert!(s.run("attention.exclude", &again).unwrap_err().contains("nothing to exclude"));
        assert_eq!((s.undo_depth(), s.state()), (depth, state));
        let row = &rows(&mut s)[0];
        assert_eq!((row["count"].clone(), row["excluded"].clone()), (json!(3), json!(2)));
        assert_eq!(row["cause"], "3 features have invalid geometry.");
        assert_eq!(row["details"]["problems"], json!({"self_intersection": 3}));
        assert_eq!(crate::attention::count(&s), 1);
        // Listed: those left by default, the excluded ones on request, with their reason.
        assert_eq!(fingerprints(&mut s, false), all[2..].to_vec());
        let page = s.run("attention.features", &json!({"layer": "Parcels", "kind": "geometry-invalid", "excluded": true})).unwrap();
        assert_eq!((page["count"].clone(), page["excluded"].clone()), (json!(3), json!(2)));
        let first = &page["features"][0];
        assert_eq!(first["reason"], "drawn this way on purpose");
        let include = first["actions"].as_array().unwrap().iter().find(|a| a["cmd"] == "attention.include").unwrap();
        assert_eq!(include["params"]["fingerprints"], json!([all[0]]));
        // Select flagged takes only those left.
        s.run("attention.select", &json!({"layer": "Parcels", "kind": "geometry-invalid"})).unwrap();
        assert_eq!(s.map().layer_by_name("Parcels").unwrap().selection.len(), 3);
        // One Undo step.
        s.run("edit.undo", &Value::Null).unwrap();
        s.run("edit.undo", &Value::Null).unwrap();
        assert_eq!((rows(&mut s)[0]["count"].clone(), rows(&mut s)[0]["excluded"].clone()), (json!(5), json!(0)));
        s.run("edit.redo", &Value::Null).unwrap();
        assert_eq!(rows(&mut s)[0]["count"], 3);
        // Everything excluded: the row goes, and so does the badge's count.
        exclude(&mut s, &all[2..], "checked on site");
        assert!(rows(&mut s).is_empty());
        assert_eq!(crate::attention::count(&s), 0);
        let refused = s.run("attention.features", &json!({"layer": "Parcels", "kind": "geometry-invalid"})).unwrap_err();
        assert!(refused.contains("every feature Check Geometry flagged is excluded"), "{refused}");
        assert_eq!(fingerprints(&mut s, true).len(), 5);
        // An excluded feature's own actions still find it, with nothing left to attend to.
        let page = s.run("attention.features", &json!({"layer": "Parcels", "kind": "geometry-invalid", "excluded": true})).unwrap();
        for cmd in ["attention.zoomTo", "attention.select"] {
            let action = page["features"][0]["actions"].as_array().unwrap().iter().find(|a| a["cmd"] == cmd).unwrap().clone();
            s.run(cmd, &action["params"]).unwrap_or_else(|e| panic!("{cmd}: {e}"));
        }
        assert_eq!(s.map().layer_by_name("Parcels").unwrap().selection.len(), 1);
        // Select flagged, with no fingerprint, still leaves the excluded out.
        assert!(s.run("attention.select", &json!({"layer": "Parcels", "kind": "geometry-invalid"})).is_err());
        let groups = s.run("attention.exclusions", &Value::Null).unwrap();
        let counts: Vec<_> =
            groups.as_array().unwrap().iter().map(|g| (g["reason"].clone(), g["count"].clone(), g["flagged"].clone())).collect();
        assert_eq!(counts, vec![(json!("drawn this way on purpose"), json!(2), json!(2)), (json!("checked on site"), json!(3), json!(3))]);
    }

    #[test]
    fn include_takes_back_by_fingerprint_or_reason_and_refuses_none() {
        let mut s = checked(4);
        let all = fingerprints(&mut s, false);
        exclude(&mut s, &all[..1], "one");
        exclude(&mut s, &all[1..3], "two");
        let p = json!({"layer": "Parcels", "kind": "geometry-invalid", "scope": "feature", "reason": "two"});
        assert_eq!(s.run("attention.include", &p).unwrap(), json!({"included": 2}));
        assert_eq!(rows(&mut s)[0]["count"], 3);
        let p = json!({"layer": "Parcels", "kind": "geometry-invalid", "scope": "feature", "fingerprints": [all[0]]});
        assert_eq!(s.run("attention.include", &p).unwrap(), json!({"included": 1}));
        assert!(s.run("attention.include", &p).unwrap_err().contains("nothing to include"));
        let p = json!({"layer": "Parcels", "kind": "geometry-invalid", "scope": "feature"});
        assert!(s.run("attention.include", &p).unwrap_err().contains("fingerprints or reason is required"));
        assert!(s.map().layer_by_name("Parcels").unwrap().exclusions.is_empty());

        // A blank reason filters nothing: the fingerprints alone say which.
        exclude(&mut s, &all[..1], "again");
        for blank in ["", "   "] {
            let p = json!({"layer": "Parcels", "kind": "geometry-invalid", "scope": "feature", "fingerprints": [all[0]], "reason": blank});
            assert_eq!(s.run("attention.include", &p).unwrap(), json!({"included": 1}), "{blank:?}");
            exclude(&mut s, &all[..1], "again");
        }
        let p = json!({"layer": "Parcels", "kind": "geometry-invalid", "scope": "layer", "reason": " "});
        assert!(s.run("attention.include", &p).unwrap_err().contains("nothing to include"), "a blank reason is none for the layer too");
    }

    #[test]
    fn a_reason_is_required_and_the_parameters_are_checked() {
        let mut s = checked(2);
        let all = fingerprints(&mut s, false);
        let base = json!({"layer": "Parcels", "kind": "geometry-invalid", "scope": "feature", "fingerprints": [all[0]]});
        let with = |key: &str, value: Value| {
            let mut p = base.clone();
            p[key] = value;
            p
        };
        for (p, says) in [
            (base.clone(), "reason is required"),
            (with("reason", json!("   ")), "reason is required"),
            (with("reason", json!("x".repeat(501))), "at most 500"),
            (with("reason", json!(7)), "reason must be text"),
            (with("kind", json!("source-unreadable")), "kind must be \"geometry-invalid\""),
            (with("scope", json!("region")), "scope must be"),
            (json!({"layer": "Parcels", "kind": "geometry-invalid", "scope": "feature", "reason": "fine"}), "fingerprints is required"),
            (
                json!({"layer": "Parcels", "kind": "geometry-invalid", "scope": "feature", "fingerprints": [], "reason": "fine"}),
                "fingerprints is empty",
            ),
            (
                json!({"layer": "Parcels", "kind": "geometry-invalid", "scope": "feature", "fingerprints": ["xyz"], "reason": "fine"}),
                "32 hexadecimal digits",
            ),
            (
                json!({"layer": "Parcels", "kind": "geometry-invalid", "scope": "layer", "fingerprints": [all[0]], "reason": "fine"}),
                "fingerprints is for scope \"feature\"",
            ),
        ] {
            let error = s.run("attention.exclude", &p).unwrap_err();
            assert!(error.contains(says), "{p}: {error}");
        }
        assert!(s.map().layer_by_name("Parcels").unwrap().exclusions.is_empty());
        // A fingerprint the check didn't flag is kept too, and said.
        let other = rustgis_data::subject::Fingerprint::of_geometry(Some(&square(50.0)));
        let done = exclude(&mut s, &[json!(other)], "for a later check");
        assert_eq!((done["flagged"].clone(), done["notFlagged"].clone()), (json!(0), json!(1)));
    }

    /// Every flagged feature excluded, then an edit: the row stays, as needing rechecking with
    /// nothing counted but what is excluded, counted by the badge, and Check again tells.
    #[test]
    fn a_changed_layer_with_every_flagged_feature_excluded_still_needs_rechecking() {
        let mut s = checked(2);
        let all = fingerprints(&mut s, false);
        exclude(&mut s, &all, "surveyed");
        assert!(rows(&mut s).is_empty());
        s.run("edit.enable", &json!({"on": true})).unwrap();
        // The square, made to cross itself.
        let crossed = json!({"type": "Polygon", "coordinates": [[[-4.0, 0.0], [-3.0, 1.0], [-3.0, 0.0], [-4.0, 1.0], [-4.0, 0.0]]]});
        s.run("edit.setGeometry", &json!({"layer": "Parcels", "row": 2, "geometry": crossed})).unwrap();
        let row = &rows(&mut s)[0];
        assert_eq!((row["status"].clone(), row["count"].clone(), row["excluded"].clone()), (json!("needs-rechecking"), json!(0), json!(2)));
        assert!(row["cause"].as_str().unwrap().starts_with("The 2 features the check flagged are excluded"), "{}", row["cause"]);
        let tools: Vec<_> = row["actions"].as_array().unwrap().iter().map(|a| a["params"]["tool"].clone()).collect();
        assert_eq!(tools, vec![json!("checkGeometry")], "Check again alone");
        assert_eq!(crate::attention::count(&s), 1, "counted as a row needing rechecking");
        s.run(row["actions"][0]["cmd"].as_str().unwrap(), &row["actions"][0]["params"]).unwrap();
        let row = &rows(&mut s)[0];
        assert_eq!((row["status"].clone(), row["count"].clone(), row["excluded"].clone()), (json!("open"), json!(1), json!(2)));
        // Excluded whole, a change brings no row back.
        s.run("attention.exclude", &json!({"layer": "Parcels", "kind": "geometry-invalid", "scope": "layer", "reason": "a sketch"}))
            .unwrap();
        let moved = json!({"type": "Polygon", "coordinates": [[[-5.0, 0.0], [-4.0, 1.0], [-4.0, 0.0], [-5.0, 1.0], [-5.0, 0.0]]]});
        s.run("edit.setGeometry", &json!({"layer": "Parcels", "row": 2, "geometry": moved})).unwrap();
        assert!(rows(&mut s).is_empty());
    }

    #[test]
    fn a_layer_excluded_whole_has_no_row_until_it_is_included() {
        let mut s = checked(3);
        let all = fingerprints(&mut s, false);
        // A feature excluded by itself for the same words the layer is.
        exclude(&mut s, &all[..1], "a sketch layer");
        let p = json!({"layer": "Parcels", "kind": "geometry-invalid", "scope": "layer", "reason": "a sketch layer"});
        let done = s.run("attention.exclude", &p).unwrap();
        assert_eq!((done["excluded"].clone(), done["flagged"].clone()), (json!(1), json!(3)), "what the check flagged");
        assert!(rows(&mut s).is_empty());
        // The same again changes nothing, and says so.
        assert!(s.run("attention.exclude", &p).unwrap_err().contains("nothing to exclude"));
        let groups = s.run("attention.exclusions", &json!({"layer": "Parcels"})).unwrap();
        let flagged: Vec<_> = groups.as_array().unwrap().iter().map(|g| (g["scope"].clone(), g["flagged"].clone())).collect();
        assert_eq!(flagged, vec![(json!("layer"), json!(3)), (json!("feature"), json!(1))], "each group's own");
        s.run(groups[0]["actions"][0]["cmd"].as_str().unwrap(), &groups[0]["actions"][0]["params"]).unwrap();
        assert_eq!(rows(&mut s)[0]["count"], 2);
    }

    /// Saved with the project and opened again: not checked until Check again, which applies them;
    /// an edited feature's new shape isn't excluded.
    #[test]
    fn saved_exclusions_reopen_not_checked_then_apply_to_the_next_check() {
        let mut s = checked(3);
        let all = fingerprints(&mut s, false);
        exclude(&mut s, &all[..2], "surveyed");
        let text = serde_json::to_string(&s.project).unwrap();
        let mut saved: Value = serde_json::from_str(&text).unwrap();
        assert!(saved["requires"].as_array().unwrap().contains(&json!("attention-exclusions")));
        let entry = &parcels(&mut saved)["exclusions"][0];
        assert_eq!(
            (entry["kind"].clone(), entry["scope"].clone(), entry["fp_version"].clone()),
            (json!("geometry-invalid"), json!("feature"), json!(1))
        );
        let mut s = Session::new(Project::default());
        s.run("project.openText", &json!({"text": text})).unwrap();
        let row = &rows(&mut s)[0];
        assert_eq!((row["status"].clone(), row["count"].clone(), row["excluded"].clone()), (json!("not-checked"), json!(0), json!(2)));
        assert_eq!(row["actions"][0]["params"]["tool"], "checkGeometry");
        assert_eq!(crate::attention::count(&s), 0, "not checked isn't counted");
        s.run(row["actions"][0]["cmd"].as_str().unwrap(), &row["actions"][0]["params"]).unwrap();
        let row = &rows(&mut s)[0];
        assert_eq!((row["status"].clone(), row["count"].clone(), row["excluded"].clone()), (json!("open"), json!(1), json!(2)));
        // The first excluded feature's shape changes: the next check flags it again.
        s.run("edit.enable", &json!({"on": true})).unwrap();
        let moved = json!({"type": "Polygon", "coordinates": [[[0.0, 0.0], [1.0, 2.0], [1.0, 0.0], [0.0, 2.0], [0.0, 0.0]]]});
        s.run("edit.setGeometry", &json!({"layer": "Parcels", "row": 0, "geometry": moved})).unwrap();
        check(&mut s);
        let row = &rows(&mut s)[0];
        assert_eq!((row["count"].clone(), row["excluded"].clone()), (json!(2), json!(1)));
    }

    /// Two flagged features with the same shape share one fingerprint: a group counts both, as the
    /// row's `excluded` does, and counts the one shape once the project is reopened unchecked.
    #[test]
    fn a_group_counts_features_and_shapes_when_not_checked() {
        let mut s = Session::new(Project::default());
        let mut ds = Dataset::new("Parcels", GeometryType::Polygon, vec![Field::new("n", FieldType::Integer)]);
        for (i, at) in [0.0, 0.0, 4.0].into_iter().enumerate() {
            ds.push(Some(bowtie(at)), vec![V::Int(i as i64)]);
        }
        crate::cmd::layer::add_dataset(&mut s, ds);
        check(&mut s);
        let all = fingerprints(&mut s, false);
        assert_eq!(all[0], all[1], "the same shape");
        exclude(&mut s, &all[..1], "surveyed");
        let row = &rows(&mut s)[0];
        assert_eq!((row["count"].clone(), row["excluded"].clone()), (json!(1), json!(2)));
        let group = &s.run("attention.exclusions", &Value::Null).unwrap()[0];
        assert_eq!((group["count"].clone(), group["flagged"].clone()), (json!(2), json!(2)), "features, as the row");
        let layer = s.map().layer_by_name("Parcels").unwrap();
        let counted = crate::attention::geometry::excluded_features(&s.geometry_checks, layer, s.opened);
        assert_eq!(counted, crate::attention::geometry::ExcludedFeatures::Features(2));
        // Reopened, not checked: one shape, said as one.
        let text = serde_json::to_string(&s.project).unwrap();
        let mut s = Session::new(Project::default());
        s.run("project.openText", &json!({"text": text})).unwrap();
        let group = &s.run("attention.exclusions", &Value::Null).unwrap()[0];
        assert_eq!((group["count"].clone(), group["flagged"].clone()), (json!(1), Value::Null), "shapes");
        let row = &rows(&mut s)[0];
        assert_eq!((row["status"].clone(), row["excluded"].clone()), (json!("not-checked"), json!(1)));
        assert!(row["cause"].as_str().unwrap().contains("1 shape is excluded"), "{}", row["cause"]);
        let layer = s.map().layer_by_name("Parcels").unwrap();
        let counted = crate::attention::geometry::excluded_features(&s.geometry_checks, layer, s.opened);
        assert_eq!(counted, crate::attention::geometry::ExcludedFeatures::Shapes(1));
        // Distinct shapes count the same either way.
        let mut s = checked(3);
        let all = fingerprints(&mut s, false);
        exclude(&mut s, &all, "surveyed");
        assert_eq!(s.run("attention.exclusions", &Value::Null).unwrap()[0]["count"], 3);
    }

    /// A check of only some features doesn't say which others have an excluded shape: exclusions
    /// are counted as shapes, those outside the check with them, until the whole layer is checked.
    #[test]
    fn a_check_of_a_selection_leaves_exclusions_counted_as_shapes() {
        let mut s = checked(3);
        let all = fingerprints(&mut s, false);
        exclude(&mut s, &all, "surveyed");
        let text = serde_json::to_string(&s.project).unwrap();
        let mut s = Session::new(Project::default());
        s.run("project.openText", &json!({"text": text})).unwrap();
        let counted = |s: &mut Session| {
            let group = s.run("attention.exclusions", &Value::Null).unwrap()[0].clone();
            let layer = s.map().layer_by_name("Parcels").unwrap();
            let heading = crate::attention::geometry::excluded_features(&s.geometry_checks, layer, s.opened);
            (group["count"].clone(), group["flagged"].clone(), heading)
        };
        s.run("select.rows", &json!({"layer": "Parcels", "rows": [0]})).unwrap();
        check(&mut s);
        assert_eq!(counted(&mut s), (json!(3), Value::Null, crate::attention::geometry::ExcludedFeatures::Shapes(3)));
        assert!(super::groups(&s)[0].partly_checked);
        s.run("select.clear", &json!({"layer": "Parcels"})).unwrap();
        check(&mut s);
        assert_eq!(counted(&mut s), (json!(3), json!(3), crate::attention::geometry::ExcludedFeatures::Features(3)));
        assert!(!super::groups(&s)[0].partly_checked);
    }

    /// What a newer RustGIS saved is kept as it was, never applied, and said once on opening.
    #[test]
    fn exclusions_this_version_cant_use_are_kept_and_said() {
        let mut s = checked(2);
        let all = fingerprints(&mut s, false);
        exclude(&mut s, &all[..1], "surveyed");
        let mut saved: Value = serde_json::to_value(&s.project).unwrap();
        let newer = json!([
            {"kind": "geometry-invalid", "scope": "feature", "reason": "fine", "fp_version": 2, "fingerprints": "AAAAAAAAAAAAAAAAAAAAAA=="},
            {"kind": "attribute-rule", "scope": "layer", "reason": "fine"},
        ]);
        let list = parcels(&mut saved)["exclusions"].as_array_mut().unwrap();
        list.extend(newer.as_array().unwrap().iter().cloned());
        let mut s = Session::new(Project::default());
        s.run("project.openText", &json!({"text": saved.to_string()})).unwrap();
        let said: Vec<_> = s.notices.iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedExclusion)).collect();
        assert_eq!(said.len(), 1, "{:?}", s.notices);
        assert!(said[0].text.starts_with("2 exclusions from Needs attention this version can't use"), "{}", said[0].text);
        // Taking read notices a second time (as recovery does) doesn't repeat the notice,
        // while unused entries stay intact for saving.
        assert!(s.project.take_read_notices(&[crate::project::ReadPart::Maps]).is_empty());
        let listed = s.run("attention.exclusions", &Value::Null).unwrap();
        assert_eq!(listed.as_array().unwrap().iter().filter(|g| g["status"] == "unused").count(), 2);
        // Saved again unchanged.
        let mut again: Value = serde_json::to_value(&s.project).unwrap();
        assert_eq!(parcels(&mut again)["exclusions"], parcels(&mut saved)["exclusions"]);
        // Only the usable one is applied, so the layer's row is still not checked with one excluded.
        assert_eq!(rows(&mut s)[0]["excluded"], 1);
        // Clean exclusions emit no loss notice.
        let mut clean = checked(2);
        let all = fingerprints(&mut clean, false);
        exclude(&mut clean, &all[..1], "surveyed");
        let clean_text = serde_json::to_string(&clean.project).unwrap();
        let mut reopened = Session::new(Project::default());
        reopened.run("project.openText", &json!({"text": clean_text})).unwrap();
        assert!(!reopened.notices.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedExclusion)));
    }

    /// A feature excluded both by itself and by the whole layer offers both Include actions so
    /// taking back the layer's exclusion doesn't leave the feature's own unreachable.
    #[test]
    fn feature_excluded_by_both_layer_and_itself_offers_both_include_actions() {
        let mut s = checked(2);
        let all = fingerprints(&mut s, false);
        exclude(&mut s, &all[..1], "feature reason");
        s.run("attention.exclude", &json!({"layer": "Parcels", "kind": "geometry-invalid", "scope": "layer", "reason": "layer reason"}))
            .unwrap();
        let page = s.run("attention.features", &json!({"layer": "Parcels", "kind": "geometry-invalid", "excluded": true})).unwrap();
        let actions = page["features"][0]["actions"].as_array().unwrap();
        let includes: Vec<_> = actions.iter().filter(|a| a["cmd"] == "attention.include").cloned().collect();
        assert_eq!(includes.len(), 2, "{actions:?}");
        assert_eq!(includes[0]["params"]["scope"], "layer");
        assert_eq!(includes[1]["params"]["scope"], "feature");
        assert_eq!(includes[1]["params"]["fingerprints"], json!([all[0]]));
        // Taking back the layer leaves the feature still excluded by its own reason; taking back
        // the feature action then brings it back into the open list.
        s.run("attention.include", &includes[0]["params"]).unwrap();
        assert_eq!(rows(&mut s)[0]["count"], 1);
        s.run("attention.include", &includes[1]["params"]).unwrap();
        assert_eq!(rows(&mut s)[0]["count"], 2);
    }

    /// Twin read routes (layer file, map file, and group file) report unusable exclusions with
    /// `dropped.exclusion` rather than staying silent, and keep clean imports silent.
    #[test]
    fn layer_map_and_group_files_report_unusable_exclusions() {
        let dir = std::env::temp_dir().join(format!("rustgis-excl-routes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let newer = json!({"kind": "geometry-invalid", "scope": "feature", "reason": "newer", "fp_version": 2, "fingerprints": "AAAAAAAAAAAAAAAAAAAAAA=="});
        let has_loss = |s: &Session, mark: u64| {
            s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedExclusion)).count()
        };

        // 1. Layer file (`layer.addLayerFile`).
        let mut s = checked(1);
        let lyr_path = dir.join("parcels.rgislyr");
        s.run("layer.save", &json!({"layer": "Parcels", "path": lyr_path.to_str().unwrap()})).unwrap();
        let mut lyr_json: Value = serde_json::from_str(&std::fs::read_to_string(&lyr_path).unwrap()).unwrap();
        lyr_json["exclusions"] = json!([newer]);
        std::fs::write(&lyr_path, serde_json::to_string(&lyr_json).unwrap()).unwrap();
        let mark = s.notice_mark();
        s.run("layer.addLayerFile", &json!({"path": lyr_path.to_str().unwrap()})).unwrap();
        assert_eq!(has_loss(&s, mark), 1, "layer file should emit dropped.exclusion");

        // 2. Group file (`layer.addLayerFile` with a group).
        let mut s = checked(1);
        s.run("group.add", &json!({"name": "G", "layers": ["Parcels"]})).unwrap();
        let grp_path = dir.join("group.rgislyr");
        s.run("layer.save", &json!({"group": "G", "path": grp_path.to_str().unwrap()})).unwrap();
        let mut grp_json: Value = serde_json::from_str(&std::fs::read_to_string(&grp_path).unwrap()).unwrap();
        grp_json["layers"][0]["exclusions"] = json!([newer]);
        std::fs::write(&grp_path, serde_json::to_string(&grp_json).unwrap()).unwrap();
        let mark = s.notice_mark();
        s.run("layer.addLayerFile", &json!({"path": grp_path.to_str().unwrap()})).unwrap();
        assert_eq!(has_loss(&s, mark), 1, "group file should emit dropped.exclusion");

        // 3. Map file (`map.import`).
        let mut s = checked(1);
        let map_path = dir.join("map.rgismap");
        s.run("map.save", &json!({"path": map_path.to_str().unwrap()})).unwrap();
        let mut map_json: Value = serde_json::from_str(&std::fs::read_to_string(&map_path).unwrap()).unwrap();
        map_json["layers"][0]["exclusions"] = json!([newer]);
        std::fs::write(&map_path, serde_json::to_string(&map_json).unwrap()).unwrap();
        let mark = s.notice_mark();
        s.run("map.import", &json!({"path": map_path.to_str().unwrap()})).unwrap();
        assert_eq!(has_loss(&s, mark), 1, "map file should emit dropped.exclusion");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The schema fixture opens with its exclusions: two features excluded, and one group of a
    /// newer fingerprint version kept, unused, and said.
    #[test]
    fn the_exclusions_fixture_opens_with_them() {
        let text = include_str!("../../../../schema/fixtures/attention_exclusions.rgis");
        let mut s = Session::new(Project::default());
        s.run("project.openText", &json!({"text": text})).unwrap();
        let layer = &s.map().layers[0];
        assert_eq!(layer.exclusions.feature_count(rustgis_map::exclusions::Kind::GeometryInvalid), 2);
        assert_eq!(layer.exclusions.unused().len(), 1);
        assert!(s.notices.iter().any(|n| n.text.starts_with("1 exclusion from Needs attention this version can't use")));
        let saved = serde_json::to_value(&s.project).unwrap();
        assert_eq!(saved["requires"], json!(["attention-exclusions"]));
        let fixture: Value = serde_json::from_str(text).unwrap();
        assert_eq!(saved["maps"][0]["layers"][0]["exclusions"], fixture["maps"][0]["layers"][0]["exclusions"]);
        assert_eq!(rows(&mut s)[0]["status"], "not-checked");
    }

    /// A clean project has no `exclusions` and doesn't require the capability.
    #[test]
    fn a_layer_without_exclusions_saves_none() {
        let s = checked(1);
        let mut saved: Value = serde_json::to_value(&s.project).unwrap();
        assert!(parcels(&mut saved).get("exclusions").is_none());
        assert!(saved.get("requires").is_none_or(|r| !r.as_array().unwrap().contains(&json!("attention-exclusions"))));
    }
}
