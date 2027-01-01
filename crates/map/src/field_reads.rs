//! Field names are borrowed as configured. Callers resolve them against their
//! own schema and parse expressions separately, preserving case and aliases.
use crate::{LabelClass, Layer, Renderer};

impl LabelClass {
    /// All expressions, including the matching clause and ranking expression.
    pub fn expressions(&self) -> impl Iterator<Item = &str> {
        let by = &self.by;
        [&self.where_, &by.text, &by.size, &by.color, &by.angle, &self.priority].into_iter().filter_map(|e| e.as_deref())
    }

    /// Direct names on this class, including the local side of a guide match.
    /// Streamed draws also load fallback text and stored callout coordinates.
    pub fn named_fields(&self) -> impl Iterator<Item = FieldRead<'_>> {
        let text = if self.by.text.is_some() { Fallback(&self.field) } else { Value(&self.field) };
        let guide = self.guide.as_ref().and_then(|g| g.field.as_deref()).map(Value);
        let coordinates = self.callout_from.iter().flatten().map(|name| if self.callout.is_some() { Number(name) } else { Fallback(name) });
        std::iter::once(text).chain(guide).chain(coordinates)
    }
}

/// How a setting uses a named field. `Value` requires an existing field and
/// `Number` also requires it to stay numeric. `Fallback` is stored but
/// superseded by an expression or disabled callout.
#[derive(Clone, Copy)]
pub enum FieldRead<'a> {
    Value(&'a str),
    Number(&'a str),
    Fallback(&'a str),
}
use FieldRead::{Fallback, Number, Value};

impl<'a> FieldRead<'a> {
    pub fn name(self) -> &'a str {
        match self {
            Value(name) | Number(name) | Fallback(name) => name,
        }
    }
}

impl Layer {
    /// Numeric fields copied with the symbol, in paste validation order.
    pub fn symbol_numbers(&self) -> impl Iterator<Item = &str> {
        let size = self.size_by.iter().map(|s| s.field.as_str());
        let chart = self.diagram.iter().flat_map(|d| d.categories.iter().map(|c| c.field.as_str()));
        size.chain(chart).chain(self.marker_rotation.iter().map(|r| r.field.as_str()))
    }

    /// Direct names for the layer itself. Callers choose which label classes
    /// to include. Expressions, including heat weights, have separate binding rules.
    pub fn named_fields(&self) -> impl Iterator<Item = FieldRead<'_>> {
        let renderer = self.renderer.field().map(|name| match self.renderer {
            Renderer::Graduated { .. } | Renderer::Proportional { .. } => Number(name),
            _ => Value(name),
        });
        let heights = self.extrusion.iter().flat_map(|e| [e.field.as_deref(), e.base_field.as_deref()]).flatten();
        let time = self.time.iter().map(|t| Value(t.field.as_str()));
        renderer
            .into_iter()
            .chain(self.renderer.normalization().map(Number))
            .chain(self.symbol_numbers().chain(heights).map(Number))
            .chain(time)
    }
}
