//! Model Designer's models as graphs: the ports each node offers, the problems that keep a model
//! from running, the order its nodes run in, an automatic layout, and the run itself.
//!
//! A graph has three kinds of node. An **input** names a layer of the map; a **tool** is a
//! geoprocessing tool, whose layer parameters are its input ports; an **output** keeps the
//! result wired into it as a layer of its name. Every input and tool node has one output port,
//! [`OUT`] (its layer); every output node one input port, [`IN`]. A tool's results that only feed
//! other tools are intermediate: they are removed from the map once the model has run.

use std::collections::{HashMap, HashSet};

use rustgis_analysis::{ParamKind, ToolSpec};
use rustgis_data::error::ErrorCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Session;
use crate::project::{ModelEdge, ModelGraph, ModelNode, ModelNodeKind, ModelStep};

/// The most nodes and edges a graph may have (files and parameters are hostile).
pub const MAX_NODES: usize = 2000;
pub const MAX_EDGES: usize = 4000;
/// Identifier length and canvas coordinate limits used by graph commands and file checks.
pub(crate) const MAX_NODE_ID: usize = 100;
/// The most characters an output layer's name takes (matching `layer.rename`).
const MAX_OUTPUT_NAME: usize = crate::cmd::MAX_NAME;
const MAX_NODE_POSITION: f32 = 1e6;
/// The output port of input and tool nodes.
pub const OUT: &str = "out";
/// The input port of output nodes.
pub const IN: &str = "in";
/// The layout grid: the distance between columns and rows, and the margin.
pub const COLUMN: f32 = 216.0;
pub const ROW: f32 = 100.0;
pub const MARGIN: f32 = 40.0;

/// What a port carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PortKind {
    Vector,
    Raster,
    Any,
}

impl PortKind {
    /// Whether a port of this kind can feed one of `other`.
    pub fn fits(self, other: PortKind) -> bool {
        self == PortKind::Any || other == PortKind::Any || self == other
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Port {
    pub id: &'static str,
    pub label: &'static str,
    pub kind: PortKind,
    pub required: bool,
    /// Takes several edges (a list of layers).
    pub many: bool,
}

/// The port a tool parameter of this kind makes, if it takes layers: its kind and whether it
/// takes several.
pub fn port_kind(k: ParamKind) -> Option<(PortKind, bool)> {
    match k {
        ParamKind::Layer => Some((PortKind::Any, false)),
        ParamKind::PolygonLayer | ParamKind::PointLayer | ParamKind::LineLayer | ParamKind::VectorLayer => Some((PortKind::Vector, false)),
        ParamKind::RasterLayer => Some((PortKind::Raster, false)),
        ParamKind::RasterLayers => Some((PortKind::Raster, true)),
        ParamKind::VectorLayers => Some((PortKind::Vector, true)),
        _ => None,
    }
}

/// A tool node's tool, if RustGIS has it.
pub fn tool_of(node: &ModelNode) -> Option<&'static ToolSpec> {
    node.tool.as_deref().and_then(|id| rustgis_analysis::resolve_published(id).map(|r| r.spec()))
}

/// The ports edges can come into.
pub fn input_ports(node: &ModelNode) -> Vec<Port> {
    match node.kind {
        ModelNodeKind::Input => Vec::new(),
        ModelNodeKind::Output => vec![Port { id: IN, label: "Result", kind: PortKind::Any, required: true, many: false }],
        ModelNodeKind::Tool => tool_of(node)
            .map(|t| {
                t.params
                    .iter()
                    .filter_map(|p| {
                        port_kind(p.kind).map(|(kind, many)| Port { id: p.name, label: p.label, kind, required: p.required, many })
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// The ports edges can leave from.
pub fn output_ports(node: &ModelNode) -> Vec<Port> {
    match node.kind {
        ModelNodeKind::Output => Vec::new(),
        ModelNodeKind::Tool if tool_of(node).is_some_and(crate::cmd::gp::writes_files) => Vec::new(),
        _ => vec![Port { id: OUT, label: "Output", kind: PortKind::Any, required: false, many: false }],
    }
}

/// What an input node's layer carries (any, when it isn't in the map).
fn layer_kind(s: &Session, node: &ModelNode) -> PortKind {
    match node.layer.as_deref().and_then(|n| s.map().layer_by_name(n)) {
        Some(l) if l.is_raster() => PortKind::Raster,
        Some(_) => PortKind::Vector,
        None => PortKind::Any,
    }
}

/// What a node's output port carries: an input's layer kind; a tool's isn't known until it runs.
pub fn output_kind(s: &Session, node: &ModelNode) -> PortKind {
    match node.kind {
        ModelNodeKind::Input => layer_kind(s, node),
        _ => PortKind::Any,
    }
}

/// A node's title: its layer, its result's name or its tool's name.
pub fn title(node: &ModelNode) -> String {
    match node.kind {
        ModelNodeKind::Input => node.layer.clone().filter(|l| !l.is_empty()).unwrap_or_else(|| "Input".into()),
        ModelNodeKind::Output => node.name.clone().filter(|l| !l.is_empty()).unwrap_or_else(|| "Model output".into()),
        ModelNodeKind::Tool => tool_of(node).map(|t| t.name.to_string()).or_else(|| node.tool.clone()).unwrap_or_else(|| "Tool".into()),
    }
}

/// Something that keeps a model from running.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Problem {
    pub code: &'static str,
    /// The node it concerns, if one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    pub message: String,
}

fn problem(code: &'static str, node: Option<&str>, message: impl Into<String>) -> Problem {
    Problem { code, node: node.map(str::to_string), message: message.into() }
}

/// Whether a parameter value is set: not null, nor an empty string.
fn is_set(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::String(s)) => !s.trim().is_empty(),
        _ => true,
    }
}

/// The name an output node asks for, trimmed, or the default when blank.
fn output_name(node: &ModelNode) -> &str {
    node.name.as_deref().map(str::trim).filter(|x| !x.is_empty()).unwrap_or("Model output")
}

/// Refuses a result name over [`MAX_OUTPUT_NAME`] characters, naming `who` (an output node or
/// tool) and the length. Shared by [`validate`], [`run_into`] and [`script`].
fn check_output_name(who: &str, name: &str) -> Result<(), String> {
    let len = name.chars().count();
    if len > MAX_OUTPUT_NAME {
        return Err(format!("{who}: the name of its result is {len} characters, over {MAX_OUTPUT_NAME} characters"));
    }
    Ok(())
}

fn wired_port_pairs(g: &ModelGraph) -> HashSet<(&str, &str)> {
    g.edges.iter().map(|e| (e.to.as_str(), e.to_port.as_str())).collect()
}

/// The problems that keep a graph from running; empty when it can run.
pub fn validate(s: &Session, g: &ModelGraph) -> Vec<Problem> {
    let mut out = Vec::new();
    if g.nodes.len() > MAX_NODES || g.edges.len() > MAX_EDGES {
        out.push(problem("too-big", None, format!("A model can have at most {MAX_NODES} nodes and {MAX_EDGES} connections.")));
        return out;
    }
    if g.nodes.iter().all(|n| n.kind != ModelNodeKind::Tool) {
        out.push(problem("no-tool", None, "Add a tool to the model."));
    }
    let mut seen = HashSet::new();
    for n in &g.nodes {
        if !seen.insert(n.id.as_str()) {
            out.push(problem("duplicate-node", Some(&n.id), "Two or more nodes share the same id."));
        }
    }
    // Looked up by id rather than scanned: a graph may have thousands of nodes.
    let by_id: HashMap<&str, &ModelNode> = g.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let node = |id: &str| by_id.get(id).copied();
    let wired_ports = wired_port_pairs(g);
    let mut into: HashMap<(&str, &str), usize> = HashMap::new();
    for e in &g.edges {
        let (Some(from), Some(to)) = (node(&e.from), node(&e.to)) else {
            out.push(problem("dangling-edge", None, "A connection points at a node that no longer exists."));
            continue;
        };
        if e.from == e.to {
            out.push(problem("self-edge", Some(&e.to), "A node cannot connect to itself."));
            continue;
        }
        let Some(fp) = output_ports(from).into_iter().find(|p| p.id == e.from_port) else {
            out.push(problem("unknown-port", Some(&e.from), "A connection refers to a port that no longer exists."));
            continue;
        };
        let Some(tp) = input_ports(to).into_iter().find(|p| p.id == e.to_port) else {
            out.push(problem("unknown-port", Some(&e.to), "A connection refers to a port that no longer exists."));
            continue;
        };
        let n = into.entry((e.to.as_str(), tp.id)).or_insert(0);
        *n += 1;
        if *n == 2 && !tp.many {
            out.push(problem("duplicate-input", Some(&e.to), format!("\"{}\" already has an incoming connection.", tp.label)));
        }
        if !output_kind(s, from).max_kind(fp.kind).fits(tp.kind) {
            out.push(problem("type-mismatch", Some(&e.to), format!("\"{}\" takes a {} layer.", tp.label, kind_name(tp.kind))));
        }
    }
    // One output per result: a second would rename the layer the first named.
    let mut kept: HashSet<&str> = HashSet::new();
    for e in g.edges.iter().filter(|e| node(&e.to).is_some_and(|n| n.kind == ModelNodeKind::Output)) {
        if !kept.insert(e.from.as_str()) {
            out.push(problem("shared-output", Some(&e.to), "That result already has an output; a result keeps one name."));
        }
    }
    for n in &g.nodes {
        let wired = |port: &str| wired_ports.contains(&(n.id.as_str(), port));
        match n.kind {
            ModelNodeKind::Input => match n.layer.as_deref().map(str::trim).filter(|l| !l.is_empty()) {
                None => out.push(problem("missing-layer", Some(&n.id), "Choose an input layer.")),
                Some(l) if s.map().layer_by_name(l).is_none() && crate::project::find_table(&s.project.tables, l).is_none() => {
                    out.push(problem("missing-layer", Some(&n.id), format!("The map has no layer named \"{l}\".")))
                }
                Some(_) => {}
            },
            ModelNodeKind::Output => {
                if !wired(IN) {
                    out.push(problem("missing-input", Some(&n.id), "Connect a result to this output."));
                }
                if let Err(msg) = check_output_name(&format!("Output '{}'", n.id), output_name(n)) {
                    out.push(problem("name-too-long", Some(&n.id), msg));
                }
            }
            ModelNodeKind::Tool => {
                let Some(t) = tool_of(n) else {
                    out.push(problem("unknown-tool", Some(&n.id), format!("Unknown tool \"{}\".", n.tool.as_deref().unwrap_or(""))));
                    continue;
                };
                for p in t.params.iter().filter(|p| p.required) {
                    let port = port_kind(p.kind).is_some();
                    if !(port && wired(p.name) || is_set(n.params.get(p.name))) && p.default.is_empty() {
                        let msg = if port { "\"{p}\" needs a connection or a layer." } else { "\"{p}\" needs a value." };
                        out.push(problem("missing-input", Some(&n.id), msg.replace("{p}", p.label)));
                    }
                }
            }
        }
    }
    if topological_order(g).is_none() {
        out.push(problem("cycle", None, "The model contains a loop."));
    }
    out
}

/// What a graph does that it may not mean, without keeping it from running (#2307): a tool's
/// parameter the tool doesn't read, so the step runs with the tool's default (a misspelled `unit`
/// for `units`). Each step's run says it again. A graph past the size bound has none listed:
/// [`validate`] refuses it.
pub fn warnings(g: &ModelGraph) -> Vec<Problem> {
    if g.nodes.len() > MAX_NODES || g.edges.len() > MAX_EDGES {
        return Vec::new();
    }
    g.nodes
        .iter()
        .filter(|n| n.kind == ModelNodeKind::Tool)
        .filter_map(|n| {
            let said = crate::cmd::gp::ignored_params(tool_of(n)?, &n.params)?;
            Some(problem("unknown-param", Some(&n.id), said))
        })
        .collect()
}

impl PortKind {
    /// The more specific of a node's known kind and its port's.
    fn max_kind(self, port: PortKind) -> PortKind {
        if self == PortKind::Any { port } else { self }
    }
}

fn kind_name(k: PortKind) -> &'static str {
    match k {
        PortKind::Vector => "vector",
        PortKind::Raster => "raster",
        PortKind::Any => "",
    }
}

/// The nodes (by index) in an order where every node comes after the ones feeding it; `None`
/// when the graph has a loop. Ties keep the left-to-right, top-to-bottom order of the canvas.
pub fn topological_order(g: &ModelGraph) -> Option<Vec<usize>> {
    let index: HashMap<&str, usize> = g.nodes.iter().enumerate().map(|(i, n)| (n.id.as_str(), i)).collect();
    let mut indegree = vec![0usize; g.nodes.len()];
    let mut next: Vec<Vec<usize>> = vec![Vec::new(); g.nodes.len()];
    for e in &g.edges {
        if let (Some(&a), Some(&b)) = (index.get(e.from.as_str()), index.get(e.to.as_str()))
            && let (Some(d), Some(nx)) = (indegree.get_mut(b), next.get_mut(a))
        {
            *d += 1;
            nx.push(b);
        }
    }
    let place = |i: &usize| g.nodes.get(*i).map(|n| (n.x, n.y)).unwrap_or_default();
    let mut ready: Vec<usize> = (0..g.nodes.len()).filter(|i| indegree.get(*i) == Some(&0)).collect();
    let mut order = Vec::with_capacity(g.nodes.len());
    while !ready.is_empty() {
        // The left-most (then top-most, then earlier in node order) ready node next.
        ready.sort_by(|a, b| {
            let (pa, pb) = (place(a), place(b));
            pb.0.total_cmp(&pa.0).then(pb.1.total_cmp(&pa.1)).then(b.cmp(a))
        });
        let Some(i) = ready.pop() else { break };
        order.push(i);
        for &j in next.get(i).map(Vec::as_slice).unwrap_or(&[]) {
            if let Some(d) = indegree.get_mut(j) {
                *d -= 1;
                if *d == 0 {
                    ready.push(j);
                }
            }
        }
    }
    (order.len() == g.nodes.len()).then_some(order)
}

/// Places nodes into columns from `depth`, keeping each column's current top-to-bottom order
/// (or `order_pos` for columns that hold tools when preserving order around unwired tools).
fn place_columns(g: &mut ModelGraph, depth: &[usize], order_pos: Option<&[usize]>) {
    let mut columns: Vec<Vec<usize>> = Vec::new();
    for (i, d) in depth.iter().enumerate() {
        if columns.len() <= *d {
            columns.resize(*d + 1, Vec::new());
        }
        if let Some(c) = columns.get_mut(*d) {
            c.push(i);
        }
    }
    for (c, nodes) in columns.iter_mut().enumerate() {
        let by_order = order_pos.filter(|_| nodes.iter().any(|&i| g.nodes.get(i).is_some_and(|n| n.kind == ModelNodeKind::Tool)));
        if let Some(pos) = by_order {
            nodes.sort_by_key(|&i| pos.get(i).copied().unwrap_or(usize::MAX));
        } else {
            nodes.sort_by(|a, b| {
                let y = |i: &usize| g.nodes.get(*i).map(|n| n.y).unwrap_or_default();
                y(a).total_cmp(&y(b))
            });
        }
        for (r, &i) in nodes.iter().enumerate() {
            if let Some(n) = g.nodes.get_mut(i) {
                n.x = MARGIN + c as f32 * COLUMN;
                n.y = MARGIN + r as f32 * ROW;
            }
        }
    }
}

/// Whether a tool node has no incoming edges or keeps a set input-port value in its parameters.
fn tool_has_unwired_input(g: &ModelGraph, n: &ModelNode) -> bool {
    if n.kind != ModelNodeKind::Tool {
        return false;
    }
    !g.edges.iter().any(|e| e.to == n.id)
        || input_ports(n)
            .into_iter()
            .any(|port| !g.edges.iter().any(|e| e.to == n.id && e.to_port == port.id) && is_set(n.params.get(port.id)))
}

/// Lays out nodes in `order` along the flow: each wired node sits after its upstream edges,
/// and unwired tools stay at or after earlier tools' columns so execution order is preserved.
fn layout_in_order(g: &mut ModelGraph, order: &[usize]) {
    let index: HashMap<String, usize> = g.nodes.iter().enumerate().map(|(i, n)| (n.id.clone(), i)).collect();
    let has_inputs = g.nodes.iter().any(|n| n.kind == ModelNodeKind::Input);
    let unwired: HashSet<usize> = g.nodes.iter().enumerate().filter(|(_, n)| tool_has_unwired_input(g, n)).map(|(i, _)| i).collect();
    let mut depth: Vec<usize> = g.nodes.iter().enumerate().map(|(i, _)| usize::from(has_inputs && unwired.contains(&i))).collect();
    let mut max_tool_depth = 0usize;
    let mut floor = 0usize;
    for &i in order {
        if g.nodes.get(i).is_some_and(|n| n.kind == ModelNodeKind::Tool) {
            if unwired.contains(&i) {
                floor = floor.max(max_tool_depth);
            }
            if let Some(d) = depth.get_mut(i) {
                *d = (*d).max(floor).min(MAX_NODES);
            }
            max_tool_depth = max_tool_depth.max(depth.get(i).copied().unwrap_or(0));
        }
        let Some(id) = g.nodes.get(i).map(|n| n.id.clone()) else { continue };
        let d = depth.get(i).copied().unwrap_or(0);
        for e in g.edges.iter().filter(|e| e.from == id) {
            if let Some(dj) = index.get(&e.to).and_then(|&j| depth.get_mut(j)) {
                *dj = (*dj).max(d + 1).min(MAX_NODES);
            }
        }
    }
    let order_pos = (!unwired.is_empty()).then(|| {
        let mut pos = vec![usize::MAX; g.nodes.len()];
        for (rank, &i) in order.iter().enumerate() {
            if let Some(slot) = pos.get_mut(i) {
                *slot = rank;
            }
        }
        pos
    });
    // Outputs line up in the column after their result.
    place_columns(g, &depth, order_pos.as_deref());
}

/// Lays the nodes out along the flow: each wired node in the column of its longest path from an
/// input, and any unwired tool at or after earlier tools in the current run order.
pub fn layout(g: &mut ModelGraph) {
    let order = topological_order(g).unwrap_or_else(|| (0..g.nodes.len()).collect());
    layout_in_order(g, &order);
}

/// An id not used by any node: `prefix` and the first free number.
pub fn new_id(g: &ModelGraph, prefix: &str) -> String {
    (1..).map(|i| format!("{prefix}{i}")).find(|id| !g.nodes.iter().any(|n| &n.id == id)).unwrap_or_else(|| prefix.to_string())
}

/// The parts of a step's input-port value: for a port that takes many layers, each name between
/// `;`s, trimmed, blanks left out; for one that takes one, the whole value, trimmed.
fn port_parts(value: &str, many: bool) -> impl Iterator<Item = &str> {
    value.split(move |c| many && c == ';').map(str::trim).filter(move |part| !many || !part.is_empty())
}

/// Names to keep and flag when a rename could hide or expose a table.
/// The old input cannot safely follow either collision. An input already
/// using the destination is affected only if the layer now hides its table.
pub fn table_conflicts_on_rename<'a>(
    project: &crate::project::Project,
    old: &'a str,
    new: &'a str,
    collision: bool,
) -> impl Iterator<Item = &'a str> {
    let shadows = !collision && crate::project::find_table(&project.tables, new).is_some();
    let ambiguous = shadows || crate::project::find_table(&project.tables, old).is_some();
    [ambiguous.then_some(old), shadows.then_some(new)].into_iter().flatten()
}

/// Rewrite eligible input nodes, return the number of literal tool inputs still
/// naming the old layer, and add possible matches in unavailable tools to `unchecked`.
pub(crate) fn follow_layer_rename(
    model: &mut crate::project::Model,
    old: &str,
    unchecked: &mut usize,
    rename: &mut impl FnMut(&mut String),
) -> usize {
    let mut renamed_graph = false;
    if let Some(graph) = &mut model.graph {
        for node in &mut graph.nodes {
            if node.kind != ModelNodeKind::Input {
                continue;
            }
            let Some(layer) = &mut node.layer else { continue };
            // Match validation, but preserve the exact spelling on ambiguous inputs.
            if layer.trim() == layer.as_str() {
                let before = layer.clone();
                rename(layer);
                renamed_graph |= *layer != before;
            } else {
                let mut name = layer.trim().to_owned();
                rename(&mut name);
                if name != layer.trim() {
                    *layer = name;
                    renamed_graph = true;
                }
            }
        }
        if renamed_graph {
            let steps = graph_to_steps(graph);
            if !steps.is_empty() {
                model.steps = steps;
            }
        }
    }
    let matches = |name: &str| name.eq_ignore_ascii_case(old);
    inspect_parameter_inputs(
        model,
        |name, _| matches(name),
        |value, step| {
            // Without a spec a string could be a single name, a list or ordinary text.
            let literal = |text: &str| (!step || step_reference(text).is_none()) && matches(text.trim());
            let possible = match value {
                Value::String(text) => literal(text) || (text.contains(';') && port_parts(text, true).any(matches)),
                Value::Array(values) => values.iter().filter_map(Value::as_str).any(literal),
                _ => false,
            };
            *unchecked += usize::from(possible);
        },
    )
}

/// Removal counts both explicit inputs and layer names stored in tool parameters.
pub(crate) fn count_layer_inputs(model: &crate::project::Model, mut matches: impl FnMut(&str) -> bool) -> usize {
    let explicit = model
        .graph
        .iter()
        .flat_map(|graph| &graph.nodes)
        .filter(|node| node.kind == ModelNodeKind::Input)
        .filter_map(|node| node.layer.as_deref())
        .filter(|name| matches(name.trim()))
        .count();
    explicit + count_parameter_inputs(model, |name, _| matches(name))
}

/// A connection replaces the whole saved parameter when the graph runs.
fn count_graph_parameter_inputs(
    graph: &ModelGraph,
    mut matches: impl FnMut(&str, PortKind) -> bool,
    mut unavailable: impl FnMut(&Value, bool),
) -> usize {
    let wired = wired_port_pairs(graph);
    let mut count = 0;
    for node in graph.nodes.iter().filter(|node| node.kind == ModelNodeKind::Tool) {
        let Some(spec) = tool_of(node) else {
            if let Some(params) = node.params.as_object() {
                for (key, value) in params {
                    if !wired.contains(&(node.id.as_str(), key.as_str())) {
                        unavailable(value, false);
                    }
                }
            }
            continue;
        };
        for param in spec.params {
            let Some((kind, many)) = port_kind(param.kind) else { continue };
            if wired.contains(&(node.id.as_str(), param.name)) {
                continue;
            }
            let Some(value) = node.params.get(param.name) else { continue };
            // Graph parameters go straight to the tool, without step substitution.
            if many {
                if let Ok(names) = rustgis_analysis::layer_list(value) {
                    count += names.into_iter().filter(|name| matches(name, kind)).count();
                }
            } else if let Some(name) = value.as_str() {
                count += usize::from(matches(name.trim(), kind));
            }
        }
    }
    count
}

/// Count each matching literal on an unwired graph port, including list entries.
/// Steps share one input per distinct name and can run without graph conversion.
pub(crate) fn count_parameter_inputs(model: &crate::project::Model, matches: impl FnMut(&str, PortKind) -> bool) -> usize {
    inspect_parameter_inputs(model, matches, |_, _| {})
}

fn inspect_parameter_inputs(
    model: &crate::project::Model,
    mut matches: impl FnMut(&str, PortKind) -> bool,
    mut unavailable: impl FnMut(&Value, bool),
) -> usize {
    if let Some(graph) = &model.graph {
        return count_graph_parameter_inputs(graph, matches, unavailable);
    }
    let mut inputs = HashSet::new();
    for step in &model.steps {
        let Some(tool) = rustgis_analysis::resolve_published(&step.tool) else {
            if let Some(params) = step.params.as_object() {
                for value in params.values() {
                    unavailable(value, true);
                }
            }
            continue;
        };
        for param in tool.spec().params {
            let Some((kind, many)) = port_kind(param.kind) else { continue };
            // Join Field takes the first nonblank key, even when it names a step
            // output or a table id. Later aliases cannot supply a layer then.
            let aliases = rustgis_analysis::param_aliases(tool.spec(), param.name);
            let keys = if aliases.is_empty() { std::slice::from_ref(&param.name) } else { aliases };
            let Some(value) = keys.iter().filter_map(|key| step.params.get(*key)).find(|v| is_set(Some(v))) else { continue };
            let mut count = |name: &str| {
                if !name.is_empty() && matches(name, kind) {
                    inputs.insert(name.to_ascii_lowercase());
                }
            };
            // wire substitutes whole strings before the tool splits a list. Each
            // array element is a separate string, but "%1;Countries" is literal.
            match value {
                Value::String(text) if step_reference(text).is_none() => port_parts(text, many).for_each(count),
                Value::Array(values) if many => {
                    for text in values.iter().filter_map(Value::as_str) {
                        if step_reference(text).is_none() {
                            count(text.trim());
                        }
                    }
                }
                _ => {}
            }
        }
    }
    inputs.len()
}

pub(crate) fn step_reference(part: &str) -> Option<usize> {
    part.strip_prefix('%').and_then(|n| n.parse().ok())
}

/// Step substitution sees each whole string before layer lookup trims it
/// or splits a text list. Keep literals that look like references after
/// parsing in the tool parameters, where graph execution leaves them alone.
fn literal_reference(value: &Value, many: bool) -> bool {
    let literal = |text: &str, split| step_reference(text).is_none() && port_parts(text, split).any(|part| step_reference(part).is_some());
    match value {
        Value::String(text) => literal(text, many),
        Value::Array(items) if many => items.iter().filter_map(Value::as_str).any(|text| literal(text, false)),
        _ => false,
    }
}

/// Whether `port` on `node`'s tool accepts file paths when the named layer is not on the map.
fn port_accepts_files(node: &ModelNode, port: &Port) -> bool {
    let Some(spec) = tool_of(node) else { return false };
    if spec.id.starts_with("geolibre:") {
        return true;
    }
    rustgis_analysis::TOOLS.iter().any(|t| std::ptr::eq(t, spec))
        && spec.params.iter().any(|p| p.name == port.id && p.kind == ParamKind::VectorLayers)
}

/// Whether `name` already resolves to a project layer or table for `port`,
/// matching tool execution precedence so project layers named like files stay wired.
fn project_has_input(session: &Session, node: &ModelNode, port: &Port, name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() {
        return false;
    }
    let Some(spec) = tool_of(node) else { return false };
    let builtin_vector_layers = rustgis_analysis::TOOLS.iter().any(|t| std::ptr::eq(t, spec))
        && spec.params.iter().any(|p| p.name == port.id && p.kind == ParamKind::VectorLayers);
    if builtin_vector_layers {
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

fn has_file_input(session: Option<&Session>, node: &ModelNode, port: &Port, value: &Value) -> bool {
    if !port_accepts_files(node, port) {
        return false;
    }
    let is_file = |name: &str| {
        step_reference(name).is_none() && possible_file_path(name) && !session.is_some_and(|s| project_has_input(s, node, port, name))
    };
    match value {
        Value::String(text) => port_parts(text, port.many).any(is_file),
        Value::Array(items) if port.many => items.iter().filter_map(Value::as_str).any(is_file),
        _ => false,
    }
}

/// Text lists use semicolons. Array elements are already separate names.
/// Leave values of other shapes in the tool parameters for normal validation.
fn step_parts<'a>(session: Option<&Session>, node: &ModelNode, port: &Port, value: &'a Value) -> Option<impl Iterator<Item = &'a str>> {
    let many = port.many;
    if literal_reference(value, many) || has_file_input(session, node, port, value) {
        return None;
    }
    let text = value.as_str();
    let list = value
        .as_array()
        .filter(|items| many && !items.is_empty() && items.iter().all(|v| v.as_str().is_some_and(|s| !s.trim().is_empty())));
    if text.is_none() && list.is_none() {
        return None;
    }
    Some(text.into_iter().flat_map(move |v| port_parts(v, many)).chain(list.into_iter().flatten().filter_map(Value::as_str).map(str::trim)))
}

/// A graph from steps run in order (`%n` for step n's output): an input node for each layer
/// the steps read, a tool node per step, laid out. Only [`checked_steps_to_graph`] calls it, which
/// refuses steps past the graph's limits first.
#[cfg(test)]
pub(crate) fn steps_to_graph(steps: &[ModelStep]) -> ModelGraph {
    steps_to_graph_in(None, steps)
}

fn steps_to_graph_in(session: Option<&Session>, steps: &[ModelStep]) -> ModelGraph {
    let mut g = ModelGraph::default();
    let mut inputs: HashMap<String, String> = HashMap::new();
    for (i, st) in steps.iter().enumerate() {
        let id = format!("t{}", i + 1);
        let mut params = match &st.params {
            Value::Object(o) => o.clone(),
            _ => serde_json::Map::new(),
        };
        let node = ModelNode { id: id.clone(), kind: ModelNodeKind::Tool, tool: Some(st.tool.clone()), ..Default::default() };
        for port in input_ports(&node) {
            let Some(value) = st.params.get(port.id) else { continue };
            let Some(parts) = step_parts(session, &node, &port, value) else { continue };
            for part in parts {
                let from = match step_reference(part) {
                    Some(n) if (1..=i).contains(&n) => format!("t{n}"),
                    Some(_) => continue,
                    None => {
                        let next = format!("i{}", inputs.len() + 1);
                        let iid = inputs.entry(part.to_ascii_lowercase()).or_insert_with(|| next.clone()).clone();
                        if iid == next {
                            g.nodes.push(ModelNode {
                                id: iid.clone(),
                                kind: ModelNodeKind::Input,
                                layer: Some(part.to_string()),
                                ..Default::default()
                            });
                        }
                        iid
                    }
                };
                g.edges.push(ModelEdge { from, from_port: OUT.into(), to: id.clone(), to_port: port.id.into() });
            }
            params.remove(port.id);
        }
        g.nodes.push(ModelNode { params: Value::Object(params), ..node });
    }
    // Every edge created above goes strictly forward in `g.nodes`, so node order is step order.
    let order: Vec<usize> = (0..g.nodes.len()).collect();
    layout_in_order(&mut g, &order);
    g
}

/// Converts steps within the graph's supported limits, returning an error instead of truncating.
/// Referenced steps must be earlier and have a layer output.
pub fn checked_steps_to_graph(steps: &[ModelStep]) -> Result<ModelGraph, String> {
    checked_steps_to_graph_for(None, steps)
}

/// Converts steps within the graph's supported limits against `session`, keeping
/// active project layers wired even when their names look like file paths.
pub fn checked_steps_to_graph_in(session: &Session, steps: &[ModelStep]) -> Result<ModelGraph, String> {
    checked_steps_to_graph_for(Some(session), steps)
}

fn checked_steps_to_graph_for(session: Option<&Session>, steps: &[ModelStep]) -> Result<ModelGraph, String> {
    let limit = MAX_NODES / 2;
    if steps.len() > limit {
        return Err(format!(
            "this model has {} steps; graph conversion supports at most {limit}. The original steps have not been changed.",
            steps.len()
        ));
    }
    let mut inputs = HashSet::new();
    let mut edges = 0;
    for (index, step) in steps.iter().enumerate() {
        if !step.params.is_null() && !step.params.is_object() {
            return Err(format!("model step {} needs an object for its parameters", index + 1));
        }
        let node = ModelNode { tool: Some(step.tool.clone()), kind: ModelNodeKind::Tool, ..Default::default() };
        for port in input_ports(&node) {
            let Some(value) = step.params.get(port.id) else { continue };
            let Some(parts) = step_parts(session, &node, &port, value) else {
                // A port cannot be partly wired. Leaving a real reference in
                // the parameters would turn it into a literal during graph Run.
                if port.many
                    && value.as_array().is_some_and(|items| items.iter().filter_map(Value::as_str).any(|s| step_reference(s).is_some()))
                {
                    return Err(format!(
                        "model step {} mixes a step reference with inputs that cannot be wired. Run the original steps or use project layers with unambiguous names before conversion.",
                        index + 1
                    ));
                }
                continue;
            };
            for part in parts {
                match step_reference(part) {
                    Some(n) if !(1..=index).contains(&n) => {
                        return Err(format!(
                            "model step {} uses %{n}, which is not an earlier step. The original steps have not been changed.",
                            index + 1
                        ));
                    }
                    Some(n) => {
                        let has_no_output = steps.get(n.saturating_sub(1)).is_some_and(|previous| {
                            let node = ModelNode { tool: Some(previous.tool.clone()), kind: ModelNodeKind::Tool, ..Default::default() };
                            output_ports(&node).is_empty()
                        });
                        if has_no_output {
                            return Err(format!(
                                "model step {} uses %{n}, but step {n} has no layer output. The original steps have not been changed.",
                                index + 1
                            ));
                        }
                    }
                    None => {
                        inputs.insert(part.to_ascii_lowercase());
                    }
                }
                edges += 1;
                if steps.len() + inputs.len() > MAX_NODES || edges > MAX_EDGES {
                    return Err(format!(
                        "this model exceeds the graph limits of {MAX_NODES} nodes and {MAX_EDGES} connections. The original steps have not been changed."
                    ));
                }
            }
        }
    }
    Ok(steps_to_graph_in(session, steps))
}

/// The graph's tools as steps in run order, edges as layer names (from inputs) and `%n` (from
/// step n); empty when the graph has a loop.
pub fn graph_to_steps(g: &ModelGraph) -> Vec<ModelStep> {
    let Some(order) = topological_order(g) else { return Vec::new() };
    let mut step_of: HashMap<&str, usize> = HashMap::new();
    let mut steps = Vec::new();
    for i in order {
        let Some(n) = g.nodes.get(i).filter(|n| n.kind == ModelNodeKind::Tool) else { continue };
        let mut params = match &n.params {
            Value::Object(o) => o.clone(),
            _ => serde_json::Map::new(),
        };
        for port in input_ports(n) {
            let from: Vec<String> = g
                .edges
                .iter()
                .filter(|e| e.to == n.id && e.to_port == port.id)
                .filter_map(|e| {
                    let up = g.nodes.iter().find(|u| u.id == e.from)?;
                    match up.kind {
                        ModelNodeKind::Input => up.layer.clone(),
                        _ => step_of.get(up.id.as_str()).map(|k| format!("%{k}")),
                    }
                })
                .collect();
            if !from.is_empty() {
                // A reference needs its own element even alone: the output
                // name substituted at run time can contain a semicolon.
                let list = port.many && from.iter().any(|name| name.contains(';') || step_reference(name).is_some());
                params.insert(port.id.into(), if list { json!(from) } else { json!(from.join(";")) });
            }
        }
        steps.push(ModelStep { tool: n.tool.clone().unwrap_or_default(), params: Value::Object(params) });
        step_of.insert(n.id.as_str(), steps.len());
    }
    steps
}

/// Reads a graph from JSON, dropping what can't be used: nodes without an id, repeated ids,
/// edges to missing nodes or to themselves. Bounded in size.
/// Repeated connections into many-valued input ports retain their multiplicity.
pub fn graph_from_json(v: &Value) -> Result<ModelGraph, String> {
    graph_from_json_counted(v).map(|(g, _)| g)
}

/// What [`graph_from_json_counted`] left out of a graph.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GraphDropped {
    /// Nodes that could not be read, had no id, or repeated another's id.
    pub nodes: usize,
    /// Connections that could not be read, joined a missing node or itself, had no input port,
    /// or repeated another.
    pub edges: usize,
    /// Kept nodes whose id was trimmed of spaces or cut to its longest length.
    pub ids: usize,
    /// Kept nodes whose position was not a number (moved to 0, 0) or out of range (clamped).
    pub positions: usize,
    /// Kept nodes whose parameters were not an object, so they were left out.
    pub params: usize,
}

/// The ID used to match inline graph connections.
fn inline_node_id(id: &str) -> &str {
    let id = id.trim();
    id.char_indices().nth(MAX_NODE_ID).and_then(|(end, _)| id.get(..end)).unwrap_or(id)
}

/// Reads a graph as [`graph_from_json`] does, and counts the nodes and connections it left out
/// and the nodes it changed, so a command can say so. Errors when `nodes` is missing or either list is too long.
pub fn graph_from_json_counted(v: &Value) -> Result<(ModelGraph, GraphDropped), String> {
    let nodes = v.get("nodes").and_then(Value::as_array).ok_or("a model graph needs \"nodes\"")?;
    if nodes.len() > MAX_NODES {
        return Err(format!("a model can have at most {MAX_NODES} nodes"));
    }
    let edges = v.get("edges").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    if edges.len() > MAX_EDGES {
        return Err(format!("a model can have at most {MAX_EDGES} connections"));
    }
    let mut g = ModelGraph::default();
    let mut dropped = GraphDropped::default();
    // Ids trimmed or cut, from what the file gave to what is kept: connections naming a node by
    // the id it was given still reach it.
    let mut renamed: Vec<(String, String)> = Vec::new();
    // The ids given to the nodes kept, and to those left out for repeating a kept one's id once
    // trimmed or cut: a connection naming only a left-out node is left out with it, rather than
    // moved onto the node that kept the id.
    let mut given_kept: Vec<String> = Vec::new();
    let mut given_dropped: Vec<String> = Vec::new();
    for n in nodes {
        let Ok(mut node) = serde_json::from_value::<ModelNode>(n.clone()) else {
            dropped.nodes += 1;
            if let Some(id) = n.get("id").and_then(Value::as_str) {
                given_dropped.push(id.to_string());
            }
            continue;
        };
        let id = inline_node_id(&node.id).to_owned();
        if id.is_empty() || g.nodes.iter().any(|m| m.id == id) {
            dropped.nodes += 1;
            if !id.is_empty() {
                given_dropped.push(node.id);
            }
            continue;
        }
        given_kept.push(node.id.clone());
        if id != node.id {
            dropped.ids += 1;
            renamed.push((std::mem::take(&mut node.id), id.clone()));
            node.id = id;
        }
        let (x, y) = (node.x, node.y);
        if !node.x.is_finite() || !node.y.is_finite() {
            node.x = 0.0;
            node.y = 0.0;
        }
        node.x = node.x.clamp(-MAX_NODE_POSITION, MAX_NODE_POSITION);
        node.y = node.y.clamp(-MAX_NODE_POSITION, MAX_NODE_POSITION);
        if node.x.to_bits() != x.to_bits() || node.y.to_bits() != y.to_bits() {
            dropped.positions += 1;
        }
        if !node.params.is_object() && !node.params.is_null() {
            dropped.params += 1;
            node.params = Value::Null;
        }
        g.nodes.push(node);
    }
    for e in edges {
        let Ok(mut e) = serde_json::from_value::<ModelEdge>(e.clone()) else {
            dropped.edges += 1;
            continue;
        };
        let left_out = |end: &String| given_dropped.contains(end) && !given_kept.contains(end);
        if left_out(&e.from) || left_out(&e.to) {
            dropped.edges += 1;
            continue;
        }
        for end in [&mut e.from, &mut e.to] {
            if let Some((_, id)) = renamed.iter().find(|(given, _)| given == end) {
                *end = id.clone();
            }
        }
        let has = |id: &str| g.nodes.iter().any(|n| n.id == id);
        let repeated_input =
            g.nodes.iter().find(|n| n.id == e.to).is_some_and(|n| input_ports(n).iter().any(|p| p.id == e.to_port && p.many));
        if e.from != e.to && has(&e.from) && has(&e.to) && !e.to_port.is_empty() && (repeated_input || !g.edges.contains(&e)) {
            g.edges.push(e);
        } else {
            dropped.edges += 1;
        }
    }
    // A graph with no positions (written by hand or by an agent) is laid out.
    if g.nodes.iter().all(|n| n.x == 0.0 && n.y == 0.0) {
        layout(&mut g);
    }
    Ok((g, dropped))
}

/// How one node fared in a run.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NodeRun {
    pub node: String,
    /// `done`, `pending` (a browser file awaiting delivery), or `error`.
    pub status: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub message: String,
    /// The layer the node handed on, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
}

/// What the last run of a model did.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct RunReport {
    pub model: String,
    pub ok: bool,
    pub nodes: Vec<NodeRun>,
    /// The layers the model kept.
    pub outputs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Correlates browser acknowledgements with this run only, never a newer report.
    #[serde(skip)]
    pending_files: HashMap<u64, String>,
    /// What each step's tool ignores, one line per step (#2307): [`run`] says them once per kind.
    #[serde(skip)]
    ignored: Vec<String>,
}

impl RunReport {
    pub(crate) fn file_delivered(&mut self, id: u64, error: Option<&str>) {
        let Some(node_id) = self.pending_files.remove(&id) else { return };
        let Some(node) = self.nodes.iter_mut().find(|n| n.node == node_id && n.status == "pending") else { return };
        node.status = if error.is_some() { "error" } else { "done" };
        if let Some(error) = error {
            node.message = error.to_string();
            if self.error.is_none() {
                self.error = Some(error.to_string());
            }
        }
        self.ok = self.error.is_none() && self.nodes.iter().all(|n| n.status == "done");
    }
}

/// Runs a graph: its nodes in order, each tool on the layers wired into it, each output renaming
/// its result; then removes the intermediate results. `trusted` is false for a model that came
/// in a file, whose tools may not read or write files. The report is kept in
/// `Session::model_run`, whatever happens. A failed run discards its queued exports, so their
/// nodes become errors rather than waiting for delivery.
pub(crate) fn run(s: &mut Session, op: crate::policy::Authorized<crate::policy::ModelOp>) -> Result<Value, String> {
    let crate::policy::ModelOp { name, graph: g } = op.op();
    let mut report = RunReport { model: name.to_string(), ..Default::default() };
    let res = run_into(s, g, &mut report);
    // The parameters the steps ignore are said once for the run. A failed run's notices go back
    // with its changes, so its error carries them instead.
    let ignored = ignored_summary(&std::mem::take(&mut report.ignored));
    let res = match res {
        Err(e) if !ignored.is_empty() => Err(format!("{e}; {ignored}")),
        res => {
            if !ignored.is_empty() {
                s.warn(ignored);
            }
            res
        }
    };
    if res.is_err() {
        for node in report.nodes.iter_mut().filter(|node| node.status == "pending") {
            node.status = "error";
            node.message = "Queued export discarded because the model run failed.".to_string();
        }
        report.pending_files.clear();
    }
    report.ok = res.is_ok() && !report.nodes.iter().any(|n| n.status == "pending");
    report.error = res.as_ref().err().cloned();
    let out = res.map(|ran| json!({"model": name, "ran": ran, "outputs": report.outputs}));
    s.model_run = Some(report);
    out
}

/// The most kinds of parameter warning a run lists (the rest counted), so a model of many steps
/// that each ignore something stays within what a notice keeps.
const IGNORED_KINDS_SAID: usize = 5;

/// The parameter warnings of a run's steps, one per kind with how many steps give it: "Buffer
/// ignores 'unit' (…) (in 3 steps)". Empty when no step ignores any.
pub(crate) fn ignored_summary(said: &[String]) -> String {
    let mut kinds: Vec<(&str, usize)> = Vec::new();
    for text in said {
        let text = text.as_str();
        match kinds.iter_mut().find(|(k, _)| *k == text) {
            Some((_, n)) => *n += 1,
            None => kinds.push((text, 1)),
        }
    }
    let parts: Vec<String> =
        kinds.iter().take(IGNORED_KINDS_SAID).map(|&(k, n)| if n > 1 { format!("{k} (in {n} steps)") } else { k.to_string() }).collect();
    match kinds.len().saturating_sub(IGNORED_KINDS_SAID) {
        0 => parts.join("; "),
        more => format!("{}; {more} more kinds", parts.join("; ")),
    }
}

/// Validate the graph and reject an imported graph's external tools before executing any node.
/// Trusted graphs retain the normal tool execution and output wiring.
fn run_into(s: &mut Session, g: &ModelGraph, report: &mut RunReport) -> Result<Vec<Value>, String> {
    if let Some(p) = validate(s, g).first() {
        return Err(p.message.clone());
    }
    let order = topological_order(g).ok_or("The model contains a loop.")?;
    // The layer each node hands on, and the layers each tool node added (by id).
    let mut value: HashMap<&str, String> = HashMap::new();
    let mut made: Vec<(&str, Vec<u32>)> = Vec::new();
    // The layer (by id) each tool node handed on, for its output to rename.
    let mut handed: HashMap<&str, u32> = HashMap::new();
    let mut ran = Vec::new();
    let mut file_pending = false;
    let mut tool_completed = false;
    for i in order {
        let Some(n) = g.nodes.get(i) else { continue };
        let upstream = |port: &str| -> Vec<String> {
            g.edges.iter().filter(|e| e.to == n.id && e.to_port == port).filter_map(|e| value.get(e.from.as_str()).cloned()).collect()
        };
        match n.kind {
            ModelNodeKind::Input => {
                let l = n.layer.clone().unwrap_or_default();
                report.nodes.push(NodeRun { node: n.id.clone(), status: "done", message: String::new(), layer: Some(l.clone()) });
                value.insert(n.id.as_str(), l);
            }
            ModelNodeKind::Tool => {
                let tool = tool_of(n).map(|t| t.id).unwrap_or_default();
                let mut params = match &n.params {
                    Value::Object(o) => o.clone(),
                    _ => serde_json::Map::new(),
                };
                for port in input_ports(n) {
                    let from = upstream(port.id);
                    let wired = g.edges.iter().any(|e| e.to == n.id && e.to_port == port.id);
                    if wired && from.is_empty() {
                        let e = format!("{}: the tool before it made no layer for \"{}\"", title(n), port.label);
                        report.nodes.push(NodeRun { node: n.id.clone(), status: "error", message: e.clone(), layer: None });
                        return Err(e);
                    }
                    if !from.is_empty() {
                        // A wired layer name may itself contain the list separator.
                        params.insert(port.id.into(), if port.many { json!(from) } else { json!(from.join(";")) });
                    }
                }
                let params = Value::Object(params);
                let before: HashSet<u32> = s.map().layers.iter().map(|l| l.id).collect();
                let history = s.project.gp_history.len();
                match crate::cmd::gp::run_step(s, tool, &params) {
                    Ok(r) => {
                        // Which of its parameters the tool ignores is said by `run`, once for the
                        // model (#2307). A failing step's error names its own keys already.
                        if let Some(said) = tool_of(n).and_then(|spec| crate::cmd::gp::ignored_params(spec, &params)) {
                            report.ignored.push(said);
                        }
                        let ids: Vec<u32> = s.map().layers.iter().filter(|l| !before.contains(&l.id)).map(|l| l.id).collect();
                        // The first layer it added (else the first output it recorded: a table).
                        let first_id = ids.iter().rev().copied().find(|id| s.map().layer(*id).is_some());
                        if let Some(id) = first_id {
                            handed.insert(n.id.as_str(), id);
                        }
                        let first = first_id.and_then(|id| s.map().layer(id).map(|l| l.name.clone())).or_else(|| {
                            (s.project.gp_history.len() > history)
                                .then(|| s.project.gp_history.last().and_then(|h| h.outputs.first().cloned()))
                                .flatten()
                        });
                        let pending = r.get("pending").and_then(Value::as_bool) == Some(true);
                        file_pending |= pending;
                        tool_completed |= !pending;
                        let status = if pending { "pending" } else { "done" };
                        report.nodes.push(NodeRun { node: n.id.clone(), status, message: String::new(), layer: first.clone() });
                        if pending && let Some(id) = r.get("download").and_then(Value::as_u64) {
                            report.pending_files.insert(id, n.id.clone());
                        }
                        if let Some(f) = first {
                            value.insert(n.id.as_str(), f);
                        }
                        made.push((n.id.as_str(), ids));
                        ran.push(json!({"step": ran.len() + 1, "node": n.id, "tool": tool, "result": r}));
                    }
                    Err(e) => {
                        let e = ErrorCode::with_context(&e, title(n));
                        report.nodes.push(NodeRun { node: n.id.clone(), status: "error", message: e.clone(), layer: None });
                        return Err(e);
                    }
                }
            }
            ModelNodeKind::Output => {
                let Some(layer) = upstream(IN).into_iter().next() else {
                    let e = format!("{}: the tool before it made no layer", title(n));
                    report.nodes.push(NodeRun { node: n.id.clone(), status: "error", message: e.clone(), layer: None });
                    return Err(e);
                };
                let wanted = output_name(n);
                if let Err(e) = check_output_name(&format!("Output '{}'", n.id), wanted) {
                    report.nodes.push(NodeRun { node: n.id.clone(), status: "error", message: e.clone(), layer: None });
                    return Err(e);
                }
                // A tool's own layer is renamed; an input passed straight through (or a tool's
                // table) stays as it is.
                let source = g.edges.iter().find(|e| e.to == n.id && e.to_port == IN).and_then(|e| handed.get(e.from.as_str()).copied());
                let kept = match source {
                    Some(id) => rename(s, id, wanted).unwrap_or(layer),
                    None => layer,
                };
                // Tools after the renamed one read it by its new name.
                if let Some(e) = g.edges.iter().find(|e| e.to == n.id && e.to_port == IN) {
                    value.insert(e.from.as_str(), kept.clone());
                }
                report.nodes.push(NodeRun { node: n.id.clone(), status: "done", message: String::new(), layer: Some(kept.clone()) });
                report.outputs.push(kept.clone());
                value.insert(n.id.as_str(), kept);
            }
        }
    }
    // Intermediate results: the layers of tools whose output feeds only other tools.
    for (id, layers) in &made {
        let mut to = g.edges.iter().filter(|e| e.from == *id).filter_map(|e| g.nodes.iter().find(|n| n.id == e.to));
        let feeds_tools_only = to.clone().next().is_some() && to.all(|n| n.kind == ModelNodeKind::Tool);
        if feeds_tools_only {
            crate::cmd::layer::drop_layers(s, layers);
            for l in layers {
                s.map_mut().set_group(*l, None);
            }
        }
    }
    // Tools at the end of the flow with no output node keep their results too.
    for (id, layers) in &made {
        if !g.edges.iter().any(|e| e.from == *id) {
            report.outputs.extend(layers.iter().filter_map(|l| s.map().layer(*l).map(|l| l.name.clone())));
        }
    }
    if s.active_layer.is_some_and(|a| s.map().layer(a).is_none()) {
        s.active_layer = s.map().layers.first().map(|l| l.id);
    }
    // Queued bytes alone are request-only; completed tools still need the model's undo step.
    s.request_only = file_pending && !tool_completed;
    Ok(ran)
}

/// Renames layer `id` to `wanted` (made unique among the map's other layers) and returns the
/// name it got; `None` when the map no longer has it.
fn rename(s: &mut Session, id: u32, wanted: &str) -> Option<String> {
    let m = s.map_mut();
    m.layer(id)?;
    let taken = |n: &str| m.layers.iter().any(|l| l.id != id && l.name.eq_ignore_ascii_case(n));
    let mut name = wanted.to_string();
    let mut k = 1;
    while taken(&name) && k < 10_000 {
        k += 1;
        name = format!("{wanted} {k}");
    }
    if let Some(i) = m.layer_index(id)
        && let Some(l) = m.layers.get_mut(i)
    {
        l.name = name.clone();
        l.dataset.name = name.clone();
    }
    Some(name)
}

/// Tools whose result is one new layer named as `output` says (a test runs each), so a script can
/// name it and read it.
pub(crate) const SCRIPT_NAMED: &[&str] = &[
    "a5Aggregate",
    "a5Grid",
    "bendLines",
    "buffer",
    "checkGeometry",
    "clip",
    "contour",
    "convexHull",
    "countPoints",
    "dissolve",
    "erase",
    "featureEnvelopeToPolygon",
    "featureToPoint",
    "featureVerticesToPoints",
    "identity",
    "idwInterpolation",
    "intersect",
    "kernelDensity",
    "merge",
    "near",
    "pointsAlongLines",
    "polygonToLine",
    "repairGeometry",
    "serviceArea",
    "simplify",
    "spatialJoin",
    "splitLineAtVertices",
    "symmetricalDifference",
    "textureShading",
    "tissot",
    "union",
    "unsplitLine",
    "update",
    "xyTableToPoint",
    "zonalStats",
];

/// Tools that add no layer (a selection, a change in place, a table): written as they are, and
/// refused when another tool reads them.
pub(crate) const SCRIPT_NO_LAYER: &[&str] = &[
    "calculateGeometry",
    "compareRepairs",
    "odCostMatrix",
    "pivotTable",
    "selectByAttributes",
    "selectByLocation",
    "summaryStatistics",
    "tabulateArea",
    "tabulateIntersection",
];

/// A graph written as Script pane lines.
pub(crate) struct Script {
    pub text: String,
    /// The layer each tool node's line makes, by node id.
    pub layers: serde_json::Map<String, Value>,
    /// How many names asked for were taken, and so written numbered.
    pub numbered: usize,
}

/// The graph as Script pane lines, one `gp.run` per tool in run order, without running anything.
/// Every layer a line makes is named by the line, a name free on the map, so what reads it is
/// certain; what a script can't be certain of is refused. The intermediate results a run removes
/// are kept, their `layer.remove` lines commented out.
pub(crate) fn script(s: &Session, g: &ModelGraph) -> Result<Script, String> {
    if let Some(p) = validate(s, g).first() {
        return Err(p.message.clone());
    }
    let order = topological_order(g).ok_or("The model contains a loop.")?;
    let steps = || order.iter().filter_map(|&i| g.nodes.get(i));
    // Names no line may take, lowercased as they are matched: the map's layers, and what the
    // inputs read (a table's name too, which a layer of that name would hide).
    let mut taken: HashSet<String> = s.map().layers.iter().map(|l| l.name.to_ascii_lowercase()).collect();
    taken.extend(g.nodes.iter().filter_map(|n| n.layer.as_ref().map(|l| l.to_ascii_lowercase())));
    // The layers typed into a tool rather than wired.
    let typed = |n: &ModelNode| -> Vec<String> {
        let mut out = Vec::new();
        for port in input_ports(n) {
            match n.params.get(port.id) {
                _ if g.edges.iter().any(|e| e.to == n.id && e.to_port == port.id) => {}
                Some(Value::String(v)) => out.extend(port_parts(v, port.many).filter(|x| !x.is_empty()).map(str::to_string)),
                Some(Value::Array(a)) => out.extend(a.iter().filter_map(Value::as_str).map(str::trim).map(str::to_string)),
                _ => {}
            }
        }
        out
    };
    taken.extend(g.nodes.iter().flat_map(&typed).map(|x| x.to_ascii_lowercase()));
    // Each named tool's name, from a replay of the run: a tool's own `output` is taken when it
    // runs (numbered "x (2)", as a new layer is) and held until an output node renames it
    // ("x 2"). Results nothing named go last, so none takes a name asked for.
    let mut names: HashMap<&str, (String, bool)> = HashMap::new();
    let mut free = |wanted: &str, new_layer: bool, held: Option<&String>| {
        if let Some(held) = held {
            taken.remove(&held.to_ascii_lowercase());
        }
        let mut name = wanted.to_string();
        let mut k = 1;
        while !taken.insert(name.to_ascii_lowercase()) {
            k += 1;
            name = if new_layer { format!("{wanted} ({k})") } else { format!("{wanted} {k}") };
        }
        let numbered = name != wanted;
        (name, numbered)
    };
    let named = |n: &ModelNode| tool_of(n).filter(|t| n.kind == ModelNodeKind::Tool && SCRIPT_NAMED.contains(&t.id));
    for n in steps() {
        if named(n).is_some() {
            if let Some(own) = n.params.get("output").and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty()) {
                names.insert(n.id.as_str(), free(own, true, None));
            }
        } else if n.kind == ModelNodeKind::Output
            && let Some(from) = g.edges.iter().find(|e| e.to == n.id).and_then(|e| steps().find(|m| m.id == e.from))
            && named(from).is_some()
        {
            let wanted = output_name(n);
            let name = free(wanted, false, names.get(from.id.as_str()).map(|(held, _)| held));
            names.insert(from.id.as_str(), name);
        }
    }
    for n in steps() {
        if let Some(tool) = named(n) {
            let (name, _) = names.entry(n.id.as_str()).or_insert_with(|| free(tool.name, false, None));
            // Checked as numbered: a tool that cuts a name would cut the number off.
            check_output_name(tool.name, name)?;
        }
    }
    let numbered = names.values().filter(|(_, numbered)| *numbered).count();
    // What each node hands on.
    let mut value: HashMap<&str, String> = HashMap::new();
    let (mut lines, mut intermediate) = (Vec::new(), Vec::new());
    let mut layers = serde_json::Map::new();
    for n in steps() {
        if n.kind == ModelNodeKind::Input {
            value.insert(n.id.as_str(), n.layer.clone().unwrap_or_default());
            continue;
        }
        let Some(tool) = tool_of(n).filter(|_| n.kind == ModelNodeKind::Tool) else { continue };
        let mut params = match &n.params {
            Value::Object(o) => o.clone(),
            _ => serde_json::Map::new(),
        };
        for port in input_ports(n) {
            let from: Vec<&str> = g
                .edges
                .iter()
                .filter(|e| e.to == n.id && e.to_port == port.id)
                .filter_map(|e| value.get(e.from.as_str()).map(String::as_str))
                .collect();
            if !from.is_empty() {
                // A list for many layers, as a layer's name may hold the `;` that joins them.
                params.insert(port.id.into(), if port.many { json!(from) } else { json!(from.join(";")) });
            }
        }
        // A layer typed in, not wired, may be one a run makes under a name the script doesn't.
        let missing = |x: &String| s.map().layer_by_name(x).is_none() && crate::project::find_table(&s.project.tables, x).is_none();
        if let Some(x) = typed(n).into_iter().find(missing) {
            return Err(format!("{}: \"{x}\" isn't on the map, so a script can't tell which layer it reads", tool.name));
        }
        let feeds = |kind: ModelNodeKind| g.edges.iter().any(|e| e.from == n.id && g.nodes.iter().any(|m| m.id == e.to && m.kind == kind));
        let read = feeds(ModelNodeKind::Tool);
        if let Some((name, _)) = names.remove(n.id.as_str()) {
            if read && !feeds(ModelNodeKind::Output) {
                intermediate.push(format!("# layer.remove {}", json!({"layer": name})));
            }
            params.insert("output".into(), json!(name));
            layers.insert(n.id.clone(), json!(name));
            value.insert(n.id.as_str(), name);
        } else if crate::cmd::gp::writes_files(tool) {
            // So no script of a model, one passed from a file's included, writes a file.
            return Err(format!("{}: it writes a file, which a script from a model doesn't", tool.name));
        } else if SCRIPT_NO_LAYER.contains(&tool.id) {
            // A run fails at an output node with no layer to name.
            if read || feeds(ModelNodeKind::Output) {
                return Err(format!("{}: it makes no new layer, so a script can't say what the next node reads", tool.name));
            }
        } else {
            return Err(format!("{}: a script can't write it, as the name of its result isn't known before it runs", tool.name));
        }
        lines.push(format!("gp.run {}", json!({"tool": tool.id, "params": params})));
    }
    if !intermediate.is_empty() {
        lines.push("# Intermediate layers, which Run Model removes:".into());
        lines.append(&mut intermediate);
    }
    let tool = |id: &str| g.nodes.iter().any(|n| n.id == id && n.kind == ModelNodeKind::Tool);
    if g.edges.iter().any(|e| tool(&e.from) && tool(&e.to)) {
        lines.insert(0, "# Lines read each other's layers by name: on a map that already has them, rename or remove those first.".into());
    }
    Ok(Script { text: lines.join("\n"), layers, numbered })
}

/// The JSON a model file holds (`*.model.json`).
pub const SCHEMA: &str = "https://rustgis.app/schemas/model-graph-v1.json";

/// The model-file version understood by this reader and emitted by this writer.
pub(crate) const FILE_VERSION: &str = "1.0.0";
/// Web tools store steps under a separate, integer version marker.
pub(crate) const WEB_TOOL_VERSION: u64 = 1;

/// Keep unknown fields visible at the file boundary without changing the command data types.
#[derive(Deserialize)]
struct ImportItem<T> {
    #[serde(flatten)]
    known: T,
    #[serde(flatten)]
    extra: HashMap<String, Value>,
}

/// What a file that is no model or web tool is refused with.
pub(crate) const NOT_A_MODEL: &str = "not a RustGIS model or web tool (no graph or steps)";

/// Check declared versions, required capabilities (`requires`, as a project's; see
/// [`crate::project::CAPABILITIES`]) and model contents before import can discard data. Missing
/// versions are legacy files. The stricter field checks apply only to file import.
pub(crate) fn check_file(v: &Value) -> Result<(), String> {
    let graph = v.get("graph");
    // A model by its schema, a web tool by its format, even when a newer RustGIS changed what it
    // holds: told to update.
    let model = graph.is_some() || v.get("$schema").and_then(Value::as_str) == Some(SCHEMA);
    let tool = v.get("steps").is_some() || v.get("format").and_then(Value::as_str) == Some("RustGIS web tool");
    // Some other file (GeoJSON, a project) is said to be one, not told to update RustGIS.
    if !model && !tool {
        return Err(NOT_A_MODEL.into());
    }
    if let Some(version) = v.get("version") {
        let supported = if model { version.as_str() == Some(FILE_VERSION) } else { version.as_u64() == Some(WEB_TOOL_VERSION) };
        if !supported {
            return Err("this model or web tool has an unsupported version. Update RustGIS to import it.".into());
        }
    }
    crate::project::check_requires(v.get("requires"), "model or web tool", "import")?;
    if graph.is_none() && v.get("steps").is_none() {
        // Identified as one by its schema or format above, but holding neither.
        return Err("a RustGIS model or web tool with neither graph nor steps".into());
    }
    if graph.is_some() && v.get("steps").is_some() {
        return Err("a model file cannot contain both a graph and steps. Choose one representation before importing it.".into());
    }
    let fields: &[&str] = if graph.is_some() {
        &["$schema", "version", "requires", "name", "graph"]
    } else {
        &["format", "version", "requires", "name", "steps", "parameters"]
    };
    if v.as_object().is_some_and(|file| file.keys().any(|key| !fields.contains(&key.as_str()))) {
        return Err("model file has unsupported fields. Update RustGIS to import this model.".into());
    }
    if let Some(graph) = graph {
        let nodes = graph.get("nodes").and_then(Value::as_array).ok_or("a model graph needs \"nodes\"")?;
        if nodes.len() > MAX_NODES {
            return Err(format!("a model can have at most {MAX_NODES} nodes"));
        }
        if graph.as_object().is_some_and(|g| g.keys().any(|k| !matches!(k.as_str(), "nodes" | "edges"))) {
            return Err("model graph has unsupported fields. Update RustGIS to import this model.".into());
        }
        for (index, node) in nodes.iter().enumerate() {
            let node = ImportItem::<ModelNode>::deserialize(node)
                .map_err(|_| format!("model node {} is unsupported or malformed. Update RustGIS to import this model.", index + 1))?;
            if !node.extra.is_empty() {
                return Err(format!("model node {} has unsupported fields. Update RustGIS to import this model.", index + 1));
            }
            if node.known.id.trim() != node.known.id || node.known.id.chars().nth(MAX_NODE_ID).is_some() {
                return Err(format!(
                    "model node {} has an ID that would be trimmed or truncated. Use at most {MAX_NODE_ID} characters without surrounding whitespace.",
                    index + 1
                ));
            }
            if !(-MAX_NODE_POSITION..=MAX_NODE_POSITION).contains(&node.known.x)
                || !(-MAX_NODE_POSITION..=MAX_NODE_POSITION).contains(&node.known.y)
            {
                return Err(format!(
                    "model node {} has a position outside the supported canvas bounds (-{MAX_NODE_POSITION} to {MAX_NODE_POSITION})",
                    index + 1
                ));
            }
            if !node.known.params.is_null() && !node.known.params.is_object() {
                return Err(format!("model node {} needs an object for its parameters", index + 1));
            }
        }
        let edges = match graph.get("edges") {
            None => &[][..],
            Some(edges) => edges.as_array().map(Vec::as_slice).ok_or("a model graph's connections must be an array")?,
        };
        if edges.len() > MAX_EDGES {
            return Err(format!("a model can have at most {MAX_EDGES} connections"));
        }
        for (index, edge) in edges.iter().enumerate() {
            let edge = ImportItem::<ModelEdge>::deserialize(edge).map_err(|_| format!("model connection {} is malformed", index + 1))?;
            if !edge.extra.is_empty() {
                return Err(format!("model connection {} has unsupported fields. Update RustGIS to import this model.", index + 1));
            }
        }
        let normalized = graph_from_json(graph)?;
        let lost_nodes = nodes.len().saturating_sub(normalized.nodes.len());
        let lost_edges = edges.len().saturating_sub(normalized.edges.len());
        if lost_nodes > 0 || lost_edges > 0 {
            return Err(format!(
                "this model would discard {lost_nodes} node(s) and {lost_edges} connection(s): empty or duplicate node IDs, repeated connections into a single-input port, or invalid connections. Fix them before importing it."
            ));
        }
        let by_id: HashMap<&str, &ModelNode> = normalized.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        let mut single_inputs = HashSet::new();
        for (index, edge) in normalized.edges.iter().enumerate() {
            let from_known = by_id.get(edge.from.as_str()).is_some_and(|n| output_ports(n).iter().any(|p| p.id == edge.from_port));
            let to_port = by_id.get(edge.to.as_str()).and_then(|n| input_ports(n).into_iter().find(|p| p.id == edge.to_port));
            if !from_known || to_port.is_none() {
                return Err(format!(
                    "model connection {} refers to an unsupported port. Update RustGIS or fix the connection before importing this model.",
                    index + 1
                ));
            }
            if let Some(input) = by_id.get(edge.from.as_str()).filter(|n| n.kind == ModelNodeKind::Input) {
                let layer = input.layer.as_deref().filter(|layer| !layer.trim().is_empty()).ok_or_else(|| {
                    format!(
                        "model connection {} has an input without a layer. Choose a layer for this input before importing this model.",
                        index + 1
                    )
                })?;
                if by_id.get(edge.to.as_str()).is_some_and(|n| n.kind == ModelNodeKind::Tool)
                    && (layer.trim() != layer || layer.strip_prefix('%').and_then(|n| n.parse::<usize>().ok()).is_some())
                {
                    return Err(format!(
                        "model connection {} has an input layer name that cannot be represented in steps. Rename the layer to avoid surrounding whitespace or numeric %n references before importing this model.",
                        index + 1
                    ));
                }
            }
            if to_port.is_some_and(|p| !p.many) && !single_inputs.insert((edge.to.as_str(), edge.to_port.as_str())) {
                return Err(format!(
                    "model connection {} duplicates a single-valued input port. Keep one connection to this port before importing this model.",
                    index + 1
                ));
            }
        }
        if topological_order(&normalized).is_none() {
            return Err("this model contains a loop and cannot be converted to steps. Fix the loop before importing it.".into());
        }
    } else if let Some(steps) = v.get("steps") {
        let steps = steps.as_array().ok_or("model steps must be an array")?;
        if steps.len() > MAX_NODES {
            return Err(format!("a model can have at most {MAX_NODES} steps"));
        }
        for (index, step) in steps.iter().enumerate() {
            let step = ImportItem::<ModelStep>::deserialize(step)
                .map_err(|_| format!("model step {} is unsupported or malformed. Update RustGIS to import this model.", index + 1))?;
            if !step.extra.is_empty() {
                return Err(format!("model step {} has unsupported fields. Update RustGIS to import this model.", index + 1));
            }
            if !step.known.params.is_null() && !step.known.params.is_object() {
                return Err(format!("model step {} needs an object for its parameters", index + 1));
            }
        }
    }
    Ok(())
}

/// A graph's current file envelope, requiring any capabilities an older reader would misread.
/// Imports also accept legacy envelopes without a version.
pub fn to_file(name: &str, g: &ModelGraph) -> Value {
    let mut file = json!({"$schema": SCHEMA, "version": FILE_VERSION, "name": name, "graph": g});
    let required = crate::project::model_capabilities(&[], Some(g));
    if !required.is_empty() {
        file["requires"] = json!(required);
    }
    file
}

/// Web tools have only steps. A graph input wired to a tool port or an unwired
/// tool layer parameter named like a step output cannot be published without
/// changing the selected data.
pub(crate) fn check_web_tool_inputs(graph: &ModelGraph) -> Result<(), String> {
    let err =
        |name: &str| Err(format!("Web tools read '{name}' as a step output. Rename the input layer and save the model before sharing it."));
    let tool_ports: HashSet<(&str, &str)> = graph
        .nodes
        .iter()
        .filter(|n| n.kind == ModelNodeKind::Tool)
        .flat_map(|n| input_ports(n).into_iter().map(move |p| (n.id.as_str(), p.id)))
        .collect();
    let wired_to_tool: HashSet<&str> =
        graph.edges.iter().filter(|e| tool_ports.contains(&(e.to.as_str(), e.to_port.as_str()))).map(|e| e.from.as_str()).collect();
    let wired_ports = wired_port_pairs(graph);
    for node in &graph.nodes {
        match node.kind {
            ModelNodeKind::Input => {
                if wired_to_tool.contains(node.id.as_str())
                    && let Some(name) = node.layer.as_deref().filter(|name| step_reference(name).is_some())
                {
                    return err(name);
                }
            }
            ModelNodeKind::Tool => {
                let Some(obj) = node.params.as_object() else { continue };
                let check_val = |value: &Value, many: bool| -> Result<(), String> {
                    match value {
                        Value::String(name) if step_reference(name).is_some() => err(name),
                        Value::Array(items) if many => {
                            if let Some(name) = items.iter().filter_map(Value::as_str).find(|s| step_reference(s).is_some()) {
                                return err(name);
                            }
                            Ok(())
                        }
                        _ => Ok(()),
                    }
                };
                if let Some(spec) = tool_of(node) {
                    for p in spec.params {
                        let Some((_, many)) = port_kind(p.kind) else { continue };
                        if wired_ports.contains(&(node.id.as_str(), p.name)) {
                            continue;
                        }
                        if let Some(value) = obj.get(p.name) {
                            check_val(value, many)?;
                        }
                    }
                } else {
                    for (key, value) in obj {
                        if !wired_ports.contains(&(node.id.as_str(), key.as_str())) {
                            check_val(value, true)?;
                        }
                    }
                }
            }
            ModelNodeKind::Output => {}
        }
    }
    Ok(())
}

/// Web tools save only steps and their exposed defaults, with capabilities of those steps.
pub(crate) fn to_web_tool_file(name: &str, steps: &[ModelStep]) -> Value {
    let params: Vec<Value> = steps
        .iter()
        .enumerate()
        .flat_map(|(i, st)| {
            st.params.as_object().into_iter().flatten().map(move |(k, v)| json!({"step": i + 1, "tool": st.tool, "name": k, "default": v}))
        })
        .collect();
    let mut file = json!({"format": "RustGIS web tool", "version": WEB_TOOL_VERSION, "name": name, "steps": steps, "parameters": params});
    let required = crate::project::model_capabilities(steps, None);
    if !required.is_empty() {
        file["requires"] = json!(required);
    }
    file
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::Project;

    /// A run's ignored-parameter warning lists at most five kinds, and counts the rest, so a long
    /// model's warning still fits a notice; a kind given by several steps says how many.
    #[test]
    fn ignored_summary_lists_five_kinds_and_counts_the_rest() {
        assert_eq!(ignored_summary(&[]), "");
        let mut said: Vec<String> = (0..7).map(|i| format!("Tool{i} ignores 'x'")).collect();
        said.push("Tool0 ignores 'x'".to_string());
        let text = ignored_summary(&said);
        assert!(text.starts_with("Tool0 ignores 'x' (in 2 steps); Tool1 ignores 'x'; "), "{text}");
        assert!(text.ends_with("Tool4 ignores 'x'; 2 more kinds"), "{text}");
        assert!(!text.contains("Tool5"), "{text}");
    }

    /// Graph and web-tool envelopes reflect only their saved executable payload, and default
    /// km² remains readable without the capability even if the omitted representation needs it.
    #[test]
    fn tabulate_unit_files_require_only_the_saved_payload_capability() {
        for unit in [None, Some("km2"), Some("ac")] {
            let mut params = json!({"zones":"Zones", "classes":"Classes"});
            if let Some(unit) = unit {
                params["areaUnit"] = json!(unit);
            }
            let mut graph = ModelGraph {
                nodes: vec![ModelNode {
                    id: "t".into(),
                    kind: ModelNodeKind::Tool,
                    tool: Some("tabulateIntersection".into()),
                    params: params.clone(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            let steps = vec![ModelStep { tool: "tabulateIntersection".into(), params }];
            let mut project = Project::default();
            let mut omitted = graph.clone();
            omitted.nodes[0].params["areaUnit"] = json!("ac");
            project.models.push(crate::project::Model { name: "Tabulate".into(), steps, graph: Some(omitted) });
            let mut session = Session::new(project);
            let (_, bytes, _) = crate::cmd::sharing::share_bytes(&mut session, "webTool", &json!({"model":"Tabulate"})).unwrap();
            for file in [to_file("Tabulate", &graph), serde_json::from_slice::<Value>(&bytes).unwrap()] {
                if unit == Some("ac") {
                    assert_eq!(file["requires"], json!(["tabulate-intersection-unit"]));
                } else {
                    assert!(file.get("requires").is_none());
                }
                check_file(&file).unwrap();
                let mut future = file;
                future["requires"] = json!(["future-area-unit"]);
                assert!(check_file(&future).unwrap_err().contains("future-area-unit"));
            }
            graph.nodes[0].kind = ModelNodeKind::Input;
            assert!(to_file("Input", &graph).get("requires").is_none());
        }
        let steps = [ModelStep { tool: "buffer".into(), params: json!({"areaUnit":"ac"}) }];
        assert!(to_web_tool_file("Other", &steps).get("requires").is_none());
    }

    /// Adding either capability must preserve the other in project, graph and web-tool headers.
    #[test]
    fn saved_command_capabilities_accumulate_independently() {
        let mut steps = vec![
            ModelStep { tool: "raster.function".into(), params: json!({"function":"slope", "units":"percent"}) },
            ModelStep { tool: "tabulateIntersection".into(), params: json!({"areaUnit":"ac"}) },
        ];
        for expected in [json!(["slope-percent", "tabulate-intersection-unit"]), json!(["slope-percent"]), json!([])] {
            let graph = ModelGraph {
                nodes: steps
                    .iter()
                    .enumerate()
                    .map(|(i, step)| ModelNode {
                        id: i.to_string(),
                        kind: ModelNodeKind::Tool,
                        tool: Some(step.tool.clone()),
                        params: step.params.clone(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            };
            let mut project = Project::default();
            project.models.push(crate::project::Model { name: "Both".into(), steps: steps.clone(), graph: Some(graph.clone()) });
            for file in [serde_json::to_value(&project).unwrap(), to_file("Both", &graph), to_web_tool_file("Both", &steps)] {
                assert_eq!(file.get("requires").cloned().unwrap_or_else(|| json!([])), expected);
            }
            steps.pop();
        }
    }

    /// File headers follow only the graph/steps actually written, for both function commands.
    /// The ordinary degree forms keep their existing envelopes without a requires field.
    #[test]
    fn percent_slope_files_require_the_saved_payload_capability() {
        for units in [None, Some("degrees"), Some("percent")] {
            let mut slope = json!({"function": "slope"});
            if let Some(units) = units {
                slope["units"] = json!(units);
            }
            for (id, params) in [("raster.function", slope.clone()), ("raster.functionChain", json!({"steps": [slope]}))] {
                let mut graph = ModelGraph {
                    nodes: vec![ModelNode {
                        id: "s".into(),
                        kind: ModelNodeKind::Tool,
                        tool: Some(id.into()),
                        params: params.clone(),
                        ..Default::default()
                    }],
                    ..Default::default()
                };
                let steps = [ModelStep { tool: id.into(), params }];
                let mut project = Project::default();
                // Web tools omit this graph, so it must not affect the header of degree steps.
                let percent_graph = serde_json::from_value(json!({"nodes": [
                    {"id": "s", "kind": "tool", "tool": "raster.function", "params": {"function": "slope", "units": "percent"}}
                ]}))
                .unwrap();
                project.models.push(crate::project::Model { name: "Slope".into(), steps: steps.to_vec(), graph: Some(percent_graph) });
                let mut session = Session::new(project);
                let (_, bytes, _) = crate::cmd::sharing::share_bytes(&mut session, "webTool", &json!({"model": "Slope"})).unwrap();
                let web_tool = serde_json::from_slice::<Value>(&bytes).unwrap();
                for file in [to_file("Slope", &graph), web_tool] {
                    if units == Some("percent") {
                        assert_eq!(file["requires"], json!(["slope-percent"]));
                    } else {
                        assert!(file.get("requires").is_none());
                    }
                    check_file(&file).unwrap();
                }
                graph.nodes[0].kind = ModelNodeKind::Input;
                assert!(to_file("Input", &graph).get("requires").is_none());
            }
        }
        let steps = [ModelStep { tool: "other".into(), params: json!({"function": "slope", "units": "percent"}) }];
        assert!(to_web_tool_file("Other", &steps).get("requires").is_none());
    }

    fn session() -> Session {
        let mut s = Session::new(Project::default());
        let mut points = rustgis_data::Dataset::new("Points", rustgis_data::GeometryType::Point, Vec::new());
        points.push_next(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(20.0, 30.0))), Vec::new());
        s.map_mut().add_layer(rustgis_map::Layer::new(0, points));
        s.queue_gp_files = true;
        s.mark_saved();
        s
    }

    fn file_graph() -> Value {
        json!({"nodes": [
            {"id": "file", "kind": "tool", "tool": "vectorToPmtiles",
             "params": {"input": "Points", "minZoom": 0, "maxZoom": 0}}
        ], "edges": []})
    }

    fn run_files(s: &mut Session, graph: Value) -> Vec<u64> {
        let result = s.run("model.run", &json!({"graph": graph})).unwrap();
        assert!(result["ran"].as_array().unwrap().iter().all(|r| r["result"]["pending"] == true));
        s.take_gp_files()
            .into_iter()
            .map(|(id, _, bytes)| {
                assert!(bytes.starts_with(b"PMTiles\x03"));
                id
            })
            .collect()
    }

    #[test]
    fn queued_file_does_not_hide_undo_for_prior_model_tools() {
        // Other native connection tests rotate process-wide accounts. This local-byte/undo
        // scenario must not acquire their account changes between producing and delivering bytes.
        #[cfg(not(target_arch = "wasm32"))]
        if std::env::var_os("RUSTGIS_MODEL_FILE_CHILD").is_none() {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "model::tests::queued_file_does_not_hide_undo_for_prior_model_tools", "--nocapture"])
                .env("RUSTGIS_MODEL_FILE_CHILD", "1")
                .output()
                .unwrap();
            assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(String::from_utf8_lossy(&out.stdout).contains("1 passed"));
            return;
        }
        let mut s = session();
        let depth = s.undo_depth();
        let graph = json!({"nodes": [
            {"id": "points", "kind": "input", "layer": "Points"},
            {"id": "buffer", "kind": "tool", "tool": "buffer", "params": {"distance": 100}},
            {"id": "output", "kind": "output", "name": "Buffered"},
            {"id": "file", "kind": "tool", "tool": "vectorToPmtiles", "params": {"minZoom": 0, "maxZoom": 0}}
        ], "edges": [
            {"from": "points", "fromPort": "out", "to": "buffer", "toPort": "input"},
            {"from": "buffer", "fromPort": "out", "to": "output", "toPort": "in"},
            {"from": "buffer", "fromPort": "out", "to": "file", "toPort": "input"}
        ]});
        s.run("model.run", &json!({"graph": graph})).unwrap();
        assert!(s.map().layer_by_name("Buffered").is_some());
        assert_eq!(s.project.gp_history.len(), 1, "only the buffer has completed");
        assert!(!s.model_run.as_ref().unwrap().ok);
        assert!(s.model_run.as_ref().unwrap().nodes.iter().any(|n| n.node == "file" && n.status == "pending"));
        let files = s.take_gp_files();
        assert_eq!(files.len(), 1, "{:?}", s.notices);
        assert!(files[0].2.starts_with(b"PMTiles\x03"));
        assert!(s.dirty());
        assert_eq!(s.undo_depth(), depth + 1);
        assert!(s.undo());
        assert!(s.map().layer_by_name("Buffered").is_none());
        assert_eq!(s.map().layers.len(), 1);
        assert!(s.project.gp_history.is_empty());
        assert!(!s.dirty(), "undo restores the pre-model saved state");
    }

    #[test]
    fn file_only_model_still_skips_an_empty_undo_step_and_completes_on_delivery() {
        let mut s = session();
        let depth = s.undo_depth();
        let ids = run_files(&mut s, file_graph());
        assert_eq!(ids.len(), 1);
        assert!(!s.dirty());
        assert_eq!(s.undo_depth(), depth);
        assert!(!s.model_run.as_ref().unwrap().ok);
        s.run("gp.fileDelivered", &json!({"id": ids[0]})).unwrap();
        let report = s.model_run.as_ref().unwrap();
        assert!(report.ok);
        assert_eq!(report.nodes[0].status, "done");
        assert_eq!(report.error, None);
        assert!(s.project.gp_history[0].ok);
    }

    #[test]
    fn later_tool_failure_discards_queued_exports_and_keeps_a_terminal_failed_report() {
        let mut s = session();
        let previous_id = s.next_pending;
        let graph = json!({"nodes": [
            {"id": "file", "kind": "tool", "tool": "vectorToPmtiles", "x": 0,
             "params": {"input": "Points", "minZoom": 0, "maxZoom": 0}},
            {"id": "failure", "kind": "tool", "tool": "buffer", "x": 100,
             "params": {"input": "Missing", "distance": 100}}
        ], "edges": []});
        let error = s.run("model.run", &json!({"graph": graph})).unwrap_err();
        let discarded_id = s.next_pending;
        assert_eq!(discarded_id, previous_id.wrapping_add(1), "the export queued before the later tool failed");
        assert!(s.take_gp_files().is_empty());
        assert!(s.file_outputs.is_empty(), "discarded exports cannot await delivery");
        let report = s.model_run.as_ref().unwrap();
        assert!(!report.ok);
        assert_eq!(report.error.as_deref(), Some(error.as_str()));
        assert_eq!(report.nodes.len(), 2);
        assert!(report.nodes.iter().all(|node| node.status == "error"));
        assert!(
            report
                .nodes
                .iter()
                .any(|node| { node.node == "file" && node.message == "Queued export discarded because the model run failed." })
        );
        assert!(report.nodes.iter().any(|node| node.node == "failure" && node.message == error));
        assert!(report.pending_files.is_empty());
        let before = report.clone();
        assert_eq!(s.run("gp.fileDelivered", &json!({"id": discarded_id})).unwrap_err(), "no pending file with that id");
        assert_eq!(s.model_run.as_ref(), Some(&before), "the original failed report survives a stale acknowledgement");
    }

    #[test]
    fn model_file_failure_updates_the_matching_node_and_survives_other_deliveries() {
        let mut s = session();
        let graph = json!({"nodes": [
            {"id": "first", "kind": "tool", "tool": "vectorToPmtiles",
             "params": {"input": "Points", "minZoom": 0, "maxZoom": 0, "output": "first.pmtiles"}},
            {"id": "second", "kind": "tool", "tool": "vectorToPmtiles",
             "params": {"input": "Points", "minZoom": 0, "maxZoom": 0, "output": "second.pmtiles"}}
        ], "edges": []});
        let ids = run_files(&mut s, graph);
        assert_eq!(ids.len(), 2);
        s.run("gp.fileDelivered", &json!({"id": ids[1], "error": "download denied"})).unwrap();
        let report = s.model_run.as_ref().unwrap();
        assert!(!report.ok);
        assert_eq!(report.error.as_deref(), Some("download denied"));
        assert!(report.nodes.iter().any(|n| n.node == "second" && n.status == "error" && n.message == "download denied"));
        assert!(report.nodes.iter().any(|n| n.node == "first" && n.status == "pending"));
        s.run("gp.fileDelivered", &json!({"id": ids[0]})).unwrap();
        let report = s.model_run.as_ref().unwrap();
        assert!(!report.ok);
        assert_eq!(report.error.as_deref(), Some("download denied"));
        assert!(report.nodes.iter().any(|n| n.node == "first" && n.status == "done"));
        assert!(report.nodes.iter().all(|n| n.status != "pending"));
    }

    /// Terminal authority refusal updates the matching model node without claiming delivery.
    #[test]
    fn retired_model_file_does_not_remain_pending() {
        let mut s = session();
        let login = s
            .run("connection.new", &json!({"kind":"wms","address":"https://model-retire.invalid/wms","auth":"header","keyName":"X-Key"}))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        s.run("connection.login", &json!({"id":login,"apiKey":"RGSYNTH_model_retire"})).unwrap();
        s.run("model.run", &json!({"graph":file_graph()})).unwrap();
        let id = s.file_outputs[0].id;
        assert_eq!(s.model_run.as_ref().unwrap().nodes[0].status, "pending");
        s.run("connection.logout", &json!({"id":login})).unwrap();
        assert!(s.take_gp_files().is_empty());
        let report = s.model_run.as_ref().unwrap();
        assert_eq!(report.nodes[0].status, "error", "a retired export cannot wait for an impossible acknowledgement");
        assert!(!report.ok && report.error.is_some());
        assert!(report.pending_files.is_empty());
        assert!(s.project.gp_history.is_empty(), "refused bytes cannot record successful delivery");
        let before = report.clone();
        assert!(s.acknowledge_gp_file(id, None).is_err());
        assert_eq!(s.model_run.as_ref(), Some(&before));
    }

    #[test]
    fn model_waits_for_all_downloads_and_ignores_older_run_acknowledgements() {
        let mut s = session();
        let old = run_files(&mut s, file_graph())[0];
        let mut graph = file_graph();
        let mut second = graph["nodes"][0].clone();
        second["id"] = json!("second");
        graph["nodes"].as_array_mut().unwrap().push(second);
        let ids = run_files(&mut s, graph);
        let before = s.model_run.clone();
        s.run("gp.fileDelivered", &json!({"id": old, "error": "old run failed"})).unwrap();
        assert_eq!(s.model_run, before, "matching node names do not identify a model run");
        s.run("gp.fileDelivered", &json!({"id": ids[1]})).unwrap();
        assert!(!s.model_run.as_ref().unwrap().ok, "the other download is still pending");
        assert_eq!(s.model_run.as_ref().unwrap().nodes.iter().filter(|n| n.status == "pending").count(), 1);
        s.run("gp.fileDelivered", &json!({"id": ids[0]})).unwrap();
        let report = s.model_run.as_ref().unwrap();
        assert!(report.ok);
        assert!(report.nodes.iter().all(|n| n.status == "done"));
        assert_eq!(report.error, None);
    }

    #[test]
    fn web_tool_input_check_covers_tool_ports_and_unwired_params() {
        // An input named "%1" connected only to an output node does not enter any step, so sharing allows it.
        let output_only = graph_from_json(&json!({
            "nodes": [
                {"id": "i1", "kind": "input", "layer": "%1"},
                {"id": "o1", "kind": "output", "name": "Keep"},
                {"id": "t1", "kind": "tool", "tool": "buffer", "params": {"input": "Points", "distance": 10}}
            ],
            "edges": [{"from": "i1", "fromPort": "out", "to": "o1", "toPort": "in"}]
        }))
        .unwrap();
        assert!(check_web_tool_inputs(&output_only).is_ok());

        // An unwired bare "%1" on a tool layer port is refused, while a padded " %1 " stays literal.
        let unwired_ref = graph_from_json(&json!({
            "nodes": [{"id": "t1", "kind": "tool", "tool": "buffer", "params": {"input": "%1", "distance": 10}}],
            "edges": []
        }))
        .unwrap();
        assert!(check_web_tool_inputs(&unwired_ref).unwrap_err().contains("step output"));
        let unwired_padded = graph_from_json(&json!({
            "nodes": [{"id": "t1", "kind": "tool", "tool": "merge", "params": {"inputs": [" %1 "]}}],
            "edges": []
        }))
        .unwrap();
        assert!(check_web_tool_inputs(&unwired_padded).is_ok());
    }
}
