//! Replayable parameters are cleaned by role, never by recursively deleting secret-named data
//! properties. Unknown nested content and foreign notebook cells remain opaque, with honest
//! notices. Logs deliberately have a separate, stricter policy.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::durable::{self, Durable, Kept, Report};

/// A replayable parameter's durable-output role. Permission policy does not consume roles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ParamRole {
    pub key: &'static str,
    pub role: Role,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Secret,
    Dataset,
    Configuration,
    Sql,
    Opaque,
    ToolParams,
    Script,
    TaskSteps,
    ModelSteps,
    ModelGraph,
    Document(Document),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Document {
    Project,
    Map,
    Task,
    Notebook,
    Presentation,
    Model,
}

const WITHHELD: &str = "[parameters withheld]";
const NESTED: &str = "[withheld: nested too deep]";
const DATA: &[&str] = &[
    "text",
    "data",
    "values",
    "value",
    "attributes",
    "properties",
    "features",
    "feature",
    "geometry",
    "rows",
    "expression",
    "where",
    "html",
    "markdown",
    "caption",
    "title",
    "notes",
    "description",
    "label",
    "name",
    "field",
    "fields",
];
const ADDRESS: &[&str] =
    &["url", "urls", "href", "source", "template", "tiles", "store", "endpoint", "address", "uri", "connection", "database"];
const CONFIG: &[&str] = &["headers", "options", "auth", "connection", "source", "sources"];

/// Durable output reads its own field from reviewed builtin registrations. An explicit empty
/// declaration retains the reviewed common scalar/address/configuration rules below.
fn metadata(id: &str) -> Option<&'static [ParamRole]> {
    static ROLES: OnceLock<HashMap<&'static str, &'static [ParamRole]>> = OnceLock::new();
    ROLES.get_or_init(|| crate::cmd::all().into_iter().filter_map(|c| c.roles.map(|r| (c.id, r))).collect()).get(id).copied()
}

/// A conservative bounded read-only check, used solely to announce unchecked/withheld content.
fn suspicious(v: &Value) -> bool {
    crate::sources::holds_secret(v)
        || v.as_str().is_some_and(|s| {
            s.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '%')))
                .take(65_536)
                .any(|word| !word.is_empty() && rustgis_data::address::secret_key(word))
        })
}

/// Keeps invalid executable content invalid while withholding credential-bearing text.
fn invalid(value: &Value, report: &mut Report) -> Option<Value> {
    if suspicious(value) {
        report.withheld = report.withheld.saturating_add(1);
        Some(Value::String(WITHHELD.into()))
    } else {
        None
    }
}

/// Cleans one command without treating parameter JSON strings as executor envelopes.
pub(crate) fn command(id: &str, params: &Value, depth: usize) -> (Option<Value>, Report) {
    let mut report = Report::default();
    let changed = object(id, params, depth, 0, metadata(id).is_some(), &mut report);
    (changed, report)
}

/// Tools use the common parameter rules, including data-valued `input`/`values`; command-specific
/// metadata belongs to command registrations, not the separate tool registry.
pub(crate) fn tool(id: &str, params: &Value, depth: usize) -> (Option<Value>, Report) {
    let mut report = Report::default();
    let builtin = rustgis_analysis::TOOLS.iter().any(|t| t.id == id);
    let changed = object("", params, depth, 0, builtin, &mut report);
    (changed, report)
}

/// Identifiers are structural executable fields, not layer names or user data. Recognized
/// addresses are cleaned; credential-bearing malformed payloads are withheld as a whole.
pub(crate) fn identifier(id: &str, report: &mut Report) -> Option<String> {
    // A colon-separated credential key/value is payload; a qualified plugin/tool id alone is not.
    let colon_value = id
        .split(':')
        .zip(id.split(':').skip(1))
        .take(65_536)
        .any(|(key, value)| !value.is_empty() && rustgis_data::address::secret_key(key));
    match durable::public_address(id) {
        Kept::Changed(public) => Some(public),
        Kept::Withheld(prefix) if prefix != id => {
            report.withheld = report.withheld.saturating_add(1);
            Some(prefix.into())
        }
        _ if (colon_value || id.contains(['=', '{', '[', '"']) || id.contains(char::is_whitespace))
            && suspicious(&Value::String(id.into())) =>
        {
            report.withheld = report.withheld.saturating_add(1);
            Some("[command withheld]".into())
        }
        _ => None,
    }
}

/// Lazily copies only changed owning parameter objects. Configuration recursion is bounded.
fn object(id: &str, value: &Value, depth: usize, config_depth: usize, registered: bool, report: &mut Report) -> Option<Value> {
    if value.is_null() {
        return None;
    }
    let Some(obj) = value.as_object() else { return invalid(value, report) };
    if config_depth >= 8 {
        return invalid(value, report);
    }
    let mut replacement = None;
    let query_name = crate::cmd::history::query_login_name(obj);
    let mut unchecked = false;
    for (key, v) in obj {
        unchecked |= !matches!(durable::public_address(key), Kept::Unchanged);
        let k = rustgis_data::address::normalized_name(key).unwrap_or_else(|| key.to_ascii_lowercase());
        let role = if registered && config_depth == 0 {
            metadata(id).and_then(|roles| roles.iter().find(|r| r.key == k).map(|r| r.role))
        } else {
            None
        };
        let clean = if let Some(
            role @ (Role::ToolParams | Role::Script | Role::TaskSteps | Role::ModelSteps | Role::ModelGraph | Role::Document(_)),
        ) = role
        {
            if depth >= 4 {
                report.withheld = report.withheld.saturating_add(1);
                Some(Value::String(NESTED.into()))
            } else {
                envelope(role, v, obj, depth + 1, report)
            }
        } else if role == Some(Role::Opaque) {
            unchecked |= suspicious(v);
            None
        } else if (role == Some(Role::Secret) || rustgis_data::address::secret_key(key))
            && (k != "key"
                || crate::sources::looks_like_a_key(v.as_str().unwrap_or(""))
                || obj.iter().any(|(other, value)| other != key && !DATA.contains(&other.as_str()) && address_like(value)))
        {
            match v {
                Value::String(s) if !s.is_empty() => Some(Value::String(String::new())),
                Value::Number(_) => Some(Value::String(String::new())),
                // Unknown structured credentials keep their shape and are reported as unchecked.
                Value::Object(o) if !o.is_empty() => {
                    unchecked = true;
                    None
                }
                Value::Array(a) if !a.is_empty() => {
                    unchecked = true;
                    None
                }
                _ => None,
            }
        } else if role == Some(Role::Dataset) || DATA.contains(&k.as_str()) {
            None
        } else if role == Some(Role::Sql) {
            v.as_str().and_then(|s| {
                let clean = sql_secrets_removed(s);
                (clean != s).then_some(Value::String(clean))
            })
        } else if registered && (role == Some(Role::Configuration) || CONFIG.contains(&k.as_str())) && (v.is_object() || v.is_array()) {
            match v {
                Value::Object(_) => object("", v, depth, config_depth + 1, true, report),
                Value::Array(a) => config_array(a, depth, config_depth + 1, report),
                _ => None,
            }
        } else if ADDRESS.contains(&k.as_str()) || address_like(v) {
            // String leaves are cleaned below; opaque shapes keep their meaning.
            unchecked |= match v {
                Value::Object(_) => suspicious(v),
                Value::Array(a) => a.iter().any(|v| !v.is_string() && suspicious(v)),
                _ => false,
            };
            match query_name
                .zip(v.as_str())
                .map(|(name, s)| crate::render::rustgis_tiles::logins::without_query_parameter(s, name))
                .filter(|stripped| Some(stripped.as_str()) != v.as_str())
            {
                // The same object names its login parameter, registered or not.
                Some(stripped) => {
                    report.withheld = report.withheld.saturating_add(1);
                    Some(address(&Value::String(stripped.clone()), report).unwrap_or(Value::String(stripped)))
                }
                None => address(v, report),
            }
        } else {
            unchecked |= suspicious(v);
            None
        };
        if !registered && !DATA.contains(&k.as_str()) && (v.is_object() || v.is_array()) {
            unchecked |= suspicious(v);
        }
        if let Some(clean) = clean.filter(|clean| clean != v) {
            replacement.get_or_insert_with(|| obj.clone()).insert(key.clone(), clean);
        }
    }
    if unchecked {
        report.unchecked = report.unchecked.saturating_add(1);
    }
    replacement.map(Value::Object)
}

/// Cleans a structured configuration array (for example `legend` entries of strings and objects)
/// within the shared configuration depth bound.
fn config_array(a: &[Value], depth: usize, config_depth: usize, report: &mut Report) -> Option<Value> {
    if config_depth >= 8 {
        return invalid(&Value::Array(a.to_vec()), report);
    }
    let mut changed = None;
    let mut unchecked = false;
    for (i, item) in a.iter().enumerate() {
        let clean = match item {
            Value::Object(_) => object("", item, depth, config_depth + 1, true, report),
            Value::String(_) if address_like(item) => address(item, report),
            Value::Array(inner) => config_array(inner, depth, config_depth + 1, report),
            _ => {
                unchecked |= suspicious(item);
                None
            }
        };
        if let Some(clean) = clean.filter(|clean| clean != item)
            && let Some(slot) = changed.get_or_insert_with(|| a.to_vec()).get_mut(i)
        {
            *slot = clean;
        }
    }
    if unchecked {
        report.unchecked = report.unchecked.saturating_add(1);
    }
    changed.map(Value::Array)
}

/// Recognition precedes parsing, including malformed wrappers and differently cased prefixes.
fn address_like(v: &Value) -> bool {
    match v {
        Value::String(s) => {
            let s = s.trim_start();
            [
                "http:",
                "https:",
                "s3:",
                "rustgis-login:",
                "rustgis-anonymous:",
                "rustgis-s3:",
                "pmtiles:",
                "cog:",
                "postgres:",
                "postgresql:",
                "pg:",
                "mysql:",
                "mariadb:",
                "mssql:",
            ]
            .iter()
            .any(|p| s.get(..p.len()).is_some_and(|s| s.eq_ignore_ascii_case(p)))
        }
        Value::Array(a) => a.iter().any(|v| v.is_string() && address_like(v)),
        _ => false,
    }
}

/// Array addresses are string leaves only; data and nested opaque objects are never walked.
fn address(v: &Value, report: &mut Report) -> Option<Value> {
    match v {
        Value::String(s) => match durable::public_address(s) {
            Kept::Unchanged => None,
            Kept::Changed(s) => Some(Value::String(s)),
            Kept::Withheld(prefix) if prefix != s => {
                report.withheld = report.withheld.saturating_add(1);
                Some(Value::String(prefix.into()))
            }
            Kept::Withheld(_) => None,
        },
        Value::Array(a) => {
            let mut changed = None;
            for (i, v) in a.iter().enumerate() {
                if v.is_string()
                    && let Some(clean) = address(v, report)
                    && let Some(slot) = changed.get_or_insert_with(|| a.clone()).get_mut(i)
                {
                    *slot = clean;
                }
            }
            changed.map(Value::Array)
        }
        _ => None,
    }
}

/// Explicit executable and document roles are the only route into nested executable content.
fn envelope(role: Role, v: &Value, siblings: &serde_json::Map<String, Value>, depth: usize, report: &mut Report) -> Option<Value> {
    match role {
        Role::ToolParams => {
            let (clean, r) = tool(siblings.get("tool").and_then(Value::as_str).unwrap_or(""), v, depth);
            report.merge(&r);
            clean
        }
        Role::Script => match v.as_str() {
            Some(s) => {
                let (clean, r) = script(s, depth);
                report.merge(&r);
                clean.map(Value::String)
            }
            None => invalid(v, report),
        },
        Role::TaskSteps => typed_value::<VecTask>(v, depth, report),
        Role::ModelSteps => typed_value::<VecSteps>(v, depth, report),
        Role::ModelGraph => typed_value::<crate::project::ModelGraph>(v, depth, report),
        Role::Document(kind) => document(kind, v, depth, report),
        _ => None,
    }
}

/// A typed envelope is prepared on its own copy, preserving the live outer params as a whole.
fn typed_value<T: DeserializeOwned + Serialize + Durable>(v: &Value, depth: usize, report: &mut Report) -> Option<Value> {
    let Ok(parsed) = serde_json::from_value::<T>(v.clone()) else { return invalid(v, report) };
    let Ok((clean, r)) = durable::output_owned_changed(parsed, depth, |v, changed| {
        if changed { serde_json::to_value(v).map(Some).map_err(|e| e.to_string()) } else { Ok(None) }
    }) else {
        return invalid(v, report);
    };
    report.merge(&r);
    clean
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
struct VecTask(Vec<crate::project::TaskStep>);

impl Durable for VecTask {
    /// Offers classified whole fields once, before any live mutation.
    fn prepare(&self, p: &mut durable::Prepare<'_>) {
        for (i, st) in self.0.iter().enumerate() {
            p.command(durable::Leaf::Task(i), durable::Leaf::TaskCommand(i), &st.command, &st.params);
        }
    }

    /// Resolves a prepared location through owned fields, without allocation or policy.
    fn field_mut(&mut self, owners: &[durable::Owner], leaf: &durable::Leaf) -> Option<durable::FieldMut<'_>> {
        if !owners.is_empty() {
            return None;
        }
        match leaf {
            durable::Leaf::Task(i) => Some(durable::FieldMut::Json(&mut self.0.get_mut(*i)?.params)),
            durable::Leaf::TaskCommand(i) => Some(durable::FieldMut::Text(&mut self.0.get_mut(*i)?.command)),
            _ => None,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
struct VecSteps(Vec<crate::project::ModelStep>);

impl Durable for VecSteps {
    /// Offers classified whole fields once, before any live mutation.
    fn prepare(&self, p: &mut durable::Prepare<'_>) {
        for (i, st) in self.0.iter().enumerate() {
            p.tool(durable::Leaf::ModelStep(i), durable::Leaf::ModelStepTool(i), &st.tool, &st.params);
        }
    }

    /// Resolves a prepared location through owned fields, without allocation or policy.
    fn field_mut(&mut self, owners: &[durable::Owner], leaf: &durable::Leaf) -> Option<durable::FieldMut<'_>> {
        if !owners.is_empty() {
            return None;
        }
        match leaf {
            durable::Leaf::ModelStep(i) => Some(durable::FieldMut::Json(&mut self.0.get_mut(*i)?.params)),
            durable::Leaf::ModelStepTool(i) => Some(durable::FieldMut::Text(&mut self.0.get_mut(*i)?.tool)),
            _ => None,
        }
    }
}

/// Reads documents at the existing reader bound, without normalization, trust or restore-cache
/// access. Unchanged documents keep their exact text; only changed typed copies are serialized.
fn document(kind: Document, v: &Value, depth: usize, report: &mut Report) -> Option<Value> {
    let Some(text) = v.as_str().filter(|s| s.len() as u64 <= crate::project::max_bytes()) else { return invalid(v, report) };
    // One this RustGIS wouldn't read, or would rewrite without what it doesn't know, stays as
    // written. Only project and map readers read format 2 and refuse a document for what it
    // requires; for the others it is a format past `FORMAT`. The others' readers do look at
    // `requires`, so their cleaned copies keep it (`task_document` and `headed` put it and
    // `format` back; `model_document` keeps its envelope).
    if crate::project::kept_as_written(text, matches!(kind, Document::Project | Document::Map)) {
        report.unchecked = report.unchecked.saturating_add(1);
        return None;
    }
    let result = match kind {
        Document::Project => text_document::<crate::Project>(text, depth),
        Document::Map => match text_document::<crate::Project>(text, depth) {
            Ok(Err(_)) => text_document::<rustgis_map::Map>(text, depth),
            project => project,
        },
        Document::Task => Ok(task_document(text, depth)),
        Document::Presentation => {
            text_document::<rustgis_map::presentation::Presentation>(text, depth).map(|cleaned| cleaned.and_then(|c| headed(text, c)))
        }
        Document::Notebook => Ok(crate::cmd::notebook::durable_document(text, depth).and_then(|c| headed(text, c))),
        Document::Model => Ok(model_document(text, depth)),
    };
    match result {
        Ok(Ok((clean, r))) => {
            let changed = clean != text;
            report.merge(&r);
            changed.then_some(Value::String(clean))
        }
        Ok(Err(_)) => invalid(v, report),
        // Its shapes take too much memory to read it, so its steps can't be cleaned.
        Err(_) => {
            report.withheld = report.withheld.saturating_add(1);
            Some(Value::String(WITHHELD.into()))
        }
    }
}

/// Document `text` as `cleaned`, with the `format` and `requires` its typed copy doesn't have put
/// back: without them, an older RustGIS would open it and drop what it can't read, saying nothing.
/// A header that holds a credential withholds the document, as a task's does.
fn headed(text: &str, (clean, report): (String, Report)) -> Result<(String, Report), String> {
    #[derive(serde::Deserialize)]
    struct Header {
        format: Option<Value>,
        requires: Option<Value>,
    }
    let Header { format, requires } = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let header = [("format", format), ("requires", requires)];
    if header.iter().filter_map(|(_, v)| v.as_ref()).any(suspicious) {
        return Ok((WITHHELD.into(), Report { withheld: report.withheld.saturating_add(1), ..report }));
    }
    if clean == text || header.iter().all(|(_, v)| v.is_none()) {
        return Ok((clean, report));
    }
    let mut rewritten: Value = serde_json::from_str(&clean).map_err(|e| e.to_string())?;
    if let Some(o) = rewritten.as_object_mut() {
        o.extend(header.into_iter().filter_map(|(key, v)| Some((key.to_owned(), v?))));
    }
    Ok((rewritten.to_string(), report))
}

/// Uses the owning type's ordinary deserializer, without losing unchanged text representation. The
/// outer error is a document whose shapes take too much memory ([`crate::project::parsed`]).
fn text_document<T: DeserializeOwned + Serialize + Durable>(text: &str, depth: usize) -> Result<Result<(String, Report), String>, String> {
    let parsed = crate::project::parsed::<T>(text, "document")?;
    Ok(parsed.map_err(|e| e.to_string()).and_then(|parsed| {
        durable::output_owned_changed(parsed, depth, |value, changed| {
            if changed { serde_json::to_string(value).map_err(|e| e.to_string()) } else { Ok(text.into()) }
        })
    }))
}

/// A task document is cleaned through the typed task, as it always was, and then `format`,
/// `requires` and the keys the task doesn't have are put back from the document: `task.import`
/// reads them (it refuses a newer format and what `requires` lists that this RustGIS doesn't know),
/// and the typed copy has neither. Neither is a place for a credential, so a document whose header
/// holds one is withheld whole (`[parameters withheld]`, which no replay reads as a task), as a
/// document that doesn't read is; dropping only the header would let a replay skip the check.
fn task_document(text: &str, depth: usize) -> Result<(String, Report), String> {
    let original: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let header = ["format", "requires"];
    if header.iter().filter_map(|key| original.get(key)).any(suspicious) {
        let report = Report { withheld: 1, ..Report::default() };
        return Ok((WITHHELD.into(), report));
    }
    let (clean, report) = text_document::<crate::project::Task>(text, depth)??;
    // Keys this RustGIS doesn't know (a newer one may have added them) are kept, written again or
    // not, unless one of them holds a credential: then the document is withheld whole, as one
    // whose header holds one is, since the typed task never looks there (a stray `token` beside
    // the steps).
    let typed =
        serde_json::to_value(serde_json::from_str::<crate::project::Task>(text).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let mut stray = Vec::new();
    strays(&original, &typed, &header, &mut stray);
    if stray.iter().any(holds_credential) {
        return Ok((WITHHELD.into(), Report { withheld: report.withheld.saturating_add(1), ..report }));
    }
    if clean == text {
        return Ok((clean, report));
    }
    let mut rewritten: Value = serde_json::from_str(&clean).map_err(|e| e.to_string())?;
    put_back_strays(&original, &typed, &mut rewritten);
    Ok((rewritten.to_string(), report))
}

/// Whether `v` or anything in it holds a credential: a secret-named key, an address or a PEM key
/// ([`crate::sources::holds_secret`]), or a credential's name (`token=…`) anywhere in any of its
/// strings, however long (unlike [`suspicious`], which reads a string's first 65,536 words).
pub(crate) fn holds_credential(v: &Value) -> bool {
    crate::sources::holds_secret(v)
        || match v {
            Value::String(s) => s
                .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '%')))
                .any(|word| !word.is_empty() && rustgis_data::address::secret_key(word)),
            Value::Object(o) => o.values().any(holds_credential),
            Value::Array(a) => a.iter().any(holds_credential),
            _ => false,
        }
}

/// Puts the keys of task document `original` that its typed copy `typed` doesn't have, beside the
/// steps and in each step, back into `rewritten` (the typed copy cleaned). Those are the only
/// places they can be: a step's `params` is kept whole by the typed task, and cleaned there.
fn put_back_strays(original: &Value, typed: &Value, rewritten: &mut Value) {
    fn missing(from: &Value, typed: &Value, to: &mut Value) {
        let (Some(from), Some(typed), Some(to)) = (from.as_object(), typed.as_object(), to.as_object_mut()) else { return };
        for (k, v) in from.iter().filter(|(k, _)| !typed.contains_key(*k)) {
            to.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }
    missing(original, typed, rewritten);
    let steps = |v: &Value| v.get("steps").and_then(Value::as_array).cloned().unwrap_or_default();
    let (from, kinds) = (steps(original), steps(typed));
    if let Some(to) = rewritten.get_mut("steps").and_then(Value::as_array_mut) {
        for ((from, typed), to) in from.iter().zip(&kinds).zip(to.iter_mut()) {
            missing(from, typed, to);
        }
    }
}

/// Each key of `original` that `typed` (its typed copy, serialized) doesn't have, at every depth
/// but for the top-level keys in `besides`, as an object of that key and its value (so a
/// credential's key name counts), added to `out`.
fn strays(original: &Value, typed: &Value, besides: &[&str], out: &mut Vec<Value>) {
    match (original, typed) {
        (Value::Object(o), Value::Object(t)) => {
            for (k, v) in o.iter().filter(|(k, _)| !besides.contains(&k.as_str())) {
                match t.get(k) {
                    Some(tv) => strays(v, tv, &[], out),
                    None => out.push(Value::Object(serde_json::Map::from_iter([(k.clone(), v.clone())]))),
                }
            }
        }
        (Value::Array(o), Value::Array(t)) => o.iter().zip(t).for_each(|(v, tv)| strays(v, tv, &[], out)),
        _ => {}
    }
}

/// Model import has two envelopes; keeps the envelope's other fields and cleans only its model.
fn model_document(text: &str, depth: usize) -> Result<(String, Report), String> {
    let mut v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let mut report = Report::default();
    let Some(obj) = v.as_object_mut() else { return Err("not a model".into()) };
    let (key, graph) = if obj.contains_key("graph") { ("graph", true) } else { ("steps", false) };
    let Some(field) = obj.get(key) else { return Err("not a model".into()) };
    let clean = if graph {
        typed_value::<crate::project::ModelGraph>(field, depth, &mut report)
    } else {
        typed_value::<VecSteps>(field, depth, &mut report)
    };
    if let Some(clean) = clean {
        obj.insert(key.into(), clean);
        Ok((v.to_string(), report))
    } else {
        Ok((text.into(), report))
    }
}

/// Uses the executor's line parser, preserving comments, blank lines and unchanged formatting.
pub(crate) fn script(source: &str, depth: usize) -> (Option<String>, Report) {
    let mut report = Report::default();
    let mut out = None;
    let mut offset = 0usize;
    for line in source.split_inclusive('\n') {
        let ending = if line.ends_with("\r\n") {
            "\r\n"
        } else if line.ends_with('\n') {
            "\n"
        } else {
            ""
        };
        let replacement = match crate::script_line(line) {
            None => None,
            Some(Ok((id, params))) => {
                let public_id = identifier(&id, &mut report);
                let (clean, r) = command(&id, &params, depth);
                report.merge(&r);
                match clean {
                    Some(params) => Some(format!("{} {params}{ending}", public_id.as_deref().unwrap_or(&id))),
                    None => public_id.map(|public| line.replacen(&id, &public, 1)),
                }
            }
            Some(Err(_)) if suspicious(&Value::String(line.into())) => {
                report.withheld = report.withheld.saturating_add(1);
                // The id as Run reads it (`id {json}`, `id= {json}` or `id={json}`).
                let id = crate::split_script_id(line.trim_start()).0;
                let public_id = identifier(id, &mut report);
                Some(format!("{} {WITHHELD}{ending}", public_id.as_deref().unwrap_or(id)))
            }
            Some(Err(_)) => None,
        };
        if let Some(clean) = replacement {
            report.lines = report.lines.saturating_add(1);
            out.get_or_insert_with(|| source.get(..offset).unwrap_or("").to_string()).push_str(&clean);
        } else if let Some(out) = &mut out {
            out.push_str(line);
        }
        offset += line.len();
    }
    (out, report)
}

/// Removes secrets from a DuckDB SQL string: `CREATE … SECRET (…)` bodies, `SET`/`PRAGMA`/`ATTACH`
/// secret options, and credentials or live capabilities inside single-quoted addresses and
/// database connection strings. Clean SQL is returned byte-for-byte unchanged.
pub(crate) fn sql_secrets_removed(t: &str) -> String {
    let t = crate::project_log::sql_secrets_removed(t);
    let bytes = t.as_bytes();
    let mut out: Option<String> = None;
    let mut copied = 0usize;
    let mut i = 0usize;
    let mut stmt_head: Option<String> = None;
    let mut prev_words: [String; 2] = [String::new(), String::new()];
    let mut prev_eq = false;
    while let Some(&b) = bytes.get(i) {
        if b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            i += 2;
            while let Some(&c) = bytes.get(i) {
                i += 1;
                if c == b'\n' {
                    break;
                }
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while let Some(&c) = bytes.get(i) {
                if c == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    i += 2;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if b == b'"' {
            i += 1;
            while let Some(&c) = bytes.get(i) {
                i += 1;
                if c == b'"' {
                    if bytes.get(i) == Some(&b'"') {
                        i += 1;
                    } else {
                        break;
                    }
                }
            }
            prev_eq = false;
            continue;
        }
        if b == b';' {
            stmt_head = None;
            prev_words = [String::new(), String::new()];
            prev_eq = false;
            i += 1;
            continue;
        }
        if b == b'=' {
            prev_eq = true;
            i += 1;
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while bytes.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'.') {
                i += 1;
            }
            let word = t.get(start..i).unwrap_or("").to_ascii_lowercase();
            if stmt_head.is_none() {
                stmt_head = Some(word.clone());
            }
            prev_words[0] = std::mem::replace(&mut prev_words[1], word);
            prev_eq = false;
            continue;
        }
        if b == b'\'' {
            let start = i;
            i += 1;
            let mut raw = String::new();
            let mut closed = false;
            while let Some(rest) = t.get(i..) {
                let Some(ch) = rest.chars().next() else { break };
                i += ch.len_utf8();
                if ch == '\'' {
                    if bytes.get(i) == Some(&b'\'') {
                        raw.push('\'');
                        i += 1;
                    } else {
                        closed = true;
                        break;
                    }
                } else {
                    raw.push(ch);
                }
            }
            let cleaned = if !closed {
                // An unclosed literal that looks like a secret setting or credentialed address is emptied.
                let setting = sql_secret_context(stmt_head.as_deref(), &prev_words, prev_eq);
                if setting || clean_sql_literal(&raw).is_some() { Some(String::new()) } else { None }
            } else if sql_secret_context(stmt_head.as_deref(), &prev_words, prev_eq) {
                (!raw.is_empty()).then_some(String::new())
            } else {
                clean_sql_literal(&raw)
            };
            if let Some(clean) = cleaned {
                let buf = out.get_or_insert_with(|| String::with_capacity(t.len()));
                buf.push_str(t.get(copied..start).unwrap_or(""));
                buf.push('\'');
                buf.push_str(&clean.replace('\'', "''"));
                if closed {
                    buf.push('\'');
                }
                copied = i;
            }
            prev_words = [String::new(), String::new()];
            prev_eq = false;
            continue;
        }
        if !b.is_ascii_whitespace() {
            prev_words = [String::new(), String::new()];
            prev_eq = false;
        }
        let step = t.get(i..).and_then(|s| s.chars().next()).map_or(1, char::len_utf8);
        i += step;
    }
    if let Some(mut buf) = out {
        buf.push_str(t.get(copied..).unwrap_or(""));
        buf
    } else {
        t
    }
}

/// Whether the tokens preceding a SQL string literal assign a secret setting or `ATTACH` secret.
fn sql_secret_context(stmt_head: Option<&str>, prev_words: &[String; 2], prev_eq: bool) -> bool {
    let is_secret_setting = |w: &str| {
        let leaf = w.rsplit('.').next().unwrap_or(w);
        (leaf != "key" && rustgis_data::address::secret_key(leaf)) || leaf.ends_with("connection_string")
    };
    match stmt_head {
        Some("set" | "pragma") => {
            if prev_eq {
                is_secret_setting(&prev_words[1])
            } else {
                prev_words[1] == "to" && is_secret_setting(&prev_words[0])
            }
        }
        Some("attach") => is_secret_setting(&prev_words[1]),
        _ => false,
    }
}

/// Cleans a single-quoted SQL literal when it holds a credentialed URL, capability wrapper or
/// database connection string; `None` when unchanged.
fn clean_sql_literal(raw: &str) -> Option<String> {
    let trimmed = raw.trim_start();
    let has_scheme = [
        "http:",
        "https:",
        "s3:",
        "rustgis-login:",
        "rustgis-anonymous:",
        "rustgis-s3:",
        "pmtiles:",
        "cog:",
        "postgres:",
        "postgresql:",
        "pg:",
        "mysql:",
        "mariadb:",
        "mssql:",
    ]
    .iter()
    .any(|p| trimmed.get(..p.len()).is_some_and(|s| s.eq_ignore_ascii_case(p)));
    if has_scheme {
        let clean = crate::sources::redact_output(raw);
        return (clean != raw).then_some(clean);
    }
    let lower = trimmed.to_ascii_lowercase();
    if (lower.contains("password=") || lower.contains("sslpassword=") || lower.contains("passfile="))
        && (lower.contains("host=") || lower.contains("dbname="))
        && let Some(label) = rustgis_data::source::pgconn::public_label(&format!("postgres:{trimmed}"))
    {
        let clean = label.strip_prefix("postgres:").unwrap_or(&label).to_string();
        return (clean != raw).then_some(clean);
    }
    None
}
