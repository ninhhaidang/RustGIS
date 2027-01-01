//! Off-frame classification of a field divided by another (#4173).
use super::*;
use rustgis_map::{Layer, Symbol};

/// Only the normalized form needs this preparation. Omitting the key keeps a
/// graduated renderer's divisor, including when the pane changes only the method.
pub fn reads_ratios(s: &Session, p: &Value) -> bool {
    ps(p, "type").is_some_and(|kind| kind.eq_ignore_ascii_case("graduated") || kind.eq_ignore_ascii_case("graduatedcolors"))
        && match p.get("normalization") {
            Some(value) => value.is_string(),
            None => s.layer_id(p).ok().and_then(|id| s.map().layer(id)).is_some_and(|l| l.renderer.normalization().is_some()),
        }
}

#[derive(PartialEq)]
pub(super) struct RatioRequest {
    field: String,
    divisor: String,
    method: ClassMethod,
    bounds: Option<Vec<f64>>,
    classes: usize,
    ramp: Ramp,
    base: Symbol,
}

impl RatioRequest {
    pub(super) fn new(
        p: &Value,
        field: &str,
        divisor: &str,
        method: ClassMethod,
        bounds: Option<Vec<f64>>,
        ramp: Ramp,
        base: Symbol,
    ) -> Result<Self, String> {
        let bounds = bounds.filter(|_| method == ClassMethod::Manual);
        let classes = if bounds.is_some() { 0 } else { automatic_graduated_class_count(p)? };
        Ok(Self { field: field.into(), divisor: divisor.into(), method, bounds, classes, ramp, base })
    }

    pub(super) fn classify(&self, l: &Layer) -> Result<(Renderer, usize, Option<usize>), String> {
        let ds = &l.dataset;
        let mask = l.query_rows_with_checked(ds, &Default::default()).map_err(|e| e.to_string())?;
        let rows = mask.as_deref().unwrap_or_default();
        let (r, missing, visible) = Renderer::graduated_normalized(
            ds,
            rows,
            &self.field,
            &self.divisor,
            self.classes,
            self.method,
            self.bounds.as_deref(),
            l.is_streamed(),
            self.ramp.clone(),
            self.base,
        )?;
        // Counting a GeoPackage can itself take a read. Never repeat it at landing.
        let view = l.source.as_ref().filter(|src| self.bounds.is_none() && !src.holds_only(ds.features.len() as u64)).map(|_| visible);
        Ok((r, missing, view))
    }
}

pub(super) struct PreparedRatios {
    request: RatioRequest,
    instance: u64,
    dataset: Dataset,
    query: Option<String>,
    source: Option<rustgis_map::source::ReadIdentity>,
    pub(super) result: Result<(Renderer, usize, Option<usize>), String>,
    _retained: crate::undo_memory::ReadRows,
}

impl PreparedRatios {
    pub(super) fn matches(&self, l: &Layer, request: &RatioRequest) -> bool {
        self.instance == l.instance_id()
            && &self.request == request
            && self.dataset.fields == l.dataset.fields
            && self.dataset.features.shares(&l.dataset.features)
            && self.query == l.definition_query
            && self.source == l.source.as_ref().map(|src| src.read_identity())
    }
}

pub(super) fn ratios_ahead(s: &Session, p: &Value) -> Result<Option<crate::cmd::reads::ReadWork>, String> {
    if !reads_ratios(s, p) {
        return Ok(None);
    }
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    let divisor = field_param(p, "normalization")?.or_else(|| l.renderer.normalization()).ok_or("no normalization field")?;
    let last = match &l.renderer {
        Renderer::Unique { field, .. } => Some(field.as_str()),
        r => r.field(),
    };
    let field = symbology_field(l, field_param(p, "field")?, last, true)?;
    let (method, typed) = class_method(p, true)?;
    let bounds = typed.or_else(|| kept_bounds(l, &field, Some(divisor), None));
    let ramp = symbology_ramp(s, id, p, "graduated")?.unwrap_or(Ramp::Ember);
    let request = RatioRequest::new(p, &field, divisor, method, bounds, ramp, symbology_base(l))?;
    let instance = l.instance_id();
    let dataset = l.dataset.clone();
    let query = l.definition_query.clone();
    let source = l.source.clone();
    let retained = s.undo_memory.readers().retain(dataset.features.pieces().collect());
    Ok(Some(crate::cmd::reads::ahead("Graduated Colors", format!("layer.symbology:{id}"), move || {
        // Share the feature storage without copying the selection, labels or editing state.
        let mut view = Layer::new(id, dataset);
        view.source = source;
        view.definition_query = query;
        let result = request.classify(&view);
        PreparedRatios {
            request,
            instance,
            dataset: view.dataset,
            query: view.definition_query,
            source: view.source.as_ref().map(|src| src.read_identity()),
            result,
            _retained: retained,
        }
    })))
}
