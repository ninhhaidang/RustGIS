//! Interpret model inputs before callers decide whether to wire, count or export them.
//! Step substitution applies to whole strings. A text list splits only afterwards,
//! whereas each array item is independently eligible for substitution.
use super::{Port, PortKind, port_kind};
use crate::Session;
use rustgis_analysis::{ParamKind, ToolSpec};
use serde_json::{Value, json};

pub(super) fn step_reference(part: &str) -> Option<usize> {
    part.strip_prefix('%').and_then(|n| n.parse().ok())
}

/// The parts of a step's input-port value: for a port that takes many layers, each name between
/// `;`s, trimmed, blanks left out; for one that takes one, the whole value, trimmed.
pub(super) fn port_parts(value: &str, many: bool) -> impl Iterator<Item = &str> {
    value.split(move |c| many && c == ';').map(str::trim).filter(move |part| !many || !part.is_empty())
}

#[derive(Debug, PartialEq)]
pub(super) enum Input<'a> {
    Layer(&'a str),
    Output(usize),
}

fn strings(value: &Value, many: bool) -> impl Iterator<Item = &str> {
    value.as_str().into_iter().chain(value.as_array().filter(|_| many).into_iter().flatten().filter_map(Value::as_str))
}

/// A semicolon inside an array element belongs to the name. A reference-like
/// part of a text list is literal because the whole string was not a reference.
pub(super) fn step_inputs(value: &Value, many: bool) -> impl Iterator<Item = Input<'_>> {
    let split = many && value.is_string();
    strings(value, many).flat_map(move |s| {
        let output = step_reference(s);
        port_parts(s, split).map(move |name| output.map_or(Input::Layer(name), Input::Output))
    })
}

/// Graph values are literal. A web tool would substitute these exact strings.
pub(super) fn first_reference(value: &Value, many: bool) -> Option<&str> {
    strings(value, many).find(|s| step_reference(s).is_some())
}

/// Built-in tools accept files only on vector list ports.
fn builtin_file_list(spec: &ToolSpec, port: &Port) -> bool {
    rustgis_analysis::TOOLS.iter().any(|t| std::ptr::eq(t, spec))
        && spec.params.iter().any(|p| p.name == port.id && p.kind == ParamKind::VectorLayers)
}

/// Whether `name` already resolves to a project layer or table for `port`,
/// matching tool execution precedence so project layers named like files stay wired.
fn project_has_input(session: &Session, spec: &ToolSpec, port: &Port, name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() {
        return false;
    }
    if builtin_file_list(spec, port) {
        // Built-in VectorLayers reads absent map layers as files before table fallback.
        session.map().layer_by_name(name).is_some()
    } else {
        crate::cmd::gp::project_input(session.map(), &session.project.tables, name, port.kind == PortKind::Raster).is_some()
    }
}

/// Conversion must not probe the filesystem. Leave possible file paths with
/// the tool, since an input node requires a layer or table.
fn possible_file_path(name: &str) -> bool {
    let name = name.trim();
    name.contains(['/', '\\'])
        || rustgis_data::raster::is_raster_name(name)
        || rustgis_data::raster::is_gdal_raster_name(name)
        || name.rsplit_once('.').is_some_and(|(_, ext)| rustgis_data::formats::by_extension(&ext.to_ascii_lowercase()).is_some())
}

/// A port must be wholly wired or wholly literal. A real output in a
/// retained array would silently turn into a layer name during graph Run.
pub(super) fn connections<'a>(
    session: Option<&Session>,
    node: &super::ModelNode,
    port: &Port,
    value: &'a Value,
    step: usize,
) -> Result<Option<impl Iterator<Item = Input<'a>> + use<'a>>, String> {
    let many = port.many;
    let files = super::tool_of(node).filter(|spec| spec.id.starts_with("geolibre:") || builtin_file_list(spec, port));
    // Leave malformed lists intact for the tool to diagnose.
    let valid = match value {
        Value::String(_) => true,
        Value::Array(items) if many => !items.is_empty() && items.iter().all(|v| v.as_str().is_some_and(|s| !s.trim().is_empty())),
        _ => false,
    };
    let retain = !valid
        || step_inputs(value, many).any(|input| match input {
            Input::Output(_) => false,
            Input::Layer(name) => {
                step_reference(name).is_some()
                    || files
                        .is_some_and(|spec| possible_file_path(name) && !session.is_some_and(|s| project_has_input(s, spec, port, name)))
            }
        });
    if !retain {
        return Ok(Some(step_inputs(value, many)));
    }
    if first_reference(value, many).is_some() {
        return Err(format!(
            "model step {step} mixes a step reference with inputs that cannot be wired. Run the original steps or use project layers with unambiguous names before conversion."
        ));
    }
    Ok(None)
}

/// Unknown tools may take lists. Commands such as legend ordering are not tools.
fn layer_port(tool: &str, port: &str, require_many: bool) -> bool {
    let Some(resolved) = rustgis_analysis::resolve_published(tool) else {
        return crate::cmd::spec(tool).is_none();
    };
    resolved.spec().params.iter().any(|p| p.name == port && port_kind(p.kind).is_some_and(|(_, many)| !require_many || many))
}

pub(crate) fn is_list_port(tool: &str, port: &str) -> bool {
    layer_port(tool, port, true)
}

/// Older readers split output names on ';' and cannot wire arrays. On a
/// single-layer port only a padded literal changes meaning, because those
/// readers trimmed before checking for a reference.
pub(crate) fn step_needs_layer_lists(tool: &str, params: &Value) -> bool {
    params.as_object().is_some_and(|params| {
        params.iter().any(|(key, value)| {
            // Resolve the tool only for values an older reader could misinterpret.
            if let Some(items) = value.as_array() {
                return !items.is_empty() && items.iter().all(Value::is_string) && is_list_port(tool, key);
            }
            let Some(text) = value.as_str() else { return false };
            if text != text.trim() && step_reference(text.trim()).is_some() {
                return layer_port(tool, key, false);
            }
            step_inputs(value, true).any(|input| match input {
                Input::Output(_) => true,
                Input::Layer(name) => step_reference(name).is_some(),
            }) && is_list_port(tool, key)
        })
    })
}

/// Substitute outputs in a private copy of a step's parameters before execution.
pub(crate) fn resolve_step_inputs(tool: &str, params: &mut Value, outputs: &[String], step: usize) -> Result<(), String> {
    // Older steps can supply a single output reference as text. Its
    // substituted layer name must stay one element even if it contains ';'.
    if let Some(tool) = rustgis_analysis::resolve_published(tool) {
        for port in tool.spec().params {
            if port_kind(port.kind).is_some_and(|(_, many)| many)
                && let Some(value) = params.get_mut(port.name)
                && value.as_str().and_then(step_reference).is_some()
            {
                *value = Value::Array(vec![value.take()]);
            }
        }
    }
    wire(params, outputs, step, 0)
}

/// Replaces `%n` (step n's output layer) anywhere in a step's parameters, nested values too.
fn wire(v: &mut Value, outputs: &[String], step: usize, depth: usize) -> Result<(), String> {
    match v {
        Value::String(t) => {
            if let Some(n) = step_reference(t) {
                let out = outputs.get(n.wrapping_sub(1)).filter(|o| !o.is_empty());
                *v = json!(out.ok_or_else(|| format!("step {} uses %{n}, but step {n} made no output layer", step + 1))?);
            }
        }
        Value::Array(a) if depth < 8 => a.iter_mut().try_for_each(|x| wire(x, outputs, step, depth + 1))?,
        Value::Object(o) if depth < 8 => o.values_mut().try_for_each(|x| wire(x, outputs, step, depth + 1))?,
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversion_and_execution_agree_on_which_strings_are_outputs() {
        use Input::{Layer, Output};
        for (value, parts, resolved) in [
            (json!("%1"), vec![Output(1)], json!(["A;B"])),
            (json!(" %1 "), vec![Layer("%1")], json!(" %1 ")),
            (json!("%1; Cities"), vec![Layer("%1"), Layer("Cities")], json!("%1; Cities")),
            (json!(["%1", "A;B", " %1 "]), vec![Output(1), Layer("A;B"), Layer("%1")], json!(["A;B", "A;B", " %1 "])),
        ] {
            assert_eq!(step_inputs(&value, true).collect::<Vec<_>>(), parts);
            let mut params = json!({"inputs":value});
            resolve_step_inputs("merge", &mut params, &["A;B".into()], 1).unwrap();
            assert_eq!(params["inputs"], resolved);
        }
    }
}
