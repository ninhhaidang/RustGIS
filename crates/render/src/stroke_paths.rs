//! Reuse a single feature path without changing feature or stroke compositing order.
use super::{Canvas, Ctx, LineStroke, PathBuilder, Symbol};
use crate::line_markers::Pass;
use rustgis_geom::Coord;
// Retain paths up to this point count per draw chunk; this is not a byte/capacity budget.
const CACHE_POINTS: usize = 16_384;

#[derive(Default)]
pub(super) struct Paths {
    cached: Option<tiny_skia::Path>,
    /// Whether the lines drawn are features merged, each part a line of its own.
    merged: bool,
}
impl Paths {
    pub fn of(merged: bool) -> Paths {
        Paths { merged, ..Paths::default() }
    }

    /// Draws a line's parts as its stacked `strokes`, reusing the last path's storage. Gives
    /// whether a stroke's marks were left out, past what it draws, for the caller to say once a
    /// line (`approximations::marks_capped`).
    pub fn draw(&mut self, ctx: &Ctx<'_>, pm: &mut Canvas, parts: &[Vec<Coord>], symbol: &Symbol, strokes: &[LineStroke]) -> bool {
        let mut builder = PathBuilder::new();
        if let Some(path) = self.cached.take() {
            builder = path.clear();
        }
        let mut starts = super::DashStarts { apart: self.merged, ..Default::default() };
        for part in parts {
            ctx.ring_path_at(&mut builder, part, false, &mut starts);
        }
        // A line with no path in the clip box still draws its arrows and marks, which may reach
        // into it.
        let path = builder.finish();
        let capped = ctx.stacked_path(pm, path.as_ref(), symbol, strokes, &starts, parts, Pass::Ink);
        if let Some(path) = path {
            self.remember(path);
        }
        capped
    }
    fn remember(&mut self, path: tiny_skia::Path) {
        self.cached = if path.points().len() <= CACHE_POINTS { Some(path) } else { None };
    }
}
#[cfg(test)]
mod tests;
