//! What needs attention in a project: current conditions derived from layer state and the
//! session's geometry checks, each with something the user can do about it
//! (`project.needsAttention`, the Needs attention tab).

pub mod exclusions;
pub mod geometry;

use crate::{Project, Session, notice_text::NoticeText};
use rustgis_data::{error::ErrorCode, subject::Subject};
use rustgis_map::{Layer, Map};
use serde_json::{Value, json};

/// What a row needs attention for. The kind is the row's stable identity (resolution and
/// exclusions key on it with the subject), not an error code: it stays the same whatever the
/// cause, and the interface doesn't show its id. Each kind has an entry in the user guide's
/// Needs attention section, anchored by its id, with its meaning and what to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum AttentionKind {
    /// A layer's saved or linked source could not be read.
    SourceUnreadable,
    /// Check Geometry flagged features of a layer as invalid ([`geometry`]).
    GeometryInvalid,
}

/// The same explanation is available to the pane, to `project.needsAttention` and in the guide.
pub struct AttentionSpec {
    pub id: &'static str,
    pub meaning: &'static str,
    pub action: &'static str,
    /// What to do for a layer whose data comes from a database or service rather than a file,
    /// when the cause has no error code of its own. Empty for a kind that isn't about a source.
    pub connection_action: &'static str,
    /// What to do for a layer whose data was kept in the project or given without a path (a file
    /// opened in the browser), when the cause has no error code of its own. Empty for a kind that
    /// isn't about a source.
    pub kept_action: &'static str,
}

impl AttentionKind {
    pub const ALL: &'static [Self] = &[Self::SourceUnreadable, Self::GeometryInvalid];

    pub const fn spec(self) -> AttentionSpec {
        match self {
            Self::SourceUnreadable => AttentionSpec {
                id: "source-unreadable",
                meaning: "RustGIS couldn't read the file or table this layer's data comes from, so the layer stays in the project without its data.",
                action: "Use Repair Data Source… to point the layer at a readable copy of the data, or restore the file and open the project again.",
                connection_action: "Check that its database or service can be reached, then open the project again. If it needs a login, use Log In… on its connection in Data Sources.",
                kept_action: "Add the layer's data to the map again from its original file.",
            },
            Self::GeometryInvalid => AttentionSpec {
                id: "geometry-invalid",
                meaning: "Check Geometry found features in this layer whose shapes break the rules for valid geometry, such as a ring that crosses itself or isn't closed, or that it couldn't finish checking. Tools that read their shapes may give wrong results for them or leave them out.",
                action: "Use Repair Geometry on the layer, or edit the features listed, then run Check Geometry again to confirm they're fixed.",
                connection_action: "",
                kept_action: "",
            },
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|kind| kind.spec().id == id)
    }

    /// The kind's entry in the user guide.
    pub fn doc_url(self) -> String {
        format!("https://rustgis.app/user-guide/#{}", self.spec().id)
    }
}

/// A command bound to the layer whose source could not be read.
#[derive(Clone, Copy)]
pub enum SourceAction {
    Locate(u32),
    Select(u32),
}

impl SourceAction {
    pub fn command(self) -> &'static str {
        match self {
            Self::Locate(_) => "layer.repairSource",
            Self::Select(_) => "layer.select",
        }
    }

    pub fn params(self) -> Value {
        let (Self::Locate(id) | Self::Select(id)) = self;
        json!({"layer": id})
    }
}

/// One unavailable source, regardless of how many features or cells it would supply.
pub struct SourceAttention<'a> {
    pub map: &'a Map,
    pub layer: &'a Layer,
    failure: Failure<'a>,
    /// An earlier map has the same name, so `map.activate` can't reach this one.
    name_taken: bool,
}

impl SourceAttention<'_> {
    pub fn kind(&self) -> AttentionKind {
        AttentionKind::SourceUnreadable
    }

    pub fn actions(&self) -> impl Iterator<Item = SourceAction> {
        let id = self.layer.id;
        [self.layer.linked_file().map(|_| SourceAction::Locate(id)), Some(SourceAction::Select(id))].into_iter().flatten()
    }

    pub(crate) fn row(&self) -> Value {
        // A layer id is its map's own: run after activating the earlier map of this name, an
        // action would change that map's layer.
        let actions: Vec<_> =
            self.actions().filter(|_| !self.name_taken).map(|action| json!({"cmd": action.command(), "params": action.params()})).collect();
        let diagnostic = self.diagnostic();
        json!({
            "kind": self.kind().spec().id,
            "map": self.map.name,
            "subject": Subject::Layer { id: self.layer.id },
            "count": 1,
            "status": "open",
            "cause": diagnostic.cause.english(),
            "action": diagnostic.action,
            "guide": diagnostic.guide,
            "details": {
                "errorCode": diagnostic.error_code.map(|code| code.spec().id),
                "path": diagnostic.path,
                "error": diagnostic.error,
            },
            "actions": actions,
        })
    }

    pub fn diagnostic(&self) -> SourceDiagnostic {
        let Failure { path, error } = self.failure;
        let error_code = ErrorCode::from_message(error);
        let message = if error_code.is_some() { error.split_once("] ").map_or(error, |(_, text)| text) } else { error };
        let (summary, detail) = message.split_once("\n\n").unwrap_or((message, message));
        let summary = path.and_then(|path| summary.strip_prefix(path)?.strip_prefix(": ")).unwrap_or(summary).trim();
        let path = path.map(|path| Session::redacted(path).into_string());
        let file = path.as_deref().and_then(|path| path.rsplit(['/', '\\']).next()).filter(|name| !name.is_empty());
        let template = match (error_code, summary) {
            (Some(code), _) if code.file_cause().is_some() => code.file_cause(),
            (None, message) if message.starts_with("GeoTIFF: ") => Some("The file couldn't be read as a GeoTIFF: {file}"),
            _ => None,
        };
        // Without a file to name, the code's own words, not the system's.
        let system = error_code.filter(|code| code.says_system_message()).map(|code| code.spec().meaning);
        let cause = match (template, file, system) {
            (Some(template), Some(file), _) => NoticeText::format(template, [("file", file.to_string().into())]),
            (_, _, Some(meaning)) => NoticeText::term(meaning),
            _ if !summary.is_empty() => NoticeText::format("{cause}", [("cause", summary.to_string().into())]),
            _ => NoticeText::term("This layer’s data source could not be read."),
        };
        // The cause's code is more specific than the kind, so its advice and guide entry come first.
        let (action, guide) = match error_code {
            Some(code) => (code.spec().action, code.doc_url()),
            None => {
                let spec = self.kind().spec();
                let action = if self.layer.linked_file().is_some() {
                    spec.action
                } else if reads_elsewhere(self.layer) {
                    spec.connection_action
                } else {
                    spec.kept_action
                };
                (action, self.kind().doc_url())
            }
        };
        SourceDiagnostic {
            cause: cause.redacted(),
            action,
            guide,
            error_code,
            path,
            error: system_text(error_code, detail).map(|text| Session::redacted(&text).into_string()),
        }
    }
}

/// What a row says. The interface translates it; commands return it in English.
pub struct SourceDiagnostic {
    cause: NoticeText,
    /// What to do, in English: the cause's error code's action, else the kind's.
    pub action: &'static str,
    /// The guide entry for [`Self::action`]: the error code's, else the kind's.
    pub guide: String,
    pub error_code: Option<ErrorCode>,
    pub path: Option<String>,
    pub error: Option<String>,
}

impl SourceDiagnostic {
    pub fn translated_cause(&self, format: impl Fn(&str, &[(&str, &str)]) -> String) -> String {
        self.cause.render(&format)
    }
}

/// The system's words for Details, or none when they would only repeat the error code
/// ([`ErrorCode::says_system_message`]): a classified I/O failure is said by its code and path.
/// Otherwise the reader's message without the `i/o:` prefix and `(os error N)` suffix, which
/// History and Report a Problem keep.
fn system_text(code: Option<ErrorCode>, detail: &str) -> Option<String> {
    if code.is_some_and(ErrorCode::says_system_message) {
        return None;
    }
    let text = detail.trim().replace(": i/o: ", ": ");
    let mut text = text.strip_prefix("i/o: ").unwrap_or(&text).to_string();
    while let Some(start) = text.find(" (os error ") {
        let Some(len) = text.get(start..).and_then(|rest| rest.find(')')) else { break };
        text.replace_range(start..start + len + 1, "");
    }
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// Visits only layer metadata. No feature scan, file access or network work.
pub fn sources(project: &Project) -> impl Iterator<Item = SourceAttention<'_>> {
    project.maps.iter().enumerate().flat_map(move |(i, map)| {
        map.layers.iter().filter_map(move |layer| {
            let failure = source_failure(layer)?;
            Some(SourceAttention { map, layer, failure, name_taken: name_taken(project, i, map) })
        })
    })
}

/// Whether an earlier map than the `i`th has `map`'s name, so `map.activate` can't reach it.
fn name_taken(project: &Project, i: usize, map: &Map) -> bool {
    project.maps.iter().take(i).any(|earlier| earlier.name.eq_ignore_ascii_case(&map.name))
}

/// How many rows need attention, open and needs-rechecking rows alike: the count the Needs
/// attention tab shows. Not-checked rows ([`geometry::Unchecked`]) don't count (decision 18).
/// Visits only layer metadata, what the checks kept and the layers' exclusions.
pub fn count(session: &Session) -> usize {
    sources(&session.project).count() + geometry::rows(&session.project, &session.geometry_checks, session.opened).count()
}

/// `project.needsAttention`'s rows: unreadable sources, then the layers' geometry problems, then
/// the layers with excluded features not checked since the project opened.
pub(crate) fn rows(session: &Session) -> Vec<Value> {
    let (project, checks) = (&session.project, &session.geometry_checks);
    sources(project)
        .map(|source| source.row())
        .chain(geometry::rows(project, checks, session.opened).map(|row| row.row()))
        .chain(geometry::unchecked(project, checks, session.opened).map(|row| row.row()))
        .collect()
}

pub fn has_source_error(layer: &Layer) -> bool {
    source_failure(layer).is_some()
}

/// Whether a layer without a linked file reads its data from a database, a service or a web
/// address, rather than from a copy kept in the project.
fn reads_elsewhere(layer: &Layer) -> bool {
    if let Some(raster) = &layer.raster {
        return raster.embedded.is_none() && (raster.path.is_some() || raster.time_zarr.is_some());
    }
    layer.source.as_ref().is_some_and(|source| {
        source.embedded.is_none()
            && (source.path.is_some()
                || source.postgis.is_some()
                || source.mysql.is_some()
                || source.sqlserver.is_some()
                || source.gdal.is_some()
                || source.duckdb.is_some())
    })
}

#[derive(Clone, Copy)]
struct Failure<'a> {
    path: Option<&'a str>,
    error: &'a str,
}

fn source_failure(layer: &Layer) -> Option<Failure<'_>> {
    // A raster whose overview failed or was cancelled still draws its tiles: it was read.
    if layer.raster.as_ref().is_some_and(|raster| raster.drawing_grid().is_some()) {
        return None;
    }
    if let Some(raster) = &layer.raster
        && let Some(error) = raster.error.as_deref()
    {
        let path = layer.linked_file().or(raster.path.as_deref()).or(raster.file_name.as_deref());
        return Some(Failure { path, error });
    }
    let source = layer.source.as_ref()?;
    let error = source.error.as_deref()?;
    let path = source.linked_file().or(source.path.as_deref()).or(source.file_name.as_deref());
    Some(Failure { path, error })
}

#[cfg(test)]
mod tests {
    use crate::{Project, Session};
    use serde_json::{Value, json};

    #[test]
    fn needs_attention_is_empty_in_a_clean_project() {
        let mut session = Session::new(Project::default());
        assert_eq!(session.run("project.needsAttention", &Value::Null).unwrap(), json!([]));
        assert!(!session.can_undo());
        assert!(session.notices.is_empty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn needs_attention_tracks_missing_vector_and_raster_sources_after_repair() {
        let mut project: Value = serde_json::from_str(include_str!("../../../schema/fixtures/linked_geojson_order.rgis")).unwrap();
        let mut raster =
            serde_json::from_str::<Value>(include_str!("../../../schema/fixtures/ascii_grid_crs.rgis")).unwrap()["maps"][0]["layers"][0]
                .clone();
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema/fixtures");
        let vector_path = fixture.join("absent-attention-test.geojson");
        let raster_path = fixture.join("absent-attention-test.asc");
        project["maps"][0]["name"] = json!("Survey");
        project["maps"][0]["layers"][0]["source"]["path"] = json!(vector_path);
        raster["id"] = json!(2);
        raster["raster"]["embedded"] = Value::Null;
        raster["raster"]["path"] = json!(raster_path);
        let mut elevation_map = project["maps"][0].clone();
        elevation_map["name"] = json!("Elevation");
        elevation_map["layers"] = json!([raster]);
        project["maps"].as_array_mut().unwrap().push(elevation_map);

        let mut session = Session::new(Project::default());
        session.run("project.openText", &json!({"text": project.to_string()})).unwrap();
        let rows = session.run("project.needsAttention", &Value::Null).unwrap();
        let vector = &rows[0];
        let raster = &rows[1];
        for (row, map, id) in [(vector, "Survey", 1), (raster, "Elevation", 2)] {
            assert_eq!(row["kind"], "source-unreadable");
            assert!(row.get("code").is_none());
            assert_eq!(row["map"], map);
            assert_eq!(row["subject"], json!({"kind": "layer", "id": id}));
            assert_eq!(row["status"], "open");
            assert_eq!(row["count"], 1);
            assert_eq!(
                row["actions"],
                json!([
                    {"cmd": "layer.repairSource", "params": {"layer": id}},
                    {"cmd": "layer.select", "params": {"layer": id}},
                ])
            );
        }
        assert_eq!(vector["cause"], "Couldn't find absent-attention-test.geojson.");
        assert_eq!(vector["details"]["errorCode"], "error.file-not-found");
        // The cause's code says what to do more specifically than the kind.
        let not_found = rustgis_data::error::ErrorCode::FileNotFound;
        assert_eq!(vector["action"], not_found.spec().action);
        assert_eq!(vector["guide"], not_found.doc_url());
        assert_eq!(vector["details"]["path"], json!(vector_path));
        // The code and path say it all; the layer keeps the system's words for History.
        assert_eq!(vector["details"]["error"], Value::Null);
        let vector_error = session.map().layers[0].source.as_ref().unwrap().error.as_deref().unwrap();
        assert!(vector_error.contains("os error"), "{vector_error}");
        // A missing raster is said as a missing vector is: by its code and file.
        assert_eq!(raster["cause"], "Couldn't find absent-attention-test.asc.");
        assert_eq!(raster["details"]["errorCode"], "error.file-not-found");
        assert_eq!(raster["details"]["path"], json!(raster_path));
        assert_eq!(raster["details"]["error"], Value::Null);
        assert_eq!(rows.as_array().unwrap().len(), 2);
        assert!(!session.can_undo());
        session.run("layer.repairSource", &json!({"layer": 1, "path": fixture.join("linked_geojson_order.geojson")})).unwrap();
        assert_eq!(session.run("project.needsAttention", &Value::Null).unwrap(), json!([raster]));
        session.run("edit.undo", &Value::Null).unwrap();
        assert_eq!(session.run("project.needsAttention", &Value::Null).unwrap(), json!([vector, raster]));
    }

    /// A layer whose data isn't a local file (a database, a service, a web address) has no
    /// Repair Data Source, so its advice doesn't send the reader there.
    #[test]
    fn a_source_that_is_not_a_local_file_is_not_sent_to_repair_data_source() {
        let mut project: Value = serde_json::from_str(include_str!("../../../schema/fixtures/ascii_grid_crs.rgis")).unwrap();
        project["maps"][0]["layers"][0]["raster"]["embedded"] = Value::Null;
        project["maps"][0]["layers"][0]["raster"]["path"] = json!("https://example.com/elevation.tif");
        let mut session = Session::new(serde_json::from_value(project).unwrap());
        let raster = session.map_mut().layers[0].raster.as_mut().unwrap();
        raster.error = Some("the server refused the read".into());
        let rows = session.run("project.needsAttention", &Value::Null).unwrap();
        let kind = super::AttentionKind::SourceUnreadable;
        assert_eq!(rows[0]["action"], kind.spec().connection_action);
        assert_eq!(rows[0]["actions"], json!([{"cmd": "layer.select", "params": {"layer": 1}}]));
    }

    /// Data kept in the project has neither a file to repair nor a connection to check.
    #[test]
    fn data_kept_in_the_project_is_added_again() {
        let mut session = Session::new(serde_json::from_str(include_str!("../../../schema/fixtures/ascii_grid_crs.rgis")).unwrap());
        let raster = session.map_mut().layers[0].raster.as_mut().unwrap();
        assert!(raster.embedded.is_some());
        raster.data = None;
        raster.error = Some("the grid's header is damaged".into());
        let rows = session.run("project.needsAttention", &Value::Null).unwrap();
        assert_eq!(rows[0]["action"], super::AttentionKind::SourceUnreadable.spec().kept_action);
        assert_eq!(rows[0]["actions"], json!([{"cmd": "layer.select", "params": {"layer": 1}}]));
    }

    /// A map whose name an earlier one has can't be activated by name, so its row offers no action
    /// that would run on the other map's layer of the same id.
    #[test]
    fn a_row_of_a_second_map_with_the_same_name_offers_no_actions() {
        let mut project: Value = serde_json::from_str(include_str!("../../../schema/fixtures/ascii_grid_crs.rgis")).unwrap();
        project["maps"][0]["layers"][0]["raster"]["embedded"] = Value::Null;
        project["maps"][0]["layers"][0]["raster"]["path"] = json!("/survey/elevation.tif");
        let copy = project["maps"][0].clone();
        project["maps"].as_array_mut().unwrap().push(copy);
        let mut session = Session::new(serde_json::from_value(project).unwrap());
        for map in &mut session.project.maps {
            map.layers[0].raster.as_mut().unwrap().error = Some("GeoTIFF: TIFF signature not found".into());
        }
        let rows = session.run("project.needsAttention", &Value::Null).unwrap();
        assert_eq!(rows[0]["actions"].as_array().map(Vec::len), Some(2));
        assert_eq!(rows[1]["actions"], json!([]));
    }

    /// A saved raster that names no source at all still gets its row: the open's notice about it
    /// makes no toast.
    #[test]
    fn a_raster_without_any_source_has_a_row() {
        let mut project: Value = serde_json::from_str(include_str!("../../../schema/fixtures/ascii_grid_crs.rgis")).unwrap();
        project["maps"][0]["layers"][0]["raster"]["embedded"] = Value::Null;
        let mut session = Session::new(Project::default());
        session.run("project.openText", &json!({"text": project.to_string()})).unwrap();
        let rows = session.run("project.needsAttention", &Value::Null).unwrap();
        assert_eq!(rows.as_array().map(Vec::len), Some(1), "{rows}");
        assert_eq!(rows[0]["action"], super::AttentionKind::SourceUnreadable.spec().kept_action);
        assert!(session.notices.iter().any(|n| n.is_source_attention() && n.text.contains("1 raster layer could not be read")));
    }

    /// Without a file to name, a system error is said in the code's words, not the system's.
    #[test]
    fn a_system_error_without_a_path_is_said_in_plain_words() {
        let mut session = Session::new(serde_json::from_str(include_str!("../../../schema/fixtures/ascii_grid_crs.rgis")).unwrap());
        let raster = session.map_mut().layers[0].raster.as_mut().unwrap();
        raster.file_name = None;
        raster.data = None;
        let code = rustgis_data::error::ErrorCode::PermissionDenied;
        raster.error = Some(code.message("i/o: Permission denied (os error 13)"));
        let rows = session.run("project.needsAttention", &Value::Null).unwrap();
        assert_eq!(rows[0]["cause"], code.spec().meaning);
    }

    #[test]
    fn needs_attention_uses_the_raster_reader_cause_and_keeps_its_detail() {
        let mut project: Value = serde_json::from_str(include_str!("../../../schema/fixtures/ascii_grid_crs.rgis")).unwrap();
        project["maps"][0]["layers"][0]["raster"]["embedded"] = Value::Null;
        project["maps"][0]["layers"][0]["raster"]["path"] = json!("/survey/elevation.tif");
        let mut session = Session::new(serde_json::from_value(project).unwrap());
        let raster = session.map_mut().layers[0].raster.as_mut().unwrap();
        raster.error = Some("GeoTIFF: TIFF signature not found".into());
        let rows = session.run("project.needsAttention", &Value::Null).unwrap();
        assert_eq!(rows[0]["cause"], "The file couldn't be read as a GeoTIFF: elevation.tif");
        // No error code: the kind says what to do and links its guide entry.
        let kind = super::AttentionKind::SourceUnreadable;
        assert_eq!(rows[0]["action"], kind.spec().action);
        assert_eq!(rows[0]["guide"], "https://rustgis.app/user-guide/#source-unreadable");
        assert_eq!(
            rows[0]["details"],
            json!({
                "errorCode": null,
                "path": "/survey/elevation.tif",
                "error": "GeoTIFF: TIFF signature not found",
            })
        );
    }

    #[test]
    fn the_guide_explains_every_kind() {
        use super::AttentionKind;
        let guide = include_str!("../../../docs/user-guide/index.md").replace("\r\n", "\n");
        // The entries live in the Needs attention section, where readers of the tab look.
        let section = guide.split("\n#### Needs attention\n").nth(1).unwrap_or_default();
        let section = section.split("\n#### ").next().unwrap_or_default().split("\n### ").next().unwrap_or_default();
        assert!(!section.is_empty(), "docs/user-guide/index.md should have a #### Needs attention section");
        let mut ids = std::collections::HashSet::new();
        for kind in AttentionKind::ALL {
            let spec = kind.spec();
            assert!(ids.insert(spec.id), "{} is declared twice", spec.id);
            assert_eq!(AttentionKind::from_id(spec.id), Some(*kind));
            let anchor = format!(" {{ #{} }}\n", spec.id);
            let entry = section.split(&anchor).nth(1).unwrap_or_default().split("\n##### ").next().unwrap_or_default();
            assert!(!entry.is_empty(), "docs/user-guide/index.md: Needs attention should have a ##### heading ending in{anchor}");
            let entry = entry.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(entry.contains(spec.meaning), "docs/user-guide/index.md: `{}` should say its meaning\n{}", spec.id, spec.meaning);
            let action = format!("**What to do:** {}", spec.action);
            assert!(entry.contains(&action), "docs/user-guide/index.md: `{}` should say\n{action}", spec.id);
            for action in [spec.connection_action, spec.kept_action] {
                assert!(entry.contains(action), "docs/user-guide/index.md: `{}` should say\n{action}", spec.id);
            }
            assert!(kind.doc_url().ends_with(&format!("/user-guide/#{}", spec.id)));
        }
        for line in section.lines().filter(|line| line.starts_with("##### ")) {
            let id = line.rsplit_once("{ #").and_then(|(_, rest)| rest.strip_suffix(" }")).unwrap_or_default();
            assert!(AttentionKind::from_id(id).is_some(), "docs/user-guide/index.md: Needs attention lists `{line}`, which is not a kind");
        }
    }

    #[test]
    fn details_keep_the_system_words_only_when_no_io_code_says_them() {
        use super::system_text;
        use rustgis_data::error::ErrorCode;
        let missing = "/survey/a.geojson: i/o: No such file or directory (os error 2)";
        assert_eq!(system_text(Some(ErrorCode::FileNotFound), missing), None);
        assert_eq!(system_text(Some(ErrorCode::PermissionDenied), "denied (os error 13)"), None);
        assert_eq!(system_text(None, missing).as_deref(), Some("/survey/a.geojson: No such file or directory"));
        assert_eq!(system_text(None, "i/o: Input/output error (os error 5)").as_deref(), Some("Input/output error"));
        assert_eq!(system_text(Some(ErrorCode::InvalidParameter), "GeoTIFF: bad tag").as_deref(), Some("GeoTIFF: bad tag"));
        assert_eq!(system_text(None, "  "), None);
    }
}
