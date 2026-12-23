//! Calculate Field's expression, read once for its text and layer and kept between frames. Reading
//! `$area` or `area()` looks at every geometry of the layer, converted to longitude/latitude, for
//! areas that can't be measured, so it is not done in each frame. What the expression gives in the
//! rows previewed is worked out each frame: it follows the selection, the field and the layer's
//! checks, and costs a few rows.

use rustgis_engine::cmd::edit::{CheckedCalculation, read_calculation};
use rustgis_engine::data::Dataset;
use rustgis_engine::data::raster::crs::grid_generation;

use crate::matchcount::Key;

/// The expression between frames, held by the dialog (`Dialogs::calculation`).
#[derive(Default)]
pub struct Reading {
    kept: Option<Kept>,
    /// How many times an expression was read: once per change, not once per frame.
    #[cfg(test)]
    pub(crate) reads: usize,
}

struct Kept {
    key: Key,
    /// The datum grids it was read with: one that arrives changes where places convert to.
    grids: u64,
    read: Result<CheckedCalculation, String>,
}

impl Reading {
    /// `text` read against `ds`, or why it doesn't read. Read again, on the frame's thread, when
    /// the text, the rows or the fields changed, or what the layer is held in. For an expression with
    /// an area that is one pass over the layer, without Cancel, as the frame says whether it reads.
    pub(crate) fn of(&mut self, text: &str, ds: &Dataset) -> Result<&CheckedCalculation, String> {
        let grids = grid_generation();
        let kept = match self.kept.take().filter(|k| k.grids == grids && k.key.is(text, &ds.name, ds)) {
            Some(kept) => kept,
            None => {
                #[cfg(test)]
                {
                    self.reads += 1;
                }
                Kept { key: Key::of(text, &ds.name, ds), grids, read: read_calculation(text, ds) }
            }
        };
        self.kept.insert(kept).read.as_ref().map_err(String::clone)
    }
}
