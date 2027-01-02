//! QGIS projects (`.qgs`) and layer styles (`.qml`) read into RustGIS: a project's layers (their
//! data sources, order, visibility, scale ranges and opacity), its coordinate system and view,
//! and each layer's style (renderer, symbols, labels, reference scale and symbol levels), as the
//! map's own types. What RustGIS can't draw as QGIS does is carried over as near as it can, and
//! the [`Report`] says so, layer by layer: nothing is left out without a note.
//!
//! The XML is hostile input: it is read with a node limit and no DTD, every list is bounded, and
//! sizes and scales are brought into range before they reach a layer. Both of QGIS's ways of
//! writing a symbol layer's settings are read: the `<Option type="Map">` of QGIS 3.26 and later,
//! and the `<prop k="…" v="…">` before it.

mod annotation;
mod diagram;
mod effects;
mod expr;
#[cfg(test)]
mod interpolated_tests;
mod labels;
mod layout;
#[cfg(test)]
mod layout_atlas_tests;
#[cfg(test)]
mod layout_grid_tests;
#[cfg(test)]
mod layout_legend_tests;
#[cfg(test)]
mod layout_surround_tests;
#[cfg(test)]
mod layout_table_tests;
#[cfg(test)]
mod layout_tests;
mod raster;
mod renderer;
mod source;
mod structure;
mod symbol;
#[cfg(test)]
mod tests;
mod write;
#[cfg(test)]
mod write_tests;

use std::collections::HashMap;

use roxmltree::{Document, Node, ParsingOptions};
use serde::Serialize;

use crate::Rgba;
use crate::effects::Blend;
use crate::symbology::{Labeling, LineStroke, MarkerRotation, Renderer};
pub use annotation::{Annotation, MAX_ITEMS as MAX_ANNOTATIONS};
pub use expr::{reads_measure, to_sql};
pub use layout::{
    ATLAS_TEXTS_LEFT, LayoutFrame, LayoutPicture, LayoutSeries, LayoutTable, MAX_LAYOUTS, ProjectLayout, atlas_texts, picture_named,
    unquoted_field,
};
use rustgis_data::loss::LossCode;
pub use source::{
    ImageSource, MAX_MEMORY_FIELDS, Source, VirtualFrom, WebOptions, check_resolved_image_source, is_drive_relative, is_relative,
    local_image_source,
};
pub use structure::{MAX_BOOKMARKS, MAX_RELATIONS, ProjectBookmark, ProjectRelation, listed};
pub use write::{Written, write_style, write_style_within};

/// The most XML nodes a project or style is read with (a large project's file is some hundred
/// thousand).
const MAX_NODES: u32 = 5_000_000;
/// The most layers read from a project.
pub const MAX_LAYERS: usize = 1000;
/// The most notes a report keeps.
const MAX_NOTES: usize = 5000;
/// The most notes past [`MAX_NOTES`] a report remembers, so they can be withdrawn
/// ([`Report::forget`]): 32 bytes each in a table of 2^18 slots, under 9 MB. One past those stays
/// counted in its closing note, which then says more than there are, never fewer.
const MAX_PAST: usize = 200_000;

/// RustGIS's scale takes a screen pixel to be 0.28 mm (OGC); QGIS works out its scale at the
/// screen's 96 dots to the inch. The same view is a larger scale in QGIS by this much, so QGIS's
/// scales (reference scales, visibility ranges) are multiplied by it.
pub const QGIS_SCALE: f64 = (25.4 / 96.0) / 0.28;

/// What an import carried over only in part, or left out, layer by layer.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Report {
    /// Added to by [`Report::note`] only, which keeps `index` in step.
    pub notes: Vec<Note>,
    /// Where each note is in `notes`, by layer, kind and text: a hostile project can make
    /// thousands of different notes, and a repeat is found without going through them all.
    #[serde(skip)]
    index: HashMap<NoteKey, usize>,
    /// Notes past [`MAX_NOTES`], each time one is made (a repeat of one left out counts again),
    /// not kept but counted in a closing note of their kind and loss code.
    #[serde(skip)]
    more: HashMap<(NoteKind, Option<LossCode>), usize>,
    /// Where each closing note is in `notes`, kept in step by [`Report::forget`].
    #[serde(skip)]
    closing: HashMap<(NoteKind, Option<LossCode>), usize>,
    /// The notes counted past the cap, by identity, so only one of them is taken back out of its
    /// closing note ([`Report::forget`]). Kept as hashes of their layer and text ([`PastKey`])
    /// rather than the text itself, at most [`MAX_PAST`] of them.
    #[serde(skip)]
    past: HashMap<PastKey, usize>,
    /// Raster image and SVG markers' images by their path (`imageFile`, `name`) and the colours
    /// set in them, read before the symbols showing them (`symbol::read_images`): each kept image,
    /// or why it isn't drawn. Carried here because every symbol reader already takes the report;
    /// passing them beside it would add a parameter to each reader and to each of their callers.
    #[serde(skip)]
    images: HashMap<(String, symbol::Paint), Result<symbol::MarkerImage, String>>,
    /// The marker-picture losses said since the last [`Style`] was read, each with how often
    /// (those past [`MAX_NOTES`] too). The style takes them, so a destination that uses none of its
    /// feature symbols can take back only its own.
    #[serde(skip)]
    picture_notes: PictureNotes,
    /// Counts already notified to the session by a layer reader (keyed by note index in `notes`,
    /// covering both listed notes and closing overflow entries), kept in step by
    /// [`Report::remove_note`].
    #[serde(skip)]
    notified: HashMap<usize, usize>,
}

/// Marker-picture losses (kind, code and text), each with how often it was said.
pub type PictureNotes = HashMap<(NoteKind, LossCode, String), usize>;

/// A [`ReadImage`]'s reason for a file that doesn't open.
pub const IMAGE_UNOPENED: &str = "whose image file doesn't open";

/// A [`ReadImage`]'s reason for a marker picture named by file that a QGIS style or project read
/// for a caller other than the user doesn't read (only those embedded in the style or
/// project): noted with [`LossCode::DroppedStylePicture`].
pub const IMAGE_NOT_LISTED: &str = "whose image is a file, which isn't read for a call by the Assistant, an agent or a plugin (only images embedded in the style or project are)";

/// What an SVG marker layer sets in its SVG's `param(…)` values.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SvgColours {
    pub fill: Rgba,
    pub outline: Rgba,
    /// In points, as `size` is: the outline's width in the SVG's own units follows from their ratio.
    pub outline_width: f32,
    /// The marker's width, in points.
    pub size: f32,
}

/// Reads a raster image or SVG marker's image for the importer, which opens no file itself: given its
/// `base64:` text or its file's path (made absolute from the project's folder), and for an SVG
/// marker the colours its layer sets, the image as base64, its height over its width and whether
/// those colours were set in it (if not, it is the same image whatever they are), or why it isn't
/// drawn, as the end of a note's "raster image markers …, drawn as circles" or "SVG markers …,
/// drawn as circles" (such as [`IMAGE_UNOPENED`]), and whether that is so for these colours alone.
/// A named picture refused for any such reason is reported with
/// [`LossCode::DroppedMarkerPicture`], except [`IMAGE_NOT_LISTED`], which keeps its caller-specific
/// [`LossCode::DroppedStylePicture`].
pub type ReadImage<'a> = dyn FnMut(&str, Option<&SvgColours>) -> Result<(String, f32, bool), (&'static str, bool)> + 'a;

/// One thing an import couldn't carry over as QGIS has it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Note {
    /// The layer it is about (empty for the project).
    pub layer: String,
    pub kind: NoteKind,
    pub text: String,
    /// How many times it came up (once per symbol, class or rule it applies to).
    pub count: usize,
    /// What happened to the layer's data, when this is a loss of data (features, geometry,
    /// attributes, coordinates or times) and not only of how the map is drawn.
    #[serde(serialize_with = "loss_id", skip_serializing_if = "Option::is_none")]
    pub loss: Option<LossCode>,
}

fn loss_id<S: serde::Serializer>(code: &Option<LossCode>, s: S) -> Result<S::Ok, S::Error> {
    match code {
        Some(code) => s.serialize_str(code.spec().id),
        None => s.serialize_none(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NoteKind {
    /// Drawn, but not quite as QGIS draws it.
    Approximated,
    /// Not carried over at all.
    Skipped,
}

/// A note's identity: a coded note never merges with a plain one or one of another code.
type NoteKey = (String, NoteKind, Option<LossCode>, String);

/// A note past the cap: its kind, loss code and the hashes of its layer and of its text
/// ([`text_hash`]), so [`Report::merge_as`] can give it another layer.
type PastKey = (NoteKind, Option<LossCode>, u64, u64);

/// A hash of `text`, for [`PastKey`] (kept in memory only, never saved).
fn text_hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// The [`PastKey`] of a note.
fn past_key(layer: &str, kind: NoteKind, loss: Option<LossCode>, text: &str) -> PastKey {
    (kind, loss, text_hash(layer), text_hash(text))
}

impl Report {
    /// Notes `text` about `layer`, counting a repeat rather than listing it again.
    pub fn note(&mut self, layer: &str, kind: NoteKind, text: impl Into<String>) {
        self.note_coded(layer, kind, None, text.into());
    }

    /// Moves notes recorded for `from` (including any counted past [`MAX_NOTES`]) to `to`, when a
    /// style read under its file's base name is applied to a layer of another name.
    pub fn rename_layer(&mut self, from: &str, to: &str) {
        if from == to {
            return;
        }
        for (i, note) in self.notes.iter_mut().enumerate() {
            if note.layer == from && !self.closing.values().any(|&c| c == i) {
                note.layer = to.to_string();
            }
        }
        let index = std::mem::take(&mut self.index);
        for ((layer, kind, loss, text), i) in index {
            let layer = if layer == from { to.to_string() } else { layer };
            self.index.entry((layer, kind, loss, text)).or_insert(i);
        }
        let (old_hash, new_hash) = (text_hash(from), text_hash(to));
        let past = std::mem::take(&mut self.past);
        for ((kind, loss, layer_hash, text), count) in past {
            let layer_hash = if layer_hash == old_hash { new_hash } else { layer_hash };
            let entry = self.past.entry((kind, loss, layer_hash, text)).or_default();
            *entry = entry.saturating_add(count);
        }
    }

    /// Takes `other`'s notes as notes about `layer`, each with its count and loss code.
    /// `other`'s closing notes (past its cap) are counted in this report's, never listed, and the
    /// notes in them can still be withdrawn as `layer`'s.
    pub(crate) fn merge_as(&mut self, layer: &str, other: &Report) {
        let layer_hash = text_hash(layer);
        for (&(kind, loss, _, other_text), &n) in &other.past {
            self.remember_past((kind, loss, layer_hash, other_text), n);
        }
        for (i, n) in other.notes.iter().enumerate() {
            if other.closing.get(&(n.kind, n.loss)) == Some(&i) {
                self.count_past_cap(n.kind, n.loss, other.more.get(&(n.kind, n.loss)).copied().unwrap_or(n.count));
                continue;
            }
            // Once per occurrence, so a note past the cap is counted in the closing note too.
            for _ in 0..n.count {
                self.note_coded(layer, n.kind, n.loss, n.text.clone());
            }
        }
    }

    fn note_coded(&mut self, layer: &str, kind: NoteKind, loss: Option<LossCode>, text: String) -> usize {
        let key: NoteKey = (layer.to_string(), kind, loss, text);
        if let Some(&i) = self.index.get(&key)
            && let Some(n) = self.notes.get_mut(i)
        {
            n.count = n.count.saturating_add(1);
            i
        } else if self.notes.len() < MAX_NOTES {
            let i = self.notes.len();
            self.index.insert(key.clone(), i);
            let (layer, kind, loss, text) = key;
            self.notes.push(Note { layer, kind, text, count: 1, loss });
            i
        } else {
            let (layer, kind, loss, text) = key;
            self.remember_past(past_key(&layer, kind, loss, &text), 1);
            self.count_past_cap(kind, loss, 1).unwrap_or(0)
        }
    }

    /// Remembers `n` more of the note `key` counted past the cap, unless [`MAX_PAST`] others are
    /// remembered already.
    fn remember_past(&mut self, key: PastKey, n: usize) {
        if self.past.len() < MAX_PAST || self.past.contains_key(&key) {
            let at = self.past.entry(key).or_default();
            *at = at.saturating_add(n);
        }
    }

    /// Past the cap, `n` new notes are counted in the one closing note of their kind and code,
    /// never listed themselves (a loss keeps its code there). Returns the closing note's index.
    fn count_past_cap(&mut self, kind: NoteKind, loss: Option<LossCode>, n: usize) -> Option<usize> {
        if n == 0 {
            return None;
        }
        let at = (kind, loss);
        let more = self.more.get(&at).copied().unwrap_or(0).saturating_add(n);
        let text = format!("{more} more note(s) not listed");
        let index = match self.closing.get(&at).copied().and_then(|i| self.notes.get_mut(i).map(|c| (i, c))) {
            Some((i, closing)) => {
                closing.text = text;
                closing.count = closing.count.saturating_add(n);
                i
            }
            None => {
                let i = self.notes.len();
                self.notes.push(Note { layer: String::new(), kind, text, count: n, loss });
                self.closing.insert(at, i);
                i
            }
        };
        self.more.insert(at, more);
        Some(index)
    }

    pub fn approximated(&mut self, layer: &str, text: impl Into<String>) {
        self.note(layer, NoteKind::Approximated, text);
    }

    pub fn skipped(&mut self, layer: &str, text: impl Into<String>) {
        self.note(layer, NoteKind::Skipped, text);
    }

    /// Notes a loss with its code, which a notice and `--strict` go by: of the layer's data, or of
    /// how it is drawn where a code says it (`approximated.levels`). A coded note never merges
    /// with a plain one.
    pub fn lost(&mut self, layer: &str, kind: NoteKind, code: LossCode, text: impl Into<String>) {
        let text = text.into();
        if matches!(code, LossCode::DroppedMarkerPicture | LossCode::DroppedStylePicture) {
            *self.picture_notes.entry((kind, code, text.clone())).or_default() += 1;
        }
        self.note_coded(layer, kind, Some(code), text);
    }

    /// Like [`Self::lost`], for a loss a layer reader already notified to the session: keeps the
    /// entry (or overflow count) in [`Self::notes`] while [`Self::unnotified_count`] excludes it so
    /// session notifications are not duplicated.
    pub fn lost_notified(&mut self, layer: &str, kind: NoteKind, code: LossCode, text: impl Into<String>) {
        let text = text.into();
        if matches!(code, LossCode::DroppedMarkerPicture | LossCode::DroppedStylePicture) {
            *self.picture_notes.entry((kind, code, text.clone())).or_default() += 1;
        }
        let i = self.note_coded(layer, kind, Some(code), text);
        let entry = self.notified.entry(i).or_default();
        *entry = entry.saturating_add(1);
    }

    /// How many occurrences of `self.notes[index]` have not yet been notified to the session.
    pub fn unnotified_count(&self, index: usize) -> usize {
        self.notes.get(index).map_or(0, |n| n.count.saturating_sub(self.notified.get(&index).copied().unwrap_or(0)))
    }

    /// How many times `text` was noted for `layer` (plain).
    fn noted(&self, layer: &str, kind: NoteKind, text: &str) -> usize {
        let key: NoteKey = (layer.to_string(), kind, None, text.to_string());
        self.index.get(&key).and_then(|&i| self.notes.get(i)).map_or(0, |n| n.count)
    }

    /// Withdraws a provisional plain note once checking against the destination fields disproves it.
    /// Found among the notes themselves, not the index, so a note renamed for the layer it went on
    /// (a style read beside a file under the file's name) is found too.
    fn forget(&mut self, layer: &str, kind: NoteKind, text: &str) {
        self.forget_coded(layer, kind, None, text);
    }

    /// [`Self::forget`] for a note said with the loss code `loss` (`None`: a plain one).
    fn forget_coded(&mut self, layer: &str, kind: NoteKind, loss: Option<LossCode>, text: &str) {
        self.forget_counted(layer, kind, loss, text, 1);
    }

    /// [`Self::forget_coded`] for a note said `count` times.
    fn forget_counted(&mut self, layer: &str, kind: NoteKind, loss: Option<LossCode>, text: &str, mut count: usize) {
        if count == 0 {
            return;
        }
        if let Some(at) = self.notes.iter().position(|n| n.layer == layer && n.kind == kind && n.loss == loss && n.text == text) {
            if let Some(note) = self.notes.get_mut(at)
                && note.count > count
            {
                note.count -= count;
                if let Some(n) = self.notified.get_mut(&at) {
                    *n = (*n).min(note.count);
                }
                return;
            }
            let listed = self.notes.get(at).map_or(0, |n| n.count);
            self.remove_note(at);
            count = count.saturating_sub(listed);
        }
        // Any remaining count was counted past the cap in its closing note.
        if count > 0
            && let Some(n) = self.past.get_mut(&past_key(layer, kind, loss, text)).filter(|n| **n > 0)
        {
            let gone = count.min(*n);
            *n -= gone;
            self.uncount_past_cap(kind, loss, gone);
        }
    }

    /// Takes `count` notes of `kind` and `loss` back out of the closing note they were counted in
    /// past the cap ([`Self::count_past_cap`]); the closing note goes with its last one.
    fn uncount_past_cap(&mut self, kind: NoteKind, loss: Option<LossCode>, count: usize) {
        let at = (kind, loss);
        let Some(more) = self.more.get(&at).copied().filter(|&m| m > 0) else {
            return;
        };
        let more = more.saturating_sub(count);
        self.more.insert(at, more);
        let Some(i) = self.closing.get(&at).copied() else {
            return;
        };
        if more == 0 {
            self.remove_note(i);
        } else if let Some(closing) = self.notes.get_mut(i) {
            closing.text = format!("{more} more note(s) not listed");
            closing.count = closing.count.saturating_sub(count);
            if let Some(n) = self.notified.get_mut(&i) {
                *n = (*n).min(closing.count);
            }
        }
    }

    /// Removes the note at `at`, the index and the closing notes following.
    fn remove_note(&mut self, at: usize) {
        self.notes.remove(at);
        // The index follows: its entry goes, the ones after it move up (no rebuild).
        self.index.retain(|_, i| *i != at);
        for i in self.index.values_mut() {
            if *i > at {
                *i -= 1;
            }
        }
        self.notified = self.notified.drain().filter(|&(i, _)| i != at).map(|(i, n)| (if i > at { i - 1 } else { i }, n)).collect();
        // The closing notes moved up with the rest.
        self.closing.clear();
        for (&(kind, loss), &more) in &self.more {
            let text = format!("{more} more note(s) not listed");
            let at = self.notes.iter().rposition(|n| n.kind == kind && n.loss == loss && n.layer.is_empty() && n.text == text);
            if let Some(at) = at.filter(|_| more > 0) {
                self.closing.insert((kind, loss), at);
            }
        }
    }
}

/// Display metadata resolved only once the source's columns are known.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FieldDisplay {
    pub alias: Option<String>,
    pub hidden: bool,
}

/// A layer's look as a QGIS style has it, in RustGIS's terms. Each part is `None` (or empty) when
/// the style doesn't set it, so applying it leaves the layer's own.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Style {
    /// Geometry named by an imported symbol, for a layer whose data cannot be opened.
    pub geometry_hint: Option<rustgis_data::GeometryType>,
    pub field_display: std::collections::BTreeMap<String, FieldDisplay>,
    pub renderer: Option<Renderer>,
    /// A line layer's stacked strokes (a single-symbol line with more than one line, or an
    /// offset one).
    pub line_strokes: Option<Vec<LineStroke>>,
    /// A polygon layer's stacked fills (a single-symbol fill with patterns, or several fills).
    pub fill_layers: Option<Vec<crate::fills::FillLayer>>,
    pub stroke_levels: Option<bool>,
    /// A polygon layer's outline level, drawn in levels (`Some(None)`: each outline with its
    /// feature's top fill).
    pub fill_outline_level: Option<Option<u8>>,
    /// The outlines of the fill symbols its renderer keeps, as it keeps them (turned into
    /// `fill_outline_level` once the renderer is read).
    pub outlines: Vec<symbol::Outline>,
    /// Point markers turned by a field (`Some(None)`: not turned).
    pub marker_rotation: Option<Option<MarkerRotation>>,
    /// Its data-defined size, colours, outline width and angle, as expressions (`Some` of an
    /// empty one: none).
    pub symbol_by: Option<crate::symbol_by::SymbolBy>,
    /// Its sizes, or a line's widths, by a field's range of values (`Some(None)`: none).
    pub size_by: Option<Option<crate::symbol_by::SizeBy>>,
    pub reference_scale: Option<f64>,
    pub labels: Option<Labeling>,
    /// Its polygons raised (QGIS's 2.5D renderer), the height in the layer's units until
    /// [`Style::check_extrusion`] makes it metres where the layer is added; `Some(None)`: the
    /// polygons lie flat, one the layer had taken off (a 2.5D renderer whose height can't be read,
    /// or a renderer that draws nothing).
    pub extrusion: Option<Option<crate::effects::Extrusion>>,
    /// What the extrusion draws otherwise than QGIS (its angle, walls, shadow), noted where it was
    /// read and taken back where the layer it goes on lies flat. Import metadata only.
    pub extrusion_notes: Vec<String>,
    /// What a 2.5D layer left flat draws otherwise than QGIS (its farthest-first order), said
    /// only where it lies flat ([`Style::left_flat`]). Import metadata only.
    pub extrusion_flat_notes: Vec<String>,
    /// Its drop shadow and glow, from QGIS's draw effects (the renderer's, else a symbol layer's),
    /// both set when a renderer (a heat map's too) is read: `Some(None)` takes one the layer had
    /// off.
    pub shadow: Option<Option<crate::effects::DropShadow>>,
    pub glow: Option<Option<crate::effects::OuterGlow>>,
    /// While a renderer is read: the shadows and glows of the symbols it keeps, where it keeps fewer
    /// than it read (`None`: every symbol read). Taken when its symbols' effects are given to the
    /// layer, so always `None` once the style is read.
    pub kept_effects: Option<Vec<(Option<crate::effects::DropShadow>, Option<crate::effects::OuterGlow>)>>,
    /// Its points drawn as a heat map (QGIS's heat map renderer), applied to a point layer.
    pub heat: Option<crate::effects::HeatMap>,
    /// The heat map's radius is in the map's units, made metres by [`Style::check_heat`] where
    /// the layer is added. Import metadata only.
    pub heat_in_map_units: bool,
    /// The QGIS project's coordinate system, whose units a heat map radius in map units is in
    /// (`None` for a style on its own, whose radius is then taken in the layer's units). Import
    /// metadata only.
    pub heat_units: Option<String>,
    /// What the heat map draws otherwise than QGIS, noted where it was read and taken back where
    /// the layer it goes on draws none ([`Style::not_heated`]). Import metadata only.
    pub heat_notes: Vec<(NoteKind, Option<LossCode>, String)>,
    /// Its points drawn as clusters (QGIS's point cluster renderer), applied to a point layer.
    pub cluster: Option<crate::effects::Cluster>,
    /// Its points drawn displaced (QGIS's point displacement renderer), applied to a point layer.
    pub displacement: Option<crate::effects::Displacement>,
    /// What the clusters or displacement draw otherwise than QGIS, noted where they were read and
    /// taken back where the layer they go on draws neither ([`Style::not_grouped`]). Import
    /// metadata only.
    pub grouping_notes: Vec<(NoteKind, Option<LossCode>, String)>,
    /// Named marker pictures drawn as circles, noted where the style was read and taken back when
    /// its destination uses none of its feature symbols. Import metadata only.
    pub picture_notes: PictureNotes,
    /// Its renderer draws no feature (QGIS's null renderer, a rule-based one with no rule that
    /// draws, or categories by an expression that doesn't read with none switched on): a point cluster or displacement renderer around it has no point to group, as in
    /// QGIS. Import metadata only.
    pub draws_nothing: bool,
    /// Its features of one class merged before they're drawn ([`crate::Layer::merged`]): QGIS's
    /// merged feature renderer. Applied with its renderer to a polygon or line layer.
    pub merged: bool,
    /// Filled outside its polygons ([`crate::Layer::inverted`]): QGIS's inverted polygon
    /// renderer. Applied with its renderer to a polygon layer.
    pub inverted: bool,
    /// Its polygons merged before they're filled outside: the inverted polygon renderer's "Merge
    /// polygons before rendering", applied with [`Style::inverted`].
    pub merged_first: bool,
    /// Its renderer is an inverted polygon renderer around a merged feature renderer, which QGIS
    /// draws as nothing: said by [`Style::check_merged`] (a graphics layer keeps its own symbols).
    pub inverted_around_merged: bool,
    /// Its diagram: a pie or bar chart on each feature.
    pub diagram: Option<crate::DiagramSettings>,
    /// The scaled diagram's original classification, for checking once the destination fields
    /// are known. Import metadata only, not a saved diagram setting.
    pub diagram_by: Option<String>,
    /// Drawn by categories or rules, one of them QGIS's "all other values" (a category of an
    /// empty or NULL value, an ELSE rule taken as the rest), whatever its symbol: a legend's
    /// `<all other values>` row. Import metadata only, not a saved setting.
    pub other_values: bool,
    /// 0 opaque to 100 invisible.
    pub transparency: Option<f32>,
    /// The field whose dates the time slider reads (QGIS's time settings). Not applied by
    /// [`Style::apply`]: the importer binds the layer once its fields are checked.
    pub time: Option<String>,
    pub blend: Option<Blend>,
    /// How its features blend with each other.
    pub feature_blend: Option<Blend>,
    /// A raster's colouring, stretch, resampling, brightness, contrast and mask.
    pub raster: Option<crate::raster::RasterStyle>,
    /// Drawn between these scales (RustGIS's, see [`QGIS_SCALE`]): zoomed in beyond 1:`min_scale`
    /// and out beyond 1:`max_scale`. `Some(None)` clears a limit.
    pub min_scale: Option<Option<f64>>,
    pub max_scale: Option<Option<f64>>,
    /// A rule-based renderer's rules classed by expression, in the order a feature meets them.
    /// Not a setting: what the importer checks the layer's features against (the features
    /// several rules pick).
    pub rules: Vec<RuleFilter>,
    /// A categorized renderer classed by expression: the expression as QGIS wrote it, and what
    /// the layer is drawn with where it doesn't read on the layer's fields. Not a setting.
    pub categories_by: Option<CategoriesBy>,
    /// A categorized renderer's classes from boolean categories (`type="bool"`), by their keys:
    /// matched to the layer's field where it is added (a boolean field prints `True`, text reads
    /// `true` as it is). Not a setting.
    pub bool_classes: Vec<String>,
}

/// A categorized renderer by an expression, for where the expression doesn't read on the layer
/// (checked where the layer is added, as rules and filters are, not by [`Style::apply`]): every
/// feature is drawn with its first switched-on category's symbol, strokes and fills (`first`;
/// none: nothing drawn), noted with the expression as QGIS wrote it (`qgis`).
#[derive(Clone, Debug, PartialEq)]
pub struct CategoriesBy {
    pub qgis: String,
    pub first: Option<(crate::symbology::Symbol, Vec<LineStroke>, Vec<crate::fills::FillLayer>)>,
}

/// What redacts a note's text before [`quoted_expression`] cuts it: set by the engine, which knows
/// the logins to take out ([`set_redactor`]); none, and the text is cut as it is.
static REDACTOR: std::sync::OnceLock<fn(&str) -> String> = std::sync::OnceLock::new();

/// Sets what [`quoted_expression`] redacts with, once for the process (a later call changes
/// nothing): a note is redacted again when it is published, but a login cut in two there would no
/// longer be recognised.
pub fn set_redactor(redact: fn(&str) -> String) {
    let _ = REDACTOR.set(redact);
}

/// A style's expression as a note quotes it: trimmed, redacted whole ([`set_redactor`]), then cut
/// to 80 characters with `…` when longer (one too long to read is longer than the expression
/// limit, so isn't quoted whole). Without a redactor one that would be cut isn't quoted at all
/// (fails closed): whole, the note is redacted when it is published, but cut it might not be.
pub fn quoted_expression(expr: &str) -> String {
    let redacted = REDACTOR.get().map(|redact| redact(expr.trim()));
    let e = redacted.as_deref().unwrap_or(expr).trim();
    let shown: String = e.chars().take(80).collect();
    match (shown.len() < e.len(), redacted.is_some()) {
        (false, _) => shown,
        (true, true) => format!("{shown}…"),
        (true, false) => "…".to_string(),
    }
}

/// Renames the Unique Values class `from` of `r` to `to`, with its label, strokes and fills;
/// `false` (nothing renamed) when there is no such class or another class is already `to`.
pub fn rename_class(r: &mut Renderer, from: &str, to: &str) -> bool {
    let Renderer::Unique { classes, class_labels, class_strokes, class_fills, off, .. } = r else { return false };
    if from == to {
        return true;
    }
    if classes.iter().any(|c| c.0 == to) {
        return false;
    }
    let Some(c) = classes.iter_mut().find(|c| c.0 == from) else { return false };
    c.0 = to.to_string();
    if let Some(v) = class_labels.remove(from) {
        class_labels.insert(to.to_string(), v);
    }
    if let Some(v) = class_strokes.remove(from) {
        class_strokes.insert(to.to_string(), v);
    }
    if let Some(v) = class_fills.remove(from) {
        class_fills.insert(to.to_string(), v);
    }
    if off.remove(from) {
        off.insert(to.to_string());
    }
    true
}

/// A boolean category's value as RustGIS prints a boolean (`True`, `False`) when `printed`, else
/// as QGIS writes it (`true`, `false`); `None` for any other value.
pub fn bool_key(v: &str, printed: bool) -> Option<&'static str> {
    match (v.eq_ignore_ascii_case("true"), v.eq_ignore_ascii_case("false"), printed) {
        (true, _, true) => Some("True"),
        (true, _, false) => Some("true"),
        (_, true, true) => Some("False"),
        (_, true, false) => Some("false"),
        _ => None,
    }
}

/// One rule of a rule-based renderer classed by expression: its class (`key`), the condition it
/// is drawn by (`when`: its filters, an else rule's siblings, its scale range), its filter alone
/// (its filters and its parents') and the scales it draws between (RustGIS's: out to 1:`out`, in
/// to 1:`inside`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RuleFilter {
    pub key: String,
    pub when: String,
    pub condition: String,
    pub out: Option<f64>,
    pub inside: Option<f64>,
}

/// A rule beside an else rule: its filter (none: every feature), the scales it draws between
/// (RustGIS's scales: drawn out to 1:`.0`, in to 1:`.1`), and for one that draws nothing itself,
/// the rules under it it draws through (`under`). The else rule takes what none of them draws.
pub(super) struct Sibling {
    pub(super) filter: Option<String>,
    pub(super) scales: (Option<f64>, Option<f64>),
    pub(super) under: Option<Vec<Sibling>>,
}

/// The siblings an else rule beside `rules` is the rest of (`None`: more than `budget` rules
/// under them, or nested more than 32 deep). As QGIS has it, a rule counts only where it draws
/// (`itself`: with a symbol or label settings) or where a rule under it does; a switched-off rule
/// never does. Else rules count among the rules under a sibling (`with_else`), each drawing where
/// it does.
pub(super) fn siblings<'a, 'i: 'a>(
    rules: impl Iterator<Item = Node<'a, 'i>>,
    parent: (Option<f64>, Option<f64>),
    itself: &impl Fn(Node) -> bool,
    with_else: bool,
    depth: usize,
    budget: &mut usize,
) -> Option<Vec<Sibling>> {
    let mut out = Vec::new();
    for r in rules.filter(|c| c.has_tag_name("rule") && c.attribute("active") != Some("0")) {
        if depth > 32 || *budget == 0 {
            return None;
        }
        *budget -= 1;
        let filter = r.attribute("filter").map(str::trim).filter(|f| !f.is_empty());
        let filter = match filter {
            Some(f) if f.eq_ignore_ascii_case("ELSE") && !with_else => continue,
            Some(f) if f.eq_ignore_ascii_case("ELSE") => None,
            f => f.map(str::to_string),
        };
        let scales = rule_scales(r, parent);
        let under = if itself(r) { None } else { Some(siblings(r.children(), scales, itself, true, depth + 1, budget)?) };
        // (One that draws nothing, nor anything under it, takes nothing from the else rule.)
        if under.as_ref().is_none_or(|u| !u.is_empty()) {
            out.push(Sibling { filter, scales, under });
        }
    }
    Some(out)
}

/// The scales a rule draws between (as [`Sibling::scales`]) inside a parent drawing between
/// `parent`: its scalemaxdenom is the out-beyond limit, its scalemindenom the in-beyond, and a
/// rule inside another is drawn only within both ranges.
pub(super) fn rule_scales(rule: Node, parent: (Option<f64>, Option<f64>)) -> (Option<f64>, Option<f64>) {
    let denom = |k: &str| {
        rule.attribute(k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite() && *v > 0.0).map(|v| v * QGIS_SCALE)
    };
    (
        match (denom("scalemaxdenom"), parent.0) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        },
        match (denom("scalemindenom"), parent.1) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        },
    )
}

/// `filter` with the conditions of the scale range `scales` (`@map_scale`; none, as in an export,
/// meets every range).
pub(super) fn within(filter: String, scales: (Option<f64>, Option<f64>)) -> String {
    let mut c = filter;
    if let Some(out) = scales.0 {
        c.push_str(&format!(" AND (@map_scale IS NULL OR @map_scale <= {})", out.round()));
    }
    if let Some(inside) = scales.1 {
        c.push_str(&format!(" AND (@map_scale IS NULL OR @map_scale >= {})", inside.round()));
    }
    c
}

/// What an else rule beside `siblings` takes: none of what they draw, at their scales. A filter
/// unknown (null) for a feature isn't met, as QGIS has it. `None` when a filter can't be read, or
/// the siblings weren't (see [`siblings`]).
pub(super) fn none_of(siblings: &Option<Vec<Sibling>>) -> Option<String> {
    let drawn_by = siblings.as_ref()?.iter().map(drawn_by).collect::<Option<Vec<String>>>()?;
    Some(if drawn_by.is_empty() { String::new() } else { format!("NOT coalesce({}, FALSE)", drawn_by.join(" OR ")) })
}

/// Where a sibling draws: its filter at its scales, and for one drawing through the rules under
/// it, where one of them does.
fn drawn_by(sib: &Sibling) -> Option<String> {
    let f = match &sib.filter {
        Some(f) => format!("({})", expr::to_sql(f)?),
        None => "TRUE".into(),
    };
    let mut c = within(f, sib.scales);
    if let Some(under) = &sib.under {
        let under = under.iter().map(drawn_by).collect::<Option<Vec<String>>>()?;
        c = format!("{c} AND ({})", under.join(" OR "));
    }
    Some(format!("({c})"))
}

/// Whether an expression reads the map's scale (`@map_scale`, `$scale`), outside quotes.
pub fn reads_scale(expr: &str) -> bool {
    expr::reads_scale(expr)
}

/// How many of the rules `roots` and those under them draw (`draws`): switched on, and under no
/// rule switched off. For the rules a reader leaves out.
pub(super) fn drawing_rules<'a, 'i: 'a>(roots: impl Iterator<Item = Node<'a, 'i>>, draws: impl Fn(Node) -> bool) -> usize {
    let on = |n: Node| n.attribute("active") != Some("0");
    roots
        .filter(|r| r.has_tag_name("rule"))
        .map(|r| {
            r.descendants()
                .filter(|d| d.has_tag_name("rule") && draws(*d))
                .filter(|d| d.ancestors().take_while(|a| *a != r).chain(std::iter::once(r)).all(|a| !a.has_tag_name("rule") || on(a)))
                .count()
        })
        .sum()
}

/// The expression that classes a feature by the first of `rules` it meets: `CASE WHEN <when>
/// THEN '<key>' … END`.
pub fn rules_expression(rules: &[RuleFilter]) -> String {
    let whens: Vec<String> = rules.iter().map(|r| format!("WHEN {} THEN '{}'", r.when, r.key.replace('\'', "''"))).collect();
    format!("CASE {} END", whens.join(" "))
}

impl Style {
    /// Checks an imported diagram against the destination's fields. Its size classification
    /// is compared with the categories actually retained, so provisional import notes agree.
    pub fn check_diagram_fields(&self, layer: &mut crate::Layer, name: &str, report: &mut Report) {
        diagram::check_fields(layer, name, self.diagram_by.as_deref(), report);
    }

    /// Gives `layer` this style's parts (those it sets).
    pub fn apply(&self, layer: &mut crate::Layer) {
        if let Some(t) = self.transparency {
            layer.transparency = t;
        }
        if let Some(b) = self.blend {
            layer.blend = b;
        }
        if let Some(s) = self.min_scale {
            layer.min_scale = s;
        }
        if let Some(s) = self.max_scale {
            layer.max_scale = s;
        }
        // A raster takes its raster style (when its bands are there), and none of a feature
        // layer's parts.
        if let Some(r) = layer.raster.as_mut() {
            if let Some(st) = self.raster.as_ref().filter(|_| self.raster_misfit(r).is_none()) {
                r.set_explicit_style(st.clone());
            }
            return;
        }
        if let Some(b) = self.feature_blend {
            layer.feature_blend = b;
        }
        if let Some(r) = &self.renderer {
            layer.renderer = r.clone();
            // Merged or filled outside as its renderer says, as QGIS's renderer replaces the
            // wrapper around the one it had: only on a layer that can be (not a graphics layer).
            let kind = layer.geometry_type();
            let shapes = !layer.graphics && matches!(kind, rustgis_data::GeometryType::Polygon | rustgis_data::GeometryType::Polyline);
            layer.inverted = self.inverted && shapes && kind == rustgis_data::GeometryType::Polygon;
            layer.merged = (self.merged && shapes) || (self.merged_first && layer.inverted);
        }
        if let Some(sh) = self.shadow {
            layer.shadow = sh;
        }
        if let Some(g) = self.glow {
            layer.glow = g;
        }
        if let Some(s) = &self.line_strokes {
            layer.line_strokes = s.clone();
        }
        // (Only a polygon layer's fills draw.)
        if let Some(f) = self.fill_layers.as_ref().filter(|_| layer.geometry_type() == rustgis_data::GeometryType::Polygon) {
            layer.fill_layers = f.clone();
        }
        if let Some(on) = self.stroke_levels {
            layer.stroke_levels = on;
        }
        // (Only a polygon layer's outlines.)
        if let Some(l) = self.fill_outline_level.filter(|_| layer.geometry_type() == rustgis_data::GeometryType::Polygon) {
            layer.fill_outline_level = l;
        }
        // Only a point layer's markers turn.
        if let Some(r) = &self.marker_rotation {
            layer.marker_rotation = r.clone().filter(|_| layer.geometry_type() == rustgis_data::GeometryType::Point);
        }
        if let Some(by) = &self.symbol_by {
            layer.symbol_by = by.clone();
            // Only a point layer's markers turn.
            if layer.geometry_type() != rustgis_data::GeometryType::Point {
                layer.symbol_by.angle = None;
            }
        }
        if let Some(by) = &self.size_by {
            layer.size_by.clone_from(by);
        }
        if let Some(r) = self.reference_scale {
            layer.reference_scale = Some(r);
        }
        if let Some(l) = &self.labels {
            layer.labels = l.clone();
        }
        // (A graphics layer takes no diagram.)
        if let Some(d) = self.diagram.as_ref().filter(|_| !layer.graphics) {
            layer.diagram = Some(d.clone());
        }
        // Only a polygon layer stands up.
        if let Some(x) = self.extrusion.as_ref().filter(|_| layer.geometry_type() == rustgis_data::GeometryType::Polygon) {
            layer.extrusion.clone_from(x);
        }
        // Only a point layer draws a heat map; bins it had are kept for the way back. Another
        // renderer takes a heat map's place, as in QGIS: the points drawn with its symbols, not
        // binned (a layer binned without a heat map stays binned).
        let points = layer.geometry_type() == rustgis_data::GeometryType::Point;
        if let Some(h) = self.heat.as_ref().filter(|_| points) {
            let mut a = layer.aggregation.take().unwrap_or_else(|| crate::effects::Aggregation::bins(true, 24.0));
            a.heat = Some(h.clone());
            // A heat map takes the place of clusters or displacement, keeping none of their
            // settings, as `layer.aggregation` does.
            a.cluster = None;
            a.displacement = None;
            layer.aggregation = Some(a);
        } else if points && (self.cluster.is_some() || self.displacement.is_some()) {
            // Clusters or displacement in place of what the layer had, its bins kept for the
            // way back, as `layer.aggregation` keeps them.
            let mut a = layer.aggregation.take().unwrap_or_else(|| crate::effects::Aggregation::bins(true, 24.0));
            a.heat = None;
            a.cluster.clone_from(&self.cluster);
            a.displacement.clone_from(&self.displacement);
            layer.aggregation = Some(a);
        } else if self.renderer.is_some()
            && layer.aggregation.as_ref().is_some_and(|a| a.heat.is_some() || a.cluster.is_some() || a.displacement.is_some())
        {
            // Clusters and displacement too: in QGIS each is the layer's renderer.
            layer.aggregation = None;
        }
        // Classes switched off are kept only on a layer they leave out of its groups: elsewhere
        // they change nothing drawn, and needn't be required of an older reader.
        // (A heat map takes grouping's place, so the layer's own classes too.)
        let groups = points && self.heat.is_none() && (self.cluster.is_some() || self.displacement.is_some());
        let heat = points && self.heat.is_some();
        if (self.renderer.is_some() || heat) && !groups {
            layer.renderer.clear_off();
        }
    }

    /// Checks an applied heat map against the layer it went on: a layer other than points draws
    /// none; a radius in map units becomes metres by the QGIS project's units (the layer's for a
    /// style on its own, noted; a degree taken as 111,320 m, the equator's; Web Mercator's metres
    /// as ground metres at the layer's middle latitude); a radius out of RustGIS's range is held to
    /// it; and a weight that doesn't read on the layer's fields is left out (each point then
    /// counts 1, as QGIS counts a point whose weight fails), one that reads is kept, counted as
    /// QGIS counts it ([`qgis_weight`]). Each change noted.
    pub fn check_heat(&self, layer: &mut crate::Layer, name: &str, report: &mut Report) {
        if self.heat.is_none() {
            return;
        }
        if layer.geometry_type() != rustgis_data::GeometryType::Point {
            report.lost(name, NoteKind::Approximated, LossCode::ApproximatedQgisImport, "its heat map renderer, which draws only points");
            return;
        }
        // The system its rows are held in, as for an extrusion's height.
        let crs = match &layer.source {
            Some(src) if !src.is_open() => None,
            Some(src) => Some(src.coord_crs()),
            None => Some(layer.dataset.coord_crs()),
        };
        // The system its map units are in: the project's, else the layer's, noted.
        let units = if !self.heat_in_map_units {
            None
        } else {
            use rustgis_data::raster::crs::Crs;
            match self.heat_units.as_deref() {
                Some(text) => match Crs::parse(text) {
                    Ok(c) => Some(c),
                    Err(_) => {
                        report.approximated(
                            name,
                            "its heat map radius in map units, taken in the layer's units (the project's coordinate system doesn't read)",
                        );
                        crs
                    }
                },
                None => {
                    report.approximated(
                        name,
                        "its heat map radius in map units, taken in the layer's units (QGIS takes them in its project's)",
                    );
                    crs
                }
            }
        };
        // Where its points are, for a radius in a Mercator's units only (a layer held in another
        // system than lon/lat converts every point for it).
        let mercator_name = units.and_then(mercator);
        let middle = mercator_name.map(|_| layer.extent());
        let Some(h) = layer.aggregation.as_mut().and_then(|a| a.heat.as_mut()) else { return };
        if self.heat_in_map_units {
            match units {
                None => report.approximated(
                    name,
                    "its heat map radius in map units, taken as metres (the layer's source isn't open to say its units)",
                ),
                Some(c) if c.is_geographic() => {
                    h.radius *= 111_320.0;
                    report.approximated(name, "its heat map radius in degrees, taken as 111,320 m a degree (the equator's)");
                }
                // A Mercator stretches the ground by about 1 / cos(latitude): ground metres where
                // the layer's points are, measured on the projection there (its unit, scale and
                // standard parallel all in it).
                Some(c) if let Some(m) = mercator_name => {
                    let at = middle.map(|e| ((e.min_x + e.max_x) / 2.0, (e.min_y + e.max_y) / 2.0));
                    match at.and_then(|(lon, lat)| mercator_ground(c, lon, lat).map(|f| (lat, f))) {
                        Some((lat, f)) => {
                            h.radius *= f;
                            report.approximated(
                                name,
                                format!("its heat map radius in {m} units, as ground metres at {}° latitude", two_places(lat)),
                            );
                        }
                        None => {
                            h.radius *= c.metres_per_unit();
                            report.approximated(
                                name,
                                format!("its heat map radius in {m} units, taken as ground metres (the layer has no place inside its latitudes to scale it at)"),
                            );
                        }
                    }
                }
                Some(c) => h.radius *= c.metres_per_unit(),
            }
        }
        let (unit, (lo, hi)) =
            if h.metres { ("m", crate::effects::HEAT_RADIUS_METRES) } else { ("points", crate::effects::HEAT_RADIUS_POINTS) };
        // A radius too large to hold (overflowing once converted) is held to the most, as any too
        // large one is.
        let drawn = if h.radius.is_nan() { h.drawn_radius() } else { h.radius.clamp(lo, hi) };
        if drawn.to_bits() != h.radius.to_bits() {
            let was =
                if h.radius.is_finite() { format!(" of {} {unit},", two_places(h.radius)) } else { ", too large to hold,".to_string() };
            report.approximated(name, format!("its heat map radius{was} held to RustGIS's {lo} to {hi} {unit}"));
            h.radius = drawn;
        }
        if let Some(w) = h.weight.take() {
            let said = |e: &str| format!("its heat map weight `{}`, {e}: each point counts 1", quoted_expression(&w));
            // A field's name on its own QGIS looks up before reading an expression (a field named
            // `$area` or `@map_scale` too).
            let field = layer.dataset.field_index(w.trim()).and_then(|i| layer.dataset.fields.get(i));
            let read = match field {
                // RustGIS's expressions can't name a field with a double quote in its name.
                Some(f) if f.name.contains('"') => {
                    Err("which doesn't read on the layer's fields (its name holds a double quote)".to_string())
                }
                Some(_) => Ok(qgis_weight(&w, &layer.dataset)),
                None if expr::reads_measure(&w) => Err("which measures geometry".to_string()),
                None => {
                    let w = expr::rustgis_scales(&w);
                    rustgis_data::query::parse_fields(&w, &layer.dataset)
                        .map(|_| qgis_weight(&w, &layer.dataset))
                        .map_err(|e| format!("which doesn't read on the layer's fields ({e})"))
                }
            };
            // What it became must read too (its wrapping adds depth and length).
            match read.and_then(|weight| {
                rustgis_data::query::parse_fields(&weight, &layer.dataset)
                    .map(|_| weight)
                    .map_err(|e| format!("which doesn't read once counted as QGIS counts it ({e})"))
            }) {
                Ok(weight) => h.weight = Some(weight),
                Err(e) => report.skipped(name, said(&e)),
            }
        }
    }

    /// What this style draws a point `layer`'s points as beside its renderer, by the name notes
    /// give it: a heat map, clusters or displacement; `None` on another layer, or for none.
    pub fn effect_on(&self, layer: &crate::Layer) -> Option<&'static str> {
        if layer.geometry_type() != rustgis_data::GeometryType::Point {
            return None;
        }
        if self.heat.is_some() {
            Some("heat map")
        } else if self.cluster.is_some() {
            Some("point clusters")
        } else {
            self.displacement.as_ref().map(|_| "point displacement")
        }
    }

    /// What a style applied to `layer` takes away of how it draws its points, said: its heat map,
    /// clusters or displacement, which the style's renderer, or its own of another kind, takes
    /// the place of, as in QGIS, where each is the layer's renderer ([`Style::apply`]). Asked
    /// before applying, so it can be said; one of the same kind is said after
    /// ([`Style::own_effect_replaced`]).
    pub fn replaced_effect(&self, layer: &crate::Layer) -> Option<String> {
        let had = effect_of(layer)?;
        match self.effect_on(layer) {
            Some(own) if own == had => None,
            Some(own) => {
                let theirs = if had == "point clusters" { "their" } else { "its" };
                let take = if own == "point clusters" { "take" } else { "takes" };
                Some(format!("the layer's {had}, which the style's {own} {take} the place of ({theirs} settings aren't kept)"))
            }
            None if self.renderer.is_some() => Some(match had {
                "heat map" => "the layer's heat map, which its renderer takes the place of: its points drawn with the style's symbols (the bins kept under the heat map aren't kept)".to_string(),
                "point clusters" => "the layer's point clusters, which its renderer takes the place of: its points drawn one by one with the style's symbols".to_string(),
                _ => "the layer's point displacement, which its renderer takes the place of: its points drawn where they are with the style's symbols".to_string(),
            }),
            None => None,
        }
    }

    /// Said after applying, `before` being the layer's aggregation then: its own heat map,
    /// clusters or displacement settings, which the style's of the same kind replaced with
    /// others.
    pub fn own_effect_replaced(&self, before: Option<&crate::effects::Aggregation>, layer: &crate::Layer) -> Option<String> {
        let kind = self.effect_on(layer)?;
        let after = layer.aggregation.as_ref()?;
        let before = before?;
        let changed = match kind {
            "heat map" => before.heat.is_some() && before.heat != after.heat,
            "point clusters" => before.heat.is_none() && before.cluster.is_some() && before.cluster != after.cluster,
            _ => {
                before.heat.is_none()
                    && before.cluster.is_none()
                    && before.displacement.is_some()
                    && before.displacement != after.displacement
            }
        };
        let verb = if kind == "point clusters" { "replace" } else { "replaces" };
        changed.then(|| format!("the layer's own {kind} settings, which the style's {kind} {verb}"))
    }

    /// Checks an applied 2.5D extrusion against the layer it went on: its height field must be
    /// one of the layer's, and its height, in the layer's units as QGIS reads it, becomes metres
    /// (feet times 0.3048); a layer in degrees, whose height QGIS reads as degrees, or one whose
    /// field is missing (QGIS's height is then empty), lies flat. Noted either way; the notes on
    /// how it is raised are the caller's to take back ([`Style::left_flat`]) where
    /// the layer isn't raised in the end, once whatever left it flat. The heights are counted in
    /// one pass over the rows, a comparison each, with no Cancel check.
    pub fn check_extrusion(&self, layer: &mut crate::Layer, name: &str, report: &mut Report) {
        let Some(Some(x)) = &self.extrusion else { return };
        // The system its rows are held in: a layer read in place holds its source's (the file's
        // own, or a database table's own), which its rows take only at its first view.
        let crs = match &layer.source {
            // Not open yet: its units unknown, said where it is raised.
            Some(src) if !src.is_open() => None,
            Some(src) => Some(src.coord_crs()),
            None => Some(layer.dataset.coord_crs()),
        };
        let flat = if layer.geometry_type() != rustgis_data::GeometryType::Polygon {
            "its 2.5D renderer, which raises only polygons".to_string()
        } else if crs.is_some_and(|c| c.is_geographic()) {
            "its 2.5D height, in degrees as the layer's coordinates are: drawn flat".to_string()
        } else if let Some(f) = x.field.as_deref().filter(|f| layer.dataset.field_index(f).is_none()) {
            format!("its 2.5D height from the field `{f}`, which the layer hasn't: drawn flat")
        } else {
            // Features whose height is no number, or 0 or less, lie flat (QGIS draws no number
            // flat, and RustGIS's extrusion rises no lower than the ground): counted, said.
            // (Where the expression gives a height for no number, only numbers of 0 or less lie flat.)
            let fallback = x.height > 0.0;
            let what = if fallback { "a number of 0 or less" } else { "no number above 0" };
            if let Some(f) = x.field.as_deref().filter(|_| layer.is_streamed()) {
                // A layer read in place holds only its view's rows: said, without a count.
                report.skipped(
                    name,
                    format!("the 2.5D height of features whose `{f}` is {what}, if there are any (not counted: the layer is read in place): drawn flat"),
                );
            } else if let Some((f, i)) = x.field.as_deref().and_then(|f| Some((f, layer.dataset.field_index(f)?))) {
                let rows = layer.dataset.features.len();
                // (A feature without a geometry draws nothing, so it isn't counted.)
                let level = (0..rows)
                    .filter(|&r| layer.dataset.features.has_geometry(r))
                    .filter(|&r| match layer.dataset.value(r, i).as_f64().filter(|v| v.is_finite()) {
                        Some(v) => v <= 0.0,
                        None => !fallback,
                    })
                    .count();
                if level > 0 {
                    report.lost(
                        name,
                        NoteKind::Approximated,
                        LossCode::ApproximatedQgisImport,
                        format!("the 2.5D height of {level} of {rows} features, whose `{f}` is {what}: drawn flat"),
                    );
                }
            }
            if crs.is_none() {
                report.approximated(name, "its 2.5D height, taken as metres (the layer's source isn't open to say its units)");
            }
            let unit = crs.map_or(1.0, |c| c.metres_per_unit());
            if let Some(l) = layer.extrusion.as_mut()
                && unit != 1.0
            {
                // (Its metres are its field or height times the factor.)
                l.factor *= unit;
            }
            return;
        };
        if layer.geometry_type() == rustgis_data::GeometryType::Polygon {
            layer.extrusion = None;
        }
        report.lost(name, NoteKind::Approximated, LossCode::ApproximatedQgisImport, flat);
    }

    /// For a layer a 2.5D style didn't raise: takes back the notes on how it is raised (once per
    /// layer: a note said for two layers of one name counts twice) and, for a feature layer
    /// (`features`), says what it draws otherwise lying flat.
    pub fn left_flat(&self, name: &str, features: bool, report: &mut Report) {
        for t in &self.extrusion_notes {
            report.forget(name, NoteKind::Approximated, t);
        }
        if features {
            for t in &self.extrusion_flat_notes {
                report.approximated(name, t.clone());
            }
        }
    }

    /// For a layer this style's heat map didn't go on (a raster, tiles, a layer that isn't of
    /// points, one left out): takes back the notes on how it is drawn.
    pub fn not_heated(&self, name: &str, report: &mut Report) {
        for (kind, loss, t) in &self.heat_notes {
            report.forget_coded(name, *kind, *loss, t);
        }
    }

    /// For a layer this style's clusters or displacement didn't go on (a raster, tiles, a layer
    /// that isn't of points, one left out): takes back the notes on how they are drawn.
    pub fn not_grouped(&self, name: &str, report: &mut Report) {
        for (kind, loss, t) in &self.grouping_notes {
            report.forget_coded(name, *kind, *loss, t);
        }
    }

    /// For a style whose feature symbols were not used (a raster, tiles, or a layer left out):
    /// takes back only this style's provisional marker-picture losses.
    pub fn not_pictured(&self, name: &str, report: &mut Report) {
        for ((kind, loss, text), count) in &self.picture_notes {
            report.forget_counted(name, *kind, Some(*loss), text, *count);
        }
    }

    /// Says a style's clusters or displacement that the layer they were applied to can't draw:
    /// a layer that isn't of points, which draws with the renderer inside them.
    pub fn check_grouping(&self, layer: &crate::Layer, name: &str, report: &mut Report) {
        if let Some(what) = self.grouping_renderer().filter(|_| layer.geometry_type() != rustgis_data::GeometryType::Point) {
            report.lost(
                name,
                NoteKind::Approximated,
                LossCode::ApproximatedQgisImport,
                format!("its {what} renderer, which groups only points: its features drawn ungrouped"),
            );
        }
    }

    /// Says a style's lines that fade along them, on a layer they were applied to that isn't one of
    /// lines, which doesn't draw them, or that draws its features merged.
    pub fn check_line_gradients(&self, layer: &crate::Layer, name: &str, report: &mut Report) {
        let fades = |strokes: &[LineStroke]| strokes.iter().any(|s| s.fade().is_some());
        let any = self.line_strokes.as_deref().is_some_and(fades) || self.renderer.as_ref().is_some_and(|r| r.any_class_strokes(fades));
        if any && (layer.graphics || layer.geometry_type() != rustgis_data::GeometryType::Polyline) {
            report.lost(
                name,
                NoteKind::Approximated,
                LossCode::ApproximatedQgisImport,
                "its interpolated lines, which draw only on a line layer (a polygon's outline has one colour)",
            );
        } else if any && layer.merges() && layer.merged_apart_on(false).is_none() {
            report.lost(
                name,
                NoteKind::Approximated,
                LossCode::ApproximatedQgisImport,
                "its merged features' interpolated lines: each merged line fades on its own, which QGIS may not do",
            );
        }
    }

    /// Says a style's merged feature or inverted polygon renderer that the layer it was applied
    /// to doesn't draw: one of the wrong kind (it draws with the renderer inside), or one whose
    /// features are styled one by one, extruded or read in place (the setting kept, drawn apart).
    pub fn check_merged(&self, layer: &crate::Layer, name: &str, report: &mut Report) {
        use rustgis_data::GeometryType as G;
        if self.renderer.is_none() {
            return;
        }
        // What draws in place of a wrapper the layer can't take: a graphics layer draws each
        // graphic's own symbol, whatever the renderer.
        let instead = if layer.graphics { "each graphic keeps its own symbol" } else { "drawn by the renderer inside it" };
        if self.inverted_around_merged {
            let what = "its merged feature renderer inside an inverted polygon renderer, which QGIS draws as nothing";
            if layer.graphics {
                let text = format!("{what}: {instead}");
                report.lost(name, NoteKind::Approximated, LossCode::ApproximatedPolygonsInverted, text);
            } else {
                report.skipped(name, format!("{what}: nor does RustGIS"));
            }
        }
        let kind = layer.geometry_type();
        if self.inverted && (layer.graphics || kind != G::Polygon) {
            let merged = if self.merged_first { " (its polygons merged first)" } else { "" };
            report.lost(
                name,
                NoteKind::Approximated,
                LossCode::ApproximatedPolygonsInverted,
                format!("its inverted polygon renderer{merged}, which fills only around polygons: {instead}"),
            );
        } else if let Some(why) = layer.inverted_apart_on(false, layer.source.is_some()) {
            report.lost(
                name,
                NoteKind::Approximated,
                LossCode::ApproximatedPolygonsInverted,
                format!("its inverted polygon renderer, kept, its polygons drawn filled: {why}"),
            );
        }
        if self.merged && (layer.graphics || !matches!(kind, G::Polygon | G::Polyline)) {
            report.lost(
                name,
                NoteKind::Approximated,
                LossCode::ApproximatedMergedFeatures,
                format!("its merged feature renderer, which merges only lines and polygons: {instead}"),
            );
        } else if let Some(why) = layer.merged_apart_on(false) {
            // Merged by the inverted polygon renderer's "Merge polygons before rendering" alone.
            let what = if self.merged {
                "its merged feature renderer, kept, its features"
            } else {
                "its inverted polygon renderer's Merge polygons before rendering, kept, its polygons"
            };
            report.lost(name, NoteKind::Approximated, LossCode::ApproximatedMergedFeatures, format!("{what} drawn apart: {why}"));
        }
    }

    /// Said after applying, `before` being the layer's Merge features and Fill outside then: those
    /// its renderer turned off, as QGIS's renderer takes the place of the wrapper around the one
    /// it had.
    pub fn own_merge_replaced(&self, before: (bool, bool), layer: &crate::Layer) -> Option<String> {
        self.renderer.as_ref()?;
        let off: Vec<&str> = [(before.0 && !layer.merged, "Merge features"), (before.1 && !layer.inverted, "Fill outside")]
            .into_iter()
            .filter_map(|(o, n)| o.then_some(n))
            .collect();
        match off.as_slice() {
            [] => None,
            [one] => Some(format!("the layer's {one}, turned off: the style's renderer has none")),
            _ => Some("the layer's Merge features and Fill outside, turned off: the style's renderer has neither".to_string()),
        }
    }

    /// The QGIS renderer its clusters or displacement came from, by name, if either.
    pub fn grouping_renderer(&self) -> Option<&'static str> {
        if self.cluster.is_some() { Some("point cluster") } else { self.displacement.as_ref().map(|_| "point displacement") }
    }

    /// Why this style's raster colouring doesn't fit the raster `r` (it reads a band the file
    /// hasn't), or `None` when it fits or there is none.
    pub fn raster_misfit(&self, r: &crate::raster::RasterLayer) -> Option<String> {
        let st = self.raster.as_ref()?;
        let count = r.drawing_grid()?.band_count();
        let band = st.renderer.bands().into_iter().find(|b| *b >= count)?;
        Some(format!("its raster colouring, which reads band {} of a raster with {count}", band + 1))
    }
}

/// How `layer` draws its points beside its renderer, by the name notes give it: a heat map,
/// clusters or displacement (as drawn: a heat map before clusters before displacement).
fn effect_of(layer: &crate::Layer) -> Option<&'static str> {
    let a = layer.aggregation.as_ref()?;
    if a.heat.is_some() {
        Some("heat map")
    } else if a.cluster.is_some() {
        Some("point clusters")
    } else {
        a.displacement.as_ref().map(|_| "point displacement")
    }
}

/// Which fallback element supplied [`Project::crs`] when the primary coordinate system did not
/// read, so import notes can name what stood in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrsFallback {
    /// `mapcanvas/destinationsrs`.
    Canvas,
    /// Legacy `properties/SpatialRefSys/ProjectCrs`.
    Legacy,
}

/// A QGIS project's layers and view, read from its `.qgs` text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Project {
    pub title: String,
    /// The project's coordinate system (`EPSG:2056`, `ESRI:…`, WKT, or a PROJ string), the map's
    /// projection.
    pub crs: Option<String>,
    /// The original `<authid>` of `projectCrs` when present (for notes when resolution fails or
    /// falls back to embedded WKT/PROJ).
    pub crs_authid: Option<String>,
    /// Why `projectCrs` could not be resolved (naming each definition kind tried and its parser
    /// error), when non-empty definitions were present and none could be parsed; also kept when
    /// `mapcanvas/destinationsrs` or legacy `properties/SpatialRefSys/ProjectCrs` was substituted
    /// so import notes can report the fallback.
    pub crs_error: Option<String>,
    /// Which fallback element supplied `crs` when the primary coordinate system did not read (for
    /// import notes); `None` when no substitution happened.
    pub crs_fallback: Option<CrsFallback>,
    /// What parsing an embedded WKT or PROJ definition approximated or dropped: a datum or
    /// transformation, or a compound system's vertical part (`dropped.vertical-crs`), one note each.
    pub crs_notes: Vec<rustgis_data::loss::Note>,
    /// The view when it was saved: [xmin, ymin, xmax, ymax] in the project's coordinate system.
    pub extent: Option<[f64; 4]>,
    /// Its layers, top first, as its layer tree orders them.
    pub layers: Vec<ProjectLayer>,
    /// Its main annotation layer, drawn over its layers, when it holds any annotation.
    pub main_annotations: Option<ProjectLayer>,
    /// The groups of its layer tree (of QGIS 2's legend before it), each before the groups in it.
    pub groups: Vec<ProjectGroup>,
    /// The map's rotation when it was saved, in degrees: QGIS turns the map this far clockwise.
    pub rotation: f64,
    /// Its spatial bookmarks, in the order QGIS lists them.
    pub bookmarks: Vec<ProjectBookmark>,
    /// Its relations between layers.
    pub relations: Vec<ProjectRelation>,
    /// Its print layouts, each page a layout of its own ([`layout`]).
    pub layouts: Vec<ProjectLayout>,
}

/// A group of a QGIS project's layer tree.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectGroup {
    pub name: String,
    /// Its own box checked in the layer tree (the groups holding it apply on top).
    pub checked: bool,
    /// Open in the layer tree.
    pub expanded: bool,
    /// The group it is in, as an index into [`Project::groups`]: `None` at the top level.
    pub parent: Option<usize>,
    /// 0 = opaque, 100 = invisible: the opacity of a QGIS group layer (a group drawn as one).
    pub transparency: Option<f32>,
    /// A group layer's visibility range (RustGIS's scales, see [`QGIS_SCALE`]): its layers draw
    /// only when zoomed in beyond 1:`min_scale` and out beyond 1:`max_scale`. QGIS 4.2 doesn't
    /// save one for a group layer (measured), but a file may have one.
    pub min_scale: Option<f64>,
    pub max_scale: Option<f64>,
}

/// One layer of a QGIS project.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectLayer {
    pub id: String,
    pub name: String,
    /// QGIS's data provider (`ogr`, `gdal`, `wms`, `delimitedtext`, …).
    pub provider: String,
    pub source: Source,
    /// Its coordinate system (`EPSG:…`, `ESRI:…`, WKT, or PROJ string), when QGIS records a
    /// usable one.
    pub crs: Option<String>,
    /// The original `<authid>` of `<srs>` when present.
    pub crs_authid: Option<String>,
    /// Why `<srs>` could not be resolved (naming each definition kind tried and its parser error),
    /// when non-empty definitions were present and none could be parsed.
    pub crs_error: Option<String>,
    /// What parsing an embedded WKT or PROJ definition approximated or dropped: a datum or
    /// transformation, or a compound system's vertical part (`dropped.vertical-crs`), one note each.
    pub crs_notes: Vec<rustgis_data::loss::Note>,
    /// QGIS's kind of layer (`vector`, `raster`, `vector-tile`, `annotation`, `mesh`, …).
    pub kind: String,
    /// A vector layer (`false`: raster, mesh, point cloud and the like).
    pub vector: bool,
    /// Checked in the layer tree, and every group holding it too.
    pub visible: bool,
    /// The group it is in, as an index into [`Project::groups`]: `None` at the top level.
    pub group: Option<usize>,
    /// Its own box checked, and those of any groups between it and `group` that weren't kept
    /// (nested too deep): what it takes inside its group, which applies on top.
    pub checked: bool,
    /// Its subset string, as a RustGIS definition query when it reads as one.
    pub definition_query: Option<String>,
    pub style: Style,
    /// An annotation layer's annotations, bottom first, in its coordinates (`crs`, else the
    /// project's).
    pub annotations: Vec<Annotation>,
}

/// Reads a QGIS project. `dir` is the folder the project is in, which its relative paths start
/// from; `images` reads its raster image and SVG markers' images. Notes on what can't be carried over go
/// to `report`.
pub fn read_project(text: &str, dir: &str, images: &mut ReadImage, report: &mut Report) -> Result<Project, String> {
    let doc = parse(text, "a QGIS project")?;
    let root = doc.root_element();
    if !root.has_tag_name("qgis") {
        return Err("not a QGIS project (.qgs): its root element isn't qgis".into());
    }
    symbol::read_images(root, dir, images, report);
    // The main map canvas: its view, and (before QGIS 3) the project's coordinate system.
    let canvas = root.children().find(|c| c.has_tag_name("mapcanvas") && c.attribute("name").is_none_or(|n| n == "theMapCanvas"));
    let from_project = child(root, "projectCrs").and_then(resolve_srs);
    let from_canvas = canvas.and_then(|c| child(c, "destinationsrs")).and_then(resolve_srs);
    let format_failed = |failed: ResolvedSrs| match (failed.authid.as_deref(), failed.error) {
        (Some(a), Some(e)) if !e.starts_with("authid ") => Some(format!("{a}: {e}")),
        (_, e) => e,
    };
    let (primary, mut crs_fallback) = match (from_project, from_canvas) {
        (Some(p), _) if p.crs.is_some() => (Some(p), None),
        (Some(p), Some(mut c)) if c.crs.is_some() => {
            c.error = format_failed(p);
            (Some(c), Some(CrsFallback::Canvas))
        }
        (None, Some(c)) if c.crs.is_some() => (Some(c), None),
        (Some(p), _) => (Some(p), None),
        (None, Some(c)) => (Some(c), None),
        (None, None) => (None, None),
    };
    let project_srs = if primary.as_ref().is_some_and(|s| s.crs.is_some()) {
        primary
    } else {
        let legacy = child(root, "properties")
            .and_then(|p| child(p, "SpatialRefSys"))
            .and_then(|s| child(s, "ProjectCrs"))
            .and_then(|p| p.text())
            .map(str::trim)
            .filter(|t| t.contains(':'))
            .map(resolve_authid_only);
        match (primary, legacy) {
            (Some(failed), Some(mut l)) if l.crs.is_some() => {
                l.error = format_failed(failed);
                crs_fallback = Some(CrsFallback::Legacy);
                Some(l)
            }
            (Some(failed), _) => Some(failed),
            (None, legacy) => legacy,
        }
    };
    let (crs, crs_authid, crs_error, crs_notes) = match project_srs {
        Some(s) => (s.crs, s.authid, s.error, s.notes),
        None => (None, None, None, Vec::new()),
    };
    let mut project = Project {
        title: child(root, "title").and_then(|t| t.text()).map(str::trim).unwrap_or_default().to_string(),
        crs,
        crs_authid,
        crs_error,
        crs_fallback,
        crs_notes,
        extent: canvas.and_then(|c| child(c, "extent")).and_then(extent_of),
        layers: Vec::new(),
        main_annotations: None,
        groups: Vec::new(),
        rotation: 0.0,
        bookmarks: Vec::new(),
        relations: Vec::new(),
        layouts: Vec::new(),
    };
    // The layer tree (QGIS 2's legend before it): the order layers draw in (top first), which
    // are checked, and their groups.
    let mut tree = Tree::read(root);
    project_notes(root, report);
    // The map's rotation: one that doesn't read faces north, noted.
    if let Some(r) = canvas.and_then(|c| child(c, "rotation")).and_then(|r| r.text()).map(str::trim).filter(|r| !r.is_empty()) {
        match r.parse::<f64>().ok().filter(|r| r.is_finite()) {
            Some(r) => project.rotation = r,
            None => {
                let r: String = r.chars().take(40).collect();
                report.approximated("", format!("the map's rotation `{r}`, which doesn't read: facing north"));
            }
        }
    }
    project.bookmarks = structure::bookmarks(root, report);
    project.relations = structure::relations(root, report);
    structure::project_time(root, report);
    let maplayers: Vec<Node> =
        child(root, "projectlayers").map(|p| p.children().filter(|c| c.has_tag_name("maplayer")).collect()).unwrap_or_default();
    if maplayers.len() > MAX_LAYERS {
        // Coded only when a layer left out holds data: a group or annotation layer holds none, nor
        // does a memory layer, which QGIS saves without its features.
        let text = format!("layers past the first {MAX_LAYERS}");
        let holds_data = |ml: &Node| {
            !matches!(ml.attribute("type"), Some("group" | "annotation"))
                && child(*ml, "provider").and_then(|p| p.text()).map(str::trim) != Some("memory")
        };
        if maplayers.iter().skip(MAX_LAYERS).any(holds_data) {
            report.lost("", NoteKind::Skipped, LossCode::DroppedFeature, text);
        } else {
            report.skipped("", text);
        }
    }
    let mut layers: Vec<(Option<usize>, ProjectLayer)> = Vec::new();
    // QGIS group layers (a group drawn as one) whose blending mode RustGIS's groups don't have,
    // and those with a draw effect.
    let (mut blended, mut effects) = (Vec::new(), Vec::new());
    // Groups drawn as one past RustGIS's limits whose opacity, blending or effect is left out.
    let mut unkept = Vec::new();
    for ml in maplayers.into_iter().take(MAX_LAYERS) {
        let id = child(ml, "id").and_then(|n| n.text()).unwrap_or_default().trim().to_string();
        let name = child(ml, "layername").and_then(|n| n.text()).unwrap_or_default().trim().to_string();
        let name = if name.is_empty() { id.clone() } else { name };
        // A group layer is its group's opacity and blending, not a layer of its own.
        if ml.attribute("type") == Some("group")
            && let Some(g) = tree.groups.iter_mut().find(|g| g.layer.as_deref() == Some(id.as_str()))
        {
            // Its notes (a blending mode RustGIS hasn't, say) go under its name.
            let style = read_style_node(ml, &name, report);
            style.not_pictured(&name, report);
            g.group.transparency = style.transparency.filter(|t| *t > 0.0);
            g.group.min_scale = style.min_scale.flatten();
            g.group.max_scale = style.max_scale.flatten();
            if style.blend.is_some_and(|b| b != Blend::Normal) {
                blended.push(g.group.name.clone());
            }
            if child(ml, "paintEffect").is_some_and(has_effect) {
                effects.push(g.group.name.clone());
            }
            continue;
        }
        // A group layer of a group not kept: its layers went in the group holding it, so what it
        // gives them is left out, when it gives them anything.
        // Each id once (removed as it's taken), so a repeated one isn't counted twice; its own
        // notes aren't given, as it draws nothing of its own.
        if ml.attribute("type") == Some("group") && tree.folded_layers.remove(&id) {
            let style = read_style_node(ml, &name, &mut Report::default());
            let blended = child(ml, "blendMode").and_then(|n| n.text()).and_then(|t| t.trim().parse::<i32>().ok()).is_some_and(|m| m != 0);
            let effect = child(ml, "paintEffect").is_some_and(has_effect);
            let ranged = style.min_scale.flatten().is_some() || style.max_scale.flatten().is_some();
            let parts: Vec<&str> = [
                (style.transparency.is_some_and(|t| t > 0.0), "opacity"),
                (blended, "blending"),
                (effect, "draw effect"),
                (ranged, "visibility range"),
            ]
            .into_iter()
            .filter(|(on, _)| *on)
            .map(|(_, part)| part)
            .collect();
            if !parts.is_empty() {
                unkept.push(format!("{name} ({})", parts.join(", ")));
            }
            continue;
        }
        let at = tree.layers.iter().position(|l| l.id == id);
        let place = at.and_then(|i| tree.layers.get(i));
        let (visible, checked, group) = place.map_or((true, true, None), |l| (l.visible, l.checked, l.group));
        let provider = child(ml, "provider").and_then(|n| n.text()).unwrap_or_default().trim().to_string();
        let datasource = child(ml, "datasource").and_then(|n| n.text()).unwrap_or_default().trim().to_string();
        let source = source::read(&provider, &datasource, dir);
        let kind = ml.attribute("type").unwrap_or_default().to_string();
        let vector = kind == "vector";
        let definition_query = definition_query(&source, &name, "subset string", report);
        if definition_query.is_some()
            && let Source::File { path, subset: Some(q), .. } = &source
        {
            note_matching(&name, "its filter (subset string)", &[(q, dialect(path, &provider))], report);
        }
        let style = read_style_node(ml, &name, report);
        let annotations = if kind == "annotation" { annotation::read(ml, dir, &name, report) } else { Vec::new() };
        let (layer_crs, layer_crs_authid, layer_crs_error, layer_crs_notes) = match child(ml, "srs").and_then(resolve_srs) {
            Some(s) => (s.crs, s.authid, s.error, s.notes),
            None => (None, None, None, Vec::new()),
        };
        layers.push((
            at,
            ProjectLayer {
                id,
                name,
                provider,
                source,
                crs: layer_crs,
                crs_authid: layer_crs_authid,
                crs_error: layer_crs_error,
                crs_notes: layer_crs_notes,
                kind,
                vector,
                visible,
                group,
                checked,
                definition_query,
                style,
                annotations,
            },
        ));
    }
    project.main_annotations = child(root, "main-annotation-layer").and_then(|m| main_annotations(m, dir, report));
    // In the layer tree's order; layers it doesn't hold go below.
    layers.sort_by_key(|(at, _)| at.unwrap_or(usize::MAX));
    project.layers = layers.into_iter().map(|(_, l)| l).collect();
    resolve_virtual_layers(&mut project.layers, report);
    // The print layouts, after the layers: their legends list the layers as the import made them.
    project.layouts = layout::read_layouts(
        root,
        dir,
        (&project.title, project.crs.as_deref(), &project.layers, project.main_annotations.as_ref()),
        report,
    );
    group_notes(&tree, &blended, &effects, report);
    if !unkept.is_empty() {
        let names = unkept.iter().take(8).map(String::as_str).collect::<Vec<_>>().join(", ");
        let more = if unkept.len() > 8 { ", …" } else { "" };
        report.skipped(
            "",
            format!("what groups drawn as one past RustGIS's group limits give their layers ({}: {names}{more})", unkept.len()),
        );
    }
    project.groups = tree.groups.into_iter().map(|g| g.group).collect();
    // QGIS measures a heat map radius in map units in the project's system, the map's.
    for l in &mut project.layers {
        l.style.heat_units.clone_from(&project.crs);
    }
    report.images.clear();
    Ok(project)
}

/// A layer's filter as a RustGIS definition query, when it reads as one. `what` says where it
/// came from in the notes ("subset string", or a virtual layer's query).
fn definition_query(source: &Source, name: &str, what: &str, report: &mut Report) -> Option<String> {
    let Source::File { subset: Some(q), .. } = source else { return None };
    match expr::to_sql(q) {
        // A definition query is read with no map scale, so one reading it would take no feature.
        Some(_) if expr::reads_scale(q) => {
            report.skipped(name, format!("its filter ({what}), which reads the map's scale, which a filter has none of"));
            None
        }
        Some(sql) => Some(sql),
        None => {
            report.skipped(name, format!("its filter ({what}), which is too long to read"));
            None
        }
    }
}

/// The dialect of a file's filter: SQLite's for the `spatialite` provider, a GeoPackage or a
/// SQLite database, OGR SQL's for the rest.
fn dialect(path: &str, provider: &str) -> expr::Dialect {
    // An `ogr` SpatiaLite file is told by its extension; one named otherwise reads as OGR SQL's.
    let ext = path.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    if provider == "spatialite" || matches!(ext.as_str(), "gpkg" | "sqlite" | "sqlite3" | "db" | "spatialite") {
        expr::Dialect::Sqlite
    } else {
        expr::Dialect::Ogr
    }
}

/// Notes, once for `layer`, where `filters` (each read under its dialect) match otherwise in
/// RustGIS than in QGIS. `what` names them: "its filter (subset string)", "its rules".
fn note_matching(layer: &str, what: &str, filters: &[(&str, expr::Dialect)], report: &mut Report) {
    if filters.iter().any(|(f, d)| expr::case_differs(f, *d)) {
        report.approximated(layer, format!("{what}, matching text ignoring letter case where QGIS tells case apart"));
    }
    if filters.iter().any(|(f, _)| expr::null_in_not_in(f)) {
        report.approximated(
            layer,
            format!("{what}, whose NOT IN list holds NULL: RustGIS skips the NULL, so it matches the features QGIS takes as unknown"),
        );
    }
}

/// Virtual layers that select every column of one layer, with or without a `WHERE` clause, read
/// as that layer's file with the clause as its filter (with the layer's own filter too, when it
/// is another of the project's layers). A virtual layer on another such one is read once that
/// one is, whatever their order, up to [`MAX_VIRTUAL_CHAIN`] deep. The rest are left as they are,
/// for the import to note.
fn resolve_virtual_layers(layers: &mut [ProjectLayer], report: &mut Report) {
    // The parts (filter, dialect) of each virtual layer read so far, by id, for one on it to carry.
    let mut chained: std::collections::HashMap<String, Vec<(String, expr::Dialect)>> = std::collections::HashMap::new();
    for _ in 0..MAX_VIRTUAL_CHAIN {
        let mut changed = false;
        for i in 0..layers.len() {
            let Some(Source::Virtual { from: Some(from), filter, .. }) = layers.get(i).map(|l| &l.source) else { continue };
            let max = rustgis_data::query::MAX_LEN;
            // The layer it selects from, as it reads (its file, with its own filter), copied
            // without a filter longer than any RustGIS reads (`true`: one was left behind).
            let base = match from {
                source::VirtualFrom::Source(s) => Some(&**s),
                source::VirtualFrom::Layer(id) => layers.iter().find(|l| &l.id == id).map(|l| &l.source),
                source::VirtualFrom::Missing(_) => None,
            };
            let Some(Source::File { path, layer, subset, ignored }) = base else { continue };
            // A project layer on a file of several named without one: as a source naming none.
            if layer.is_none() && source::holds_layers(path) {
                let why = source::no_layer_named(path);
                if let Some(Source::Virtual { from, filter, .. }) = layers.get_mut(i).map(|l| &mut l.source) {
                    *from = Some(source::VirtualFrom::Missing(why));
                    *filter = None;
                }
                changed = true;
                continue;
            }
            let (path, layer, ignored) = (path.clone(), layer.clone(), ignored.clone());
            let (subset, base_too_long) = match subset {
                Some(q) if q.chars().count() > max => (None, true),
                q => (q.clone(), false),
            };
            let filter = filter.clone();
            // The parts of the layer below, when it is a virtual one read before; else its filter.
            let below = match from {
                source::VirtualFrom::Layer(id) => chained.get(id).cloned(),
                _ => None,
            };
            let provider = match from {
                source::VirtualFrom::Layer(id) => layers.iter().find(|l| &l.id == id).map(|l| l.provider.clone()),
                _ => None,
            }
            .unwrap_or_default();
            let base_parts = |a: &String| below.clone().unwrap_or_else(|| vec![(a.clone(), dialect(&path, &provider))]);
            let Some(l) = layers.get_mut(i) else { continue };
            if base_too_long {
                report.skipped(&l.name, "the filter of the layer its virtual layer selects from, which is too long to read");
            }
            // Its own filter likewise; the rest of the filter is kept, noted.
            let filter = match filter {
                Some(f) if f.chars().count() > max => {
                    report.skipped(&l.name, "its filter (from its virtual layer's query), which is too long to read");
                    None
                }
                f => f,
            };
            // What the combined filter holds, each part under its own dialect.
            let mut parts: Vec<(String, expr::Dialect)> = Vec::new();
            let subset = match (subset, filter) {
                (Some(a), Some(b)) if a.chars().count() + b.chars().count() + 11 > max => {
                    report.skipped(&l.name, "its filter (from its virtual layer's query) with that of the layer it selects from, too long to read together: the latter alone kept");
                    parts.extend(base_parts(&a));
                    Some(a)
                }
                (Some(a), Some(b)) => {
                    parts.extend(base_parts(&a));
                    parts.push((b.clone(), expr::Dialect::Sqlite));
                    Some(format!("({a}) AND ({b})"))
                }
                (Some(a), None) => {
                    parts.extend(base_parts(&a));
                    Some(a)
                }
                (None, b) => {
                    parts.extend(b.iter().map(|f| (f.clone(), expr::Dialect::Sqlite)));
                    b
                }
            };
            let resolved = Source::File { path, layer, subset, ignored };
            l.definition_query =
                definition_query(&resolved, &l.name, "from its virtual layer's query and the layer it selects from", report);
            if l.definition_query.is_some() {
                let seen: Vec<(&str, expr::Dialect)> = parts.iter().map(|(q, d)| (q.as_str(), *d)).collect();
                note_matching(&l.name, "its filter (from its virtual layer's query and the layer it selects from)", &seen, report);
            }
            chained.insert(l.id.clone(), parts);
            l.source = resolved;
            changed = true;
        }
        if !changed {
            break;
        }
    }
    // One on a layer the project doesn't have (by its id), or on one that is itself on a missing
    // layer: said as missing, not as unsupported.
    for _ in 0..MAX_VIRTUAL_CHAIN {
        let mut changed = false;
        for i in 0..layers.len() {
            let missing = match layers.get(i).map(|l| &l.source) {
                Some(Source::Virtual { from: Some(source::VirtualFrom::Layer(id)), .. }) => {
                    match layers.iter().find(|l| &l.id == id).map(|l| &l.source) {
                        None => {
                            let shown: String = id.chars().take(100).collect();
                            let more = if id.chars().count() > 100 { "…" } else { "" };
                            Some(format!("the layer with id `{shown}{more}` it selects from isn't in the project"))
                        }
                        // On one itself on a missing layer: the same reason.
                        Some(Source::Virtual { from: Some(source::VirtualFrom::Missing(why)), .. }) => Some(why.clone()),
                        Some(_) => None,
                    }
                }
                _ => None,
            };
            if let (Some(base), Some(Source::Virtual { from, filter, .. })) = (missing, layers.get_mut(i).map(|l| &mut l.source)) {
                *from = Some(source::VirtualFrom::Missing(base));
                *filter = None;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // Still on another layer after that: the virtual layers select from each other in a ring, or
    // go deeper than RustGIS follows (the base at the end of a deep chain is a file's layer by
    // now, unresolved only because the passes ran out).
    // Followed link by link: to a file's layer (the passes ran out) or round to a layer already
    // passed (a ring); at most one link past those followed, a longer chain being too deep
    // whatever its end. One ending elsewhere (a CSV, memory or database layer, a grouping
    // query) keeps its own reason.
    let rings: Vec<bool> = {
        let by_id: std::collections::HashMap<&str, usize> = layers.iter().enumerate().map(|(i, l)| (l.id.as_str(), i)).collect();
        (0..layers.len())
            .map(|i| {
                let mut passed: Vec<&str> = Vec::new();
                let mut at = layers.get(i);
                loop {
                    match at.map(|l| (&l.id, &l.source)) {
                        Some((id, Source::Virtual { from: Some(source::VirtualFrom::Layer(next)), .. })) => {
                            if passed.contains(&id.as_str()) || passed.len() > MAX_VIRTUAL_CHAIN {
                                break true;
                            }
                            passed.push(id);
                            at = by_id.get(next.as_str()).and_then(|&j| layers.get(j));
                        }
                        // (Reached from a virtual layer: the chain's end the passes didn't reach.)
                        Some((_, Source::File { .. })) => break !passed.is_empty(),
                        _ => break false,
                    }
                }
            })
            .collect()
    };
    for (l, ring) in layers.iter_mut().zip(rings) {
        if let (true, Source::Virtual { from, filter, .. }) = (ring, &mut l.source) {
            *from = Some(source::VirtualFrom::Missing(format!(
                "the virtual layers it selects from select from each other, or go deeper than the {MAX_VIRTUAL_CHAIN} RustGIS follows"
            )));
            *filter = None;
        }
    }
}

/// How many virtual layers on virtual layers are followed.
const MAX_VIRTUAL_CHAIN: usize = 8;

/// Reads a QGIS layer style (a `.qml` file's text) for the layer named `layer` (for the notes).
/// `dir` is the folder relative image paths start from (empty: none); `images` reads its raster
/// image markers' images.
pub fn read_style(text: &str, layer: &str, dir: &str, images: &mut ReadImage, report: &mut Report) -> Result<Style, String> {
    let doc = parse(text, "a QGIS layer style")?;
    let root = doc.root_element();
    if !root.has_tag_name("qgis") {
        return Err("not a QGIS layer style (.qml): its root element isn't qgis".into());
    }
    symbol::read_images(root, dir, images, report);
    let style = read_style_node(root, layer, report);
    report.images.clear();
    Ok(style)
}

/// A layer's style from its `<maplayer>` (a project's) or a style file's `<qgis>` root.
fn read_style_node(node: Node, layer: &str, report: &mut Report) -> Style {
    report.picture_notes.clear();
    let mut style = Style::default();
    let number = |tag: &str| child(node, tag).and_then(|n| n.text()).and_then(|t| t.trim().parse::<f32>().ok()).filter(|v| v.is_finite());
    // Its opacity: 0 to 1; QGIS 2's transparency 0 to 100; QGIS 1's opacity 0 to 255.
    let opacity = number("layerOpacity")
        .or_else(|| number("layerTransparency").map(|t| 1.0 - t / 100.0))
        .or_else(|| number("transparencyLevelInt").map(|o| o / 255.0));
    if let Some(o) = opacity {
        style.transparency = Some(((1.0 - o.clamp(0.0, 1.0)) * 100.0).round());
    }
    for (tag, note, to) in [
        ("blendMode", "its blending mode, drawn as Normal", &mut style.blend),
        ("featureBlendMode", "its features' blending mode, drawn as Normal", &mut style.feature_blend),
    ] {
        if let Some(mode) = child(node, tag).and_then(|n| n.text()).and_then(|t| t.trim().parse::<i32>().ok()) {
            *to = Some(blend_of(mode).unwrap_or_else(|| {
                report.approximated(layer, note);
                Blend::Normal
            }));
        }
    }
    if node.attribute("hasScaleBasedVisibilityFlag") == Some("1") {
        // QGIS's minScale is the out-beyond limit (the larger number), maxScale the in-beyond;
        // before QGIS 3 they were maximumScale and minimumScale.
        let scale = |k: &str| node.attribute(k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite() && *v > 0.0);
        let (out, inside) = if node.attribute("minScale").is_some() || node.attribute("maxScale").is_some() {
            (scale("minScale"), scale("maxScale"))
        } else {
            (scale("maximumScale"), scale("minimumScale"))
        };
        style.min_scale = Some(out.map(|s| s * QGIS_SCALE));
        style.max_scale = Some(inside.map(|s| s * QGIS_SCALE));
    }
    layer_notes(node, layer, report);
    style.time = structure::layer_time(node, layer, report);
    if let Some(r) = child(node, "renderer-v2") {
        renderer::read(r, layer, &mut style, report);
    }
    style.diagram = diagram::read(node, layer, style.reference_scale, &mut style.diagram_by, report);
    // A raster's renderer: its opacity, and its colouring as RustGIS's raster style.
    if let Some(r) = child(node, "pipe").and_then(|p| child(p, "rasterrenderer")) {
        if let Some(o) = r.attribute("opacity").and_then(|o| o.trim().parse::<f32>().ok()).filter(|o| o.is_finite() && *o < 1.0) {
            style.transparency = Some(((1.0 - o.clamp(0.0, 1.0)) * 100.0).round());
        }
        style.raster = raster::read(node, layer, report);
    }
    if let Some(l) = child(node, "labeling") {
        // Set up but switched off: carried over, switched off.
        let off = node.attribute("labelsEnabled") == Some("0");
        style.labels = labels::read(l, node.attribute("geometry"), layer, report).map(|mut l| {
            l.enabled &= !off;
            l
        });
    } else if old_labels(node) {
        report.skipped(layer, "its labels, in the format of QGIS 2 and before");
    }
    style.picture_notes = std::mem::take(&mut report.picture_notes);
    style
}

/// Whether a layer has labels switched on in QGIS 2's way (its custom properties) or QGIS 1's
/// (`<label>1</label>`).
fn old_labels(node: Node) -> bool {
    let custom = child(node, "customproperties").is_some_and(|c| {
        c.children()
            .any(|p| p.has_tag_name("property") && p.attribute("key") == Some("labeling/enabled") && p.attribute("value") == Some("true"))
    });
    custom || child(node, "label").and_then(|n| n.text()).is_some_and(|t| t.trim() == "1")
}

/// Notes a layer's settings RustGIS has no place for (a project's `<maplayer>` or a style's root).
fn layer_notes(node: Node, layer: &str, report: &mut Report) {
    if let Some(m) = child(node, "map-layer-style-manager") {
        let current = m.attribute("current").unwrap_or_default();
        let others: Vec<&str> = m
            .children()
            .filter(|s| s.has_tag_name("map-layer-style"))
            .filter_map(|s| s.attribute("name"))
            .filter(|n| *n != current)
            .take(8)
            .collect();
        if !others.is_empty() {
            report.skipped(layer, format!("its other styles ({}): only the current one is carried over", others.join(", ")));
        }
    }
    let count = |list: &str, item: &str| child(node, list).map_or(0, |l| l.children().filter(|c| c.has_tag_name(item)).count());
    if count("vectorjoins", "join") > 0 {
        report.skipped(layer, "its joins to other layers' fields");
    }
    if count("expressionfields", "field") > 0 {
        report.skipped(layer, "its virtual fields (fields computed from an expression)");
    }
    if node.attribute("type") == Some("vector-tile") && child(node, "renderer").is_some() {
        report.approximated(layer, "its vector tile style, drawn in RustGIS's own");
    }
}

/// Notes the project's parts RustGIS has no place for: annotations of QGIS's older kind and map
/// themes (print layouts: [`layout::read_layouts`]).
fn project_notes(root: Node, report: &mut Report) {
    let count = |list: &str, item: &str| child(root, list).map_or(0, |l| l.children().filter(|c| c.has_tag_name(item)).count());
    // QGIS 3's older annotations, kept beside the annotation layers (form, HTML, SVG and text
    // balloons).
    let balloons = child(root, "Annotations").map_or(0, |a| a.children().filter(Node::is_element).count());
    if balloons > 0 {
        report.skipped("", format!("its annotations of QGIS's older kind ({balloons}: text, HTML, SVG and form balloons)"));
    }
    let themes = count("visibility-presets", "visibility-preset");
    if themes > 0 {
        report.skipped("", format!("its map themes ({themes})"));
    }
}

/// Notes what the layer tree's groups carry over only in part: groups past RustGIS's limits,
/// groups showing one layer at a time, group layers' opacity, blending and effects (`blended`,
/// `effects`: the groups whose blending mode, draw effect is left out), and a drawing order of
/// its own.
fn group_notes(tree: &Tree, blended: &[String], effects: &[String], report: &mut Report) {
    if tree.folded > 0 {
        report.approximated(
            "",
            format!(
                "groups past RustGIS's {} levels or {} groups ({}): their layers put in the group holding them",
                crate::MAX_GROUP_DEPTH,
                crate::MAX_GROUPS,
                tree.folded
            ),
        );
    }
    let exclusive: Vec<&str> = tree.groups.iter().filter(|g| g.exclusive).map(|g| g.group.name.as_str()).collect();
    if !exclusive.is_empty() {
        report.approximated("", format!("groups showing one layer at a time ({}), carried over as ordinary groups", listed(&exclusive)));
    }
    let opaque: Vec<&str> = tree.groups.iter().filter(|g| g.group.transparency.is_some()).map(|g| g.group.name.as_str()).collect();
    if !opaque.is_empty() {
        report.approximated(
            "",
            format!(
                "the opacity of groups drawn as one ({}), applied to each of their layers rather than to them drawn together",
                listed(&opaque)
            ),
        );
    }
    if !blended.is_empty() {
        let names: Vec<&str> = blended.iter().map(String::as_str).collect();
        report.approximated("", format!("the blending mode of groups drawn as one ({}), drawn as Normal", listed(&names)));
    }
    if !effects.is_empty() {
        let names: Vec<&str> = effects.iter().map(String::as_str).collect();
        effects::dropped(report, "", format!("the draw effects of groups drawn as one ({})", listed(&names)));
    }
    if tree.custom_order {
        report.approximated("", "its layer order (set apart from the layer tree): drawn in the layer tree's order");
    }
    if tree.legend_order {
        report.approximated("", "its layer order (set apart from the legend), not read: drawn in the legend's order");
    }
    if tree.deep > 0 {
        report.approximated(
            "",
            format!("layers below {TREE_DEPTH} levels of groups ({}): put in the group holding them, with their groups' boxes", tree.deep),
        );
    }
    if tree.cut > 0 {
        report.approximated(
            "",
            format!("the layer tree's entries past the first {TREE_LAYERS} ({}): their layers come in at the top level, shown", tree.cut),
        );
    }
}

/// The project's main annotation layer (`<main-annotation-layer>`), drawn over its layers, as a
/// layer named "Annotations": `None` when it holds no annotation to draw.
fn main_annotations(node: Node, dir: &str, report: &mut Report) -> Option<ProjectLayer> {
    const NAME: &str = "Annotations";
    let annotations = annotation::read(node, dir, NAME, report);
    if annotations.is_empty() {
        return None;
    }
    let (crs, crs_authid, crs_error, crs_notes) = match child(node, "srs").and_then(resolve_srs) {
        Some(s) => (s.crs, s.authid, s.error, s.notes),
        None => (None, None, None, Vec::new()),
    };
    Some(ProjectLayer {
        id: child(node, "id").and_then(|n| n.text()).unwrap_or_default().trim().to_string(),
        name: NAME.to_string(),
        provider: String::new(),
        source: Source::Other { provider: String::new() },
        crs,
        crs_authid,
        crs_error,
        crs_notes,
        kind: "annotation".to_string(),
        vector: false,
        visible: true,
        group: None,
        checked: true,
        definition_query: None,
        style: read_style_node(node, NAME, report),
        annotations,
    })
}

/// Whether `node` (a symbol layer, a renderer) has a draw effect on: a shadow, glow, blur or the
/// like, not only the plain drawing QGIS's effect stack starts with.
pub(crate) fn has_effect(node: Node) -> bool {
    let Some(top) = node.children().find(|c| c.has_tag_name("effect")) else { return false };
    // A stack says whether it is on in its `enabled` attribute; an effect saved on its own, in its
    // `enabled` setting, as each effect in a stack does.
    let on = if top.attribute("type") == Some("effectStack") {
        top.attribute("enabled") == Some("1")
    } else {
        prop(&props(top), "enabled").is_none_or(|on| on == "1")
    };
    if !on {
        return false;
    }
    top.descendants().filter(|e| e.has_tag_name("effect")).any(|e| {
        let kind = e.attribute("type").unwrap_or_default();
        kind != "effectStack" && kind != "drawSource" && prop(&props(e), "enabled").is_none_or(|on| on == "1")
    })
}

/// Whether `node` (a symbol layer, label settings) has a data-defined setting switched on: one
/// taken from a field or an expression.
pub(crate) fn data_defined_on(node: Node) -> bool {
    node.children().filter(|c| c.has_tag_name("data_defined_properties") || c.has_tag_name("dd_properties")).any(|dd| {
        dd.descendants().any(|o| o.has_tag_name("Option") && o.attribute("name") == Some("active") && o.attribute("value") == Some("true"))
    })
}

/// A layer of the layer tree, top first.
struct TreeLayer {
    id: String,
    /// Checked, and every group holding it too.
    visible: bool,
    /// Its own box, and those of the groups between it and `group` that weren't kept.
    checked: bool,
    group: Option<usize>,
}

/// A group of the layer tree.
struct TreeGroup {
    group: ProjectGroup,
    /// The id of its QGIS group layer (`groupLayer`), drawn as one, if it is one.
    layer: Option<String>,
    /// Its layers show one at a time (QGIS's mutually exclusive group).
    exclusive: bool,
}

/// Where in the layer tree a walk is: what applies to the children of a group.
#[derive(Clone, Copy)]
struct Place {
    /// Every group above checked.
    visible: bool,
    /// The boxes of the groups since `kept` that weren't kept.
    checked: bool,
    /// The group its layers go in (an index into [`Tree::groups`]).
    kept: Option<usize>,
    /// The level of a group made here (1 at the top).
    level: usize,
}

/// A project's layer tree (QGIS 2's legend before it): its layers, top first, and its groups.
/// Groups past RustGIS's limits ([`crate::MAX_GROUP_DEPTH`] levels, [`crate::MAX_GROUPS`]
/// groups) aren't kept: their layers go in the group holding them, with their boxes.
#[derive(Default)]
struct Tree {
    layers: Vec<TreeLayer>,
    groups: Vec<TreeGroup>,
    /// The groups not kept.
    folded: usize,
    /// Layers below [`TREE_DEPTH`] levels of groups, read without walking further in.
    deep: usize,
    /// The group layers (by id) of groups drawn as one that weren't kept.
    folded_layers: std::collections::HashSet<String>,
    /// Layer entries past [`TREE_LAYERS`], not read.
    cut: usize,
    /// A drawing order of its own is on (QGIS's Layer Order panel) and differs from the tree's.
    custom_order: bool,
    /// QGIS 2's legend keeps a drawing order of its own (`updateDrawingOrder="false"`).
    legend_order: bool,
}

/// The most levels of groups the layer tree is walked into; the layers further in are read
/// without walking (see [`Tree::flatten`]).
const TREE_DEPTH: usize = 64;
/// The most layer entries read from the layer tree.
const TREE_LAYERS: usize = MAX_LAYERS * 4;

/// Whether a layer tree or legend entry's box is checked.
fn checked_box(n: Node) -> bool {
    n.attribute("checked").is_none_or(|c| c == "Qt::Checked" || c == "Qt::PartiallyChecked")
}

impl Tree {
    fn read(root: Node) -> Tree {
        let mut tree = Tree::default();
        let top = Place { visible: true, checked: true, kept: None, level: 1 };
        if let Some(t) = child(root, "layer-tree-group") {
            tree.walk(t, false, top, 0);
            // The custom order, top first, of the layers in the tree.
            if let Some(c) = child(t, "custom-order").filter(|c| c.attribute("enabled") == Some("1")) {
                let known: std::collections::HashSet<&str> = tree.layers.iter().map(|l| l.id.as_str()).collect();
                let ids: Vec<&str> = c
                    .children()
                    .filter(|i| i.has_tag_name("item"))
                    .take(TREE_LAYERS)
                    .filter_map(|i| i.text())
                    .map(str::trim)
                    .filter(|id| known.contains(id))
                    .collect();
                let listed: std::collections::HashSet<&str> = ids.iter().copied().collect();
                let order: Vec<&str> = tree.layers.iter().map(|l| l.id.as_str()).filter(|id| listed.contains(id)).collect();
                tree.custom_order = ids != order;
            }
        } else if let Some(l) = child(root, "legend") {
            tree.walk(l, true, top, 0);
            // Each legend layer's place in it (`drawingOrder`, -1 when it follows the legend).
            tree.legend_order = l.attribute("updateDrawingOrder") == Some("false")
                && l.descendants()
                    .filter(|n| n.has_tag_name("legendlayer"))
                    .any(|n| n.attribute("drawingOrder").and_then(|o| o.trim().parse::<i64>().ok()).is_some_and(|o| o >= 0));
        }
        tree
    }

    /// Keeps the id of the group layer of a group not kept (`groupLayer`), if it is one.
    fn fold_group_layer(&mut self, group: Node) {
        if let Some(id) = group.attribute("groupLayer").map(str::trim).filter(|l| !l.is_empty()) {
            self.folded_layers.insert(id.to_string());
        }
    }

    /// The tags of a layer and of a group (`legend`: QGIS 2's `<legend>`).
    fn tags(legend: bool) -> (&'static str, &'static str) {
        if legend { ("legendlayer", "legendgroup") } else { ("layer-tree-layer", "layer-tree-group") }
    }

    /// Adds a layer entry's layers (a QGIS 2 legend layer may list several), up to
    /// [`TREE_LAYERS`]; past that they are counted in `cut`.
    fn add(&mut self, c: Node, legend: bool, visible: bool, checked: bool, group: Option<usize>) {
        let ids: Vec<&str> = if legend {
            c.descendants().filter(|f| f.has_tag_name("legendlayerfile")).filter_map(|f| f.attribute("layerid")).collect()
        } else {
            c.attribute("id").into_iter().collect()
        };
        for id in ids {
            if self.layers.len() >= TREE_LAYERS {
                self.cut += 1;
            } else {
                self.layers.push(TreeLayer { id: id.to_string(), visible, checked, group });
            }
        }
    }

    /// Reads a group's children (`legend`: QGIS 2's `<legend>`), walking into the groups in it
    /// [`TREE_DEPTH`] levels deep; further in, [`Tree::flatten`] reads the layers.
    fn walk(&mut self, group: Node, legend: bool, at: Place, depth: usize) {
        if depth > TREE_DEPTH {
            self.flatten(group, legend, at);
            return;
        }
        let on = checked_box;
        let (layer_tag, group_tag) = Tree::tags(legend);
        for c in group.children().filter(Node::is_element) {
            if c.has_tag_name(layer_tag) {
                self.add(c, legend, at.visible && on(c), at.checked && on(c), at.kept);
            } else if c.has_tag_name(group_tag) {
                let visible = at.visible && on(c);
                let inside = if at.level <= crate::MAX_GROUP_DEPTH && self.groups.len() < crate::MAX_GROUPS {
                    let name = c.attribute("name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Group");
                    let expanded = if legend { c.attribute("open") != Some("false") } else { c.attribute("expanded") != Some("0") };
                    self.groups.push(TreeGroup {
                        group: ProjectGroup {
                            name: name.to_string(),
                            checked: on(c),
                            expanded,
                            parent: at.kept,
                            transparency: None,
                            min_scale: None,
                            max_scale: None,
                        },
                        layer: c.attribute("groupLayer").map(str::trim).filter(|l| !l.is_empty()).map(str::to_string),
                        exclusive: c.attribute("mutually-exclusive") == Some("1"),
                    });
                    Place { visible, checked: true, kept: Some(self.groups.len() - 1), level: at.level + 1 }
                } else {
                    self.folded += 1;
                    self.fold_group_layer(c);
                    Place { visible, checked: at.checked && on(c), kept: at.kept, level: at.level + 1 }
                };
                self.walk(c, legend, inside, depth + 1);
            }
        }
    }

    /// Reads the layers in a group too deep to walk into, in order, without recursing: each in
    /// the group holding them all (`at`), with its box and those of the groups between (counted
    /// in `deep`).
    fn flatten(&mut self, group: Node, legend: bool, at: Place) {
        let (layer_tag, group_tag) = Tree::tags(legend);
        // Entries to read, the next on top, each with the boxes of the groups above it.
        let mut stack: Vec<(Node, bool)> = group.children().filter(Node::is_element).rev().map(|c| (c, true)).collect();
        while let Some((c, boxes)) = stack.pop() {
            if c.has_tag_name(layer_tag) {
                let on = boxes && checked_box(c);
                // Only those read: the ones past the budget are counted in `cut`.
                let before = self.layers.len();
                self.add(c, legend, at.visible && on, at.checked && on, at.kept);
                self.deep += self.layers.len() - before;
            } else if c.has_tag_name(group_tag) {
                self.folded += 1;
                self.fold_group_layer(c);
                let inside = boxes && checked_box(c);
                stack.extend(c.children().filter(Node::is_element).rev().map(|n| (n, inside)));
            }
        }
    }
}

/// QGIS's blending modes RustGIS has, by the number QGIS saves a layer's (`<blendMode>`): its
/// own numbering, not Qt's composition modes (measured: QGIS 4.2 saves Multiply as 6). Older
/// QGIS does too: a QGIS 3.10 project saves 6 and a QGIS 2.2 style 10, which in Qt's numbers
/// are modes QGIS doesn't offer (DestinationIn, DestinationAtop), in QGIS's Multiply and Hard
/// Light.
fn blend_of(mode: i32) -> Option<Blend> {
    Some(match mode {
        0 => Blend::Normal,
        1 => Blend::Lighten,
        2 => Blend::Screen,
        4 => Blend::Add,
        5 => Blend::Darken,
        6 => Blend::Multiply,
        8 => Blend::Overlay,
        9 => Blend::SoftLight,
        10 => Blend::HardLight,
        11 => Blend::Difference,
        _ => return None,
    })
}

/// Result of resolving a `<spatialrefsys>` element from its `<authid>`, `<wkt>`, and `<proj4>`.
struct ResolvedSrs {
    crs: Option<String>,
    authid: Option<String>,
    error: Option<String>,
    notes: Vec<rustgis_data::loss::Note>,
}

/// Resolves a bare authority id string (legacy `<properties><SpatialRefSys><ProjectCrs>`).
fn resolve_authid_only(a: &str) -> ResolvedSrs {
    if a.contains(':') && !a.contains('[') && !a.starts_with('+') {
        match rustgis_data::raster::Crs::parse(a) {
            Ok(_) => ResolvedSrs { crs: Some(a.to_string()), authid: Some(a.to_string()), error: None, notes: Vec::new() },
            Err(e) => ResolvedSrs { crs: None, authid: Some(a.to_string()), error: Some(format!("authid '{a}': {e}")), notes: Vec::new() },
        }
    } else {
        ResolvedSrs {
            crs: None,
            authid: Some(a.to_string()),
            error: Some(format!("authid '{a}': not a known authority code")),
            notes: Vec::new(),
        }
    }
}

/// Normalises a PROJ string so `+proj=…` appears first (as [`rustgis_data::raster::Crs::parse`]
/// expects), returning `None` if no `+proj=` token is present.
fn normalize_proj4(p: &str) -> Option<String> {
    let trimmed = p.trim();
    if trimmed.get(..6).is_some_and(|h| h.eq_ignore_ascii_case("+proj=")) {
        return Some(trimmed.to_string());
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let idx = tokens.iter().position(|t| t.get(..6).is_some_and(|h| h.eq_ignore_ascii_case("+proj=")))?;
    let mut ordered = Vec::with_capacity(tokens.len());
    if let Some(&proj) = tokens.get(idx) {
        ordered.push(proj);
    }
    for (i, &t) in tokens.iter().enumerate() {
        if i != idx {
            ordered.push(t);
        }
    }
    Some(ordered.join(" "))
}

/// Resolves a `<spatialrefsys>` element (or an element containing one):
/// 1. `<authid>` when it is a known authority code (`EPSG:…`, `ESRI:…`, `OGC:CRS84`), still noting
///    a vertical system dropped from any accompanying `<wkt>` (`dropped.vertical-crs`);
/// 2. `<wkt>` (preferred) via [`rustgis_data::raster::wkt::read_wkt_noted`], which also says a
///    compound system's vertical part, or one after the text's own, isn't kept. A WKT whose root names an
///    EPSG authority is read as that code, the rule `read_wkt` keeps for every caller (GeoTIFF,
///    `.prj`). QGIS normally gives a modified system a `USER:` authid and no EPSG authority, so the
///    parameters are not checked against the code again here, as they are for an ESRI code;
/// 3. `<proj4>` via [`rustgis_data::raster::Crs::parse`], still noting a vertical system dropped
///    from any accompanying `<wkt>` (`dropped.vertical-crs`).
///
/// Returns `None` when no `<spatialrefsys>` exists or all of `<authid>`, `<wkt>`, `<proj4>` are
/// blank. When definitions exist but none can be used, `crs` is `None` and `error` names each
/// definition kind tried and its parser error.
fn resolve_srs(node: Node) -> Option<ResolvedSrs> {
    use rustgis_data::raster::{Crs, crs::NO_DATUM_SHIFT, wkt};
    let srs = if node.has_tag_name("spatialrefsys") { Some(node) } else { node.descendants().find(|d| d.has_tag_name("spatialrefsys")) }?;
    let text = |tag: &str| child(srs, tag).and_then(|n| n.text()).map(str::trim).filter(|t| !t.is_empty());
    let authid = text("authid");
    let wkt_text = text("wkt");
    let proj4_text = text("proj4");
    if authid.is_none() && wkt_text.is_none() && proj4_text.is_none() {
        return None;
    }
    let mut authid_err = None;
    if let Some(a) = authid {
        if a.contains(':') && !a.contains('[') && !a.starts_with('+') {
            match Crs::parse(a) {
                Ok(_) => {
                    // A compound or trailing vertical system in `<wkt>` isn't kept by the code either (#4859).
                    let notes = wkt_text.and_then(wkt::vertical_note).into_iter().collect();
                    return Some(ResolvedSrs { crs: Some(a.to_string()), authid: Some(a.to_string()), error: None, notes });
                }
                Err(e) => authid_err = Some(format!("authid '{a}': {e}")),
            }
        } else {
            authid_err = Some(format!("authid '{a}': not a known authority code"));
        }
    }
    let mut def_errors: Vec<String> = Vec::new();
    if let Some(w) = wkt_text {
        match wkt::read_wkt_noted(w) {
            Ok((crs, notes)) => match crs.transformer() {
                Ok(_) => {
                    // On another body the body's own notice says the system once; its heights'
                    // vertical system, which isn't kept, is still said (#4859).
                    let notes = if crs.is_planetary() {
                        wkt::typed_crs_note(w, crs).into_iter().chain(wkt::vertical_note(w)).collect()
                    } else {
                        notes
                    };
                    return Some(ResolvedSrs { crs: Some(crs.definition_text()), authid: authid.map(str::to_string), error: None, notes });
                }
                Err(e) => def_errors.push(format!("WKT: {e}")),
            },
            Err(e) => def_errors.push(format!("WKT: {e}")),
        }
    }
    if let Some(p) = proj4_text {
        let parsed = match normalize_proj4(p) {
            Some(norm) => Crs::parse(&norm).and_then(|c| c.transformer().map(|_| c)),
            None => Err("not a +proj= definition".to_string()),
        };
        match parsed {
            Ok(crs) => {
                let notes = crs
                    .lacks_datum_shift()
                    .then(|| rustgis_data::loss::Note::loss(LossCode::ApproximatedDatum, NO_DATUM_SHIFT))
                    .into_iter()
                    .chain(wkt_text.and_then(wkt::vertical_note))
                    .collect();
                return Some(ResolvedSrs { crs: Some(crs.definition_text()), authid: authid.map(str::to_string), error: None, notes });
            }
            Err(e) => def_errors.push(format!("PROJ: {e}")),
        }
    }
    let error = if !def_errors.is_empty() { Some(def_errors.join("; ")) } else { authid_err };
    Some(ResolvedSrs { crs: None, authid: authid.map(str::to_string), error, notes: Vec::new() })
}

/// A coordinate system element's (`<srs>`, `<projectCrs>`, `<Bookmark>`) resolved definition, or
/// its raw identifier/definition text when unresolvable so downstream readers can report it.
fn crs_of(node: Node) -> Option<String> {
    let resolved = resolve_srs(node)?;
    resolved.crs.or(resolved.authid).or_else(|| {
        let srs =
            if node.has_tag_name("spatialrefsys") { Some(node) } else { node.descendants().find(|d| d.has_tag_name("spatialrefsys")) }?;
        let text = |tag: &str| child(srs, tag).and_then(|n| n.text()).map(str::trim).filter(|t| !t.is_empty());
        text("wkt").or_else(|| text("proj4")).map(str::to_string)
    })
}

/// An `<extent>`'s [xmin, ymin, xmax, ymax], when all four are numbers and it isn't empty.
fn extent_of(node: Node) -> Option<[f64; 4]> {
    let v = |tag: &str| child(node, tag).and_then(|n| n.text()).and_then(|t| t.trim().parse::<f64>().ok()).filter(|v| v.is_finite());
    let e = [v("xmin")?, v("ymin")?, v("xmax")?, v("ymax")?];
    (e[0] < e[2] && e[1] < e[3]).then_some(e)
}

/// Parses QGIS's XML with a node limit, through [`rustgis_data::xml::parse`] (which bounds its
/// nesting and its namespaces). QGIS starts its files with `<!DOCTYPE qgis …>`, which
/// declares nothing: the document is read from past it, and one declaring entities (`[…]`) is
/// refused rather than expanded.
fn parse<'a>(text: &'a str, what: &str) -> Result<Document<'a>, String> {
    let opts = ParsingOptions { allow_dtd: false, nodes_limit: MAX_NODES, ..ParsingOptions::default() };
    let doctype = text.find("<!DOCTYPE").filter(|at| text.get(..*at).is_some_and(|before| !before.contains("<q")));
    let Some(at) = doctype else {
        return rustgis_data::xml::parse(text, opts).map_err(|e| format!("not {what}: {e}"));
    };
    let end = text.get(at..).and_then(|t| t.find('>')).map(|e| at + e + 1).ok_or_else(|| format!("not {what}: an unclosed <!DOCTYPE"))?;
    if text.get(at..end).is_some_and(|d| d.contains('[')) {
        return Err(format!("not {what}: it declares entities (a DTD), which aren't read"));
    }
    let rest = text.get(end..).unwrap_or_default();
    rustgis_data::xml::parse(rest, opts).map_err(|e| format!("not {what}: {e}"))
}

/// A QGIS heat map weight as RustGIS's heat map reads it, counting each point as QGIS does (which
/// takes a weight's number as `toDouble` reads it, and 1 where that fails). A field named on its
/// own (bare, not quoted) QGIS reads straight from the row: empty counts 0, as in RustGIS, of
/// whatever type; text that isn't a number counts 1; a field of numbers is kept as it is (bare
/// where its name reads as one, quoted otherwise). Any other expression, a quoted field among
/// them, counts 1 where it gives no number, empty included.
fn qgis_weight(w: &str, ds: &rustgis_data::Dataset) -> String {
    use rustgis_data::FieldType;
    let Some(f) = ds.field_index(w.trim()).and_then(|i| ds.fields.get(i)).filter(|f| !f.name.contains('"')) else {
        return format!("coalesce(to_real({w}), 1)");
    };
    let n = &f.name;
    if !matches!(f.ty, FieldType::Integer | FieldType::Double | FieldType::Boolean) {
        return format!("if(\"{n}\" IS NULL, NULL, coalesce(to_real(\"{n}\"), 1))");
    }
    // Bare as the ribbon's Weight list names it, where it reads as that field.
    let plain =
        n.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if plain && matches!(rustgis_data::query::parse_fields(n, ds), Ok(rustgis_data::query::Expr::Field(_))) {
        n.clone()
    } else {
        format!("\"{n}\"")
    }
}

/// What a Mercator system is called (Web Mercator, by its code, or another Mercator: by a code
/// or by its PROJ definition, a project's CRS without a code), whose map units stretch the ground
/// by about 1 / cos(latitude). `None` for any other system.
fn mercator(crs: rustgis_data::raster::crs::Crs) -> Option<&'static str> {
    use rustgis_data::raster::crs::Crs;
    if crs == Crs::WebMercator {
        return Some("Web Mercator");
    }
    let t = crs.transformer().ok()?;
    t.params().is_some_and(|p| p.method == "merc").then_some("Mercator")
}

/// Ground metres per unit of the Mercator `crs` along the parallel at `lat` (near `lon`): a
/// thousandth of a degree east-west on WGS 84's sphere, off its seam, (as Web Mercator's ground is reckoned) over
/// the units it spans there. `None` outside its latitudes or where it doesn't convert.
fn mercator_ground(crs: rustgis_data::raster::crs::Crs, lon: f64, lat: f64) -> Option<f64> {
    if !(lat.is_finite() && lon.is_finite() && lat.abs() < 85.06) {
        return None;
    }
    let t = crs.transformer().ok()?;
    // Kept off the system's seam, opposite its central meridian, so the step doesn't wrap round.
    let centre = t.params().map_or(0.0, |p| p.lon_0 + p.prime_meridian);
    let lon = centre + ((lon - centre + 180.0).rem_euclid(360.0) - 180.0).clamp(-179.99, 179.99);
    let a = t.from_lonlat(rustgis_geom::Coord::new(lon - 0.0005, lat))?;
    let b = t.from_lonlat(rustgis_geom::Coord::new(lon + 0.0005, lat))?;
    let units = (b.x - a.x).hypot(b.y - a.y);
    let ground = 6_378_137.0 * 0.001_f64.to_radians() * lat.to_radians().cos();
    Some(ground / units).filter(|f| f.is_finite() && *f > 0.0)
}

/// `v` to two decimals, without trailing zeros: `12.5`, `70`.
pub(super) fn two_places(v: f64) -> String {
    // Too large to round to hundredths (they'd overflow): as it is, in exponent form.
    if v.is_finite() && v.abs() >= 1e15 {
        return format!("{v:e}");
    }
    let r = (v * 100.0).round() / 100.0;
    if r.fract() == 0.0 { format!("{r:.0}") } else { format!("{r}") }
}

/// The first child element named `tag`.
fn child<'a, 'i>(node: Node<'a, 'i>, tag: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|c| c.has_tag_name(tag))
}

/// A symbol layer's (or ramp's) settings, by name: QGIS 3.26's `<Option type="Map">` and the
/// `<prop k v>` before it.
pub(crate) fn props(node: Node) -> Vec<(String, String)> {
    let mut props = Vec::new();
    for c in node.children().filter(Node::is_element) {
        if c.has_tag_name("prop")
            && let (Some(k), Some(v)) = (c.attribute("k"), c.attribute("v"))
        {
            props.push((k.to_string(), v.to_string()));
        }
        if c.has_tag_name("Option") {
            for o in c.children().filter(|o| o.has_tag_name("Option")) {
                if let (Some(k), Some(v)) = (o.attribute("name"), o.attribute("value")) {
                    props.push((k.to_string(), v.to_string()));
                }
            }
        }
    }
    props
}

/// The setting `k` of `props`.
fn prop<'a>(props: &'a [(String, String)], k: &str) -> Option<&'a str> {
    props.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str())
}

/// A QGIS colour: `r,g,b[,a]` (newer files add `,rgb:…` after), or `#rrggbb[aa]`.
pub(crate) fn color(s: &str) -> Option<Rgba> {
    let s = s.trim();
    if s.starts_with('#') {
        return Rgba::from_hex(s);
    }
    let v: Vec<u8> = s.split(',').take(4).map(|p| p.trim().parse::<u8>().ok()).collect::<Option<_>>()?;
    match v.as_slice() {
        [r, g, b] => Some(Rgba::rgb(*r, *g, *b)),
        [r, g, b, a] => Some(Rgba::new(*r, *g, *b, *a)),
        _ => None,
    }
}

/// A size in QGIS's `unit` as RustGIS points (1/96 inch, a screen pixel at 1×). Map units have
/// no fixed size on screen: they are taken at the layer's reference scale when it has one
/// (`reference`, RustGIS's), else as metres at 1:25,000, and noted.
fn points(v: f64, unit: Option<&str>, reference: Option<f64>, layer: &str, report: &mut Report) -> f32 {
    let pt = in_points(v, unit, reference, layer, report);
    if pt.is_finite() { pt.clamp(0.0, 1000.0) as f32 } else { 0.0 }
}

/// [`points`] for a distance that may be negative, such as an offset to the left.
fn signed_points(v: f64, unit: Option<&str>, reference: Option<f64>, layer: &str, report: &mut Report) -> f32 {
    let pt = in_points(v, unit, reference, layer, report);
    if pt.is_finite() { pt.clamp(-1000.0, 1000.0) as f32 } else { 0.0 }
}

fn in_points(v: f64, unit: Option<&str>, reference: Option<f64>, layer: &str, report: &mut Report) -> f64 {
    match unit.unwrap_or("MM") {
        "MM" => v * 96.0 / 25.4,
        "Point" => v * 96.0 / 72.0,
        "Pixel" => v,
        "Inch" => v * 96.0,
        "MapUnit" | "RenderMetersInMapUnits" => {
            report.approximated(layer, "sizes in map units, taken at a fixed scale");
            v / reference.unwrap_or(25_000.0) * 96.0 / 0.0254
        }
        other => {
            report.approximated(layer, format!("sizes in {other}, taken as millimetres"));
            v * 96.0 / 25.4
        }
    }
}
