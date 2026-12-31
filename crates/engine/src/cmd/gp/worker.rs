//! Browser jobs for built-ins that read geographic vector layers, selections and
//! seekable files, and return a layer or table. Only the UI owns the continuation.
use super::*;
use rustgis_analysis::{FileReader, ToolResult};
use rustgis_data::loss::{LossCode, LossMessage};
use serde::Serialize;
use std::collections::HashMap;

/// Opt in only tools whose complete input and output contracts are represented here.
pub fn supports(id: &str) -> bool {
    matches!(id, "streetsFromOsm" | "transitIsochrone" | "transitAccess" | "transitTravelTimes")
}

type Layers = HashMap<String, (Dataset, Vec<usize>)>;
type Request = (String, Value, Layers, Option<Crs>);
type Reply = (bool, Dataset, Vec<String>, Vec<(String, String)>);

/// Stop serialization before an oversized layer can consume the whole Wasm heap.
fn encode(value: impl Serialize) -> Result<Vec<u8>, String> {
    struct Packet(Vec<u8>);
    impl std::io::Write for Packet {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            if self.0.len().saturating_add(b.len()) > 128 << 20 {
                return Err(std::io::Error::other("worker transfer exceeds 128 MiB, filter the layer or use a smaller area"));
            }
            self.0.extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut packet = Packet(Vec::new());
    serde_json::to_writer(&mut packet, &value).map_err(|e| e.to_string())?;
    Ok(packet.0)
}

pub fn start(s: &mut Session, tool: &str, params: &Value) -> Result<(u64, Vec<u8>), String> {
    let op = admitted_saying(s, tool, params)?;
    let continuation = s.tool_continuation(&op)?;
    let crate::policy::ToolOp { pin, params: resolved, .. } = op.op();
    let spec = pin.spec();
    if !supports(spec.id) || rustgis_analysis::is_external(spec) {
        return Err("unsupported worker tool".into());
    }
    let (packet, ids, said, lost) = preparing(&continuation, || {
        let inputs = map_inputs(s, Some(spec), resolved, tiled_for(pin))?;
        let mut layers = HashMap::new();
        for name in layer_names(Some(spec), resolved) {
            let name = name.trim();
            if let Some(ds) = inputs.dataset(name) {
                if ds.unsaved_numbers() != 0 {
                    return Err(format!("Layer '{name}' contains non-finite values that cannot be sent to the worker"));
                }
                if ds.windowed {
                    return Err(format!("Load the whole layer '{name}' before running this tool"));
                }
                layers.insert(name, (ds, inputs.selection(name)));
            }
        }
        let (said, lost) = inputs.said();
        Ok((encode((spec.id, resolved, layers, inputs.snap.project))?, full_ids(&inputs.loaded), said, lost))
    })?;
    let id = register_run(s, spec, resolved, params, &continuation, (ids, said, lost));
    Ok((id, packet))
}

struct SnapshotFiles<F> {
    layers: Layers,
    open: F,
}
impl<F: Fn(&str, &str) -> Option<(u64, Box<dyn FileReader>)>> Inputs for SnapshotFiles<F> {
    fn dataset(&self, name: &str) -> Option<&Dataset> {
        self.layers.get(name).map(|v| &v.0)
    }
    fn selection(&self, name: &str) -> &[usize] {
        self.layers.get(name).map_or(&[], |v| v.1.as_slice())
    }
    fn file_reader(&self, key: &str, name: &str) -> Option<(u64, Box<dyn FileReader>)> {
        (self.open)(key, name)
    }
}

/// Called in the worker, with access only to files attached to this request.
pub fn execute(packet: &[u8], open: impl Fn(&str, &str) -> Option<(u64, Box<dyn FileReader>)>) -> Result<Vec<u8>, String> {
    let (id, params, layers, project): Request = serde_json::from_slice(packet).map_err(|e| e.to_string())?;
    if !supports(&id) {
        return Err("unsupported worker tool".into());
    }
    let mut result = rustgis_analysis::run(&id, &SnapshotFiles { layers, open }, &params)?;
    // Like MapInputs::hold_in_work, keep geographic data and explain a failed conversion.
    if let Output::Layer(ds) = &mut result.output
        && let Some(p) = project.filter(|c| *c != Crs::LonLat && !c.is_geocentric())
        && ds.held_in == Crs::LonLat
        && let Err(reason) = ds.hold_as(p, Some(p))
    {
        result.messages.push(format!("{} is kept in longitude/latitude, not the project's {}: {reason}", ds.name, p.label()));
    }
    let (table, data) = match result.output {
        Output::Layer(d) => (false, d),
        Output::Table(d) => (true, d),
        _ => return Err("unsupported worker output".into()),
    };
    let losses: Vec<_> = result.losses.into_iter().map(|l| (l.code.spec().id, l.text)).collect();
    encode((table, data, result.messages, losses))
}

pub fn decode(packet: &[u8]) -> Result<ToolResult, String> {
    let (table, data, messages, notes): Reply = serde_json::from_slice(packet).map_err(|e| e.to_string())?;
    let mut losses = Vec::new();
    for (id, text) in notes {
        losses.push(LossMessage { code: LossCode::from_id(&id).ok_or("unknown worker loss code")?, text });
    }
    Ok(ToolResult { output: if table { Output::Table(data) } else { Output::Layer(data) }, messages, losses, findings: None })
}
