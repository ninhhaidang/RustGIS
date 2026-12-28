//! What a legend writes for a class (#5196): a code in its patch, a title in place of its label,
//! and a text under either.

use super::*;
use rustgis_map::layout::ClassDetail;

/// What a legend gives a class's row of its own: a patch (#3735), and its code, title and text.
#[derive(Clone, Copy, Default)]
pub(in crate::layout) struct Own<'a> {
    pub(in crate::layout) patch: Option<LegendPatch>,
    pub(in crate::layout) detail: Option<&'a ClassDetail>,
    /// Whether this class also has a `classLabels` text left out because its title took its place.
    pub(in crate::layout) eclipsed_label: bool,
}

impl Own<'_> {
    /// Whether its label is a title, bold unless the legend's labels say otherwise.
    pub(super) fn titled(&self) -> bool {
        self.detail.is_some_and(|d| !d.title.is_empty())
    }
}

/// What of a class's details wasn't drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Unwritten {
    /// The end of its text, past the lines a text draws.
    Text,
    /// Its code: a line or point row, which has no box to write it in.
    NoBox,
    /// Its code: no room for it in its patch at a size that reads.
    Cramped,
    /// All of it: a size drawn nested with others.
    Nested,
    /// Its `classLabels` text, left out because it also has a title.
    Label,
}

/// How many classes of a legend had each [`Unwritten`], said once for the legend.
#[derive(Default)]
pub(in crate::layout) struct Undrawn([usize; 5]);

impl Undrawn {
    pub(super) fn count(&mut self, how: impl IntoIterator<Item = Unwritten>) {
        for how in how {
            self.0[how as usize] += 1;
        }
    }

    pub(super) fn say(self) {
        if self.0.iter().any(|n| *n > 0) {
            crate::approximations::legend_details_left_out(self.0);
        }
    }
}

/// The middle of the patch `area`, and the width and height its code may take there: within the
/// corners of a circle, or of another shape short of its edge, and inside an outline `edge` pixels wide.
fn code_room(area: Rect, shape: rustgis_map::layout::LegendPatchShape, edge: f32) -> ((f32, f32), (f32, f32)) {
    let part = match shape {
        rustgis_map::layout::LegendPatchShape::Circle => std::f32::consts::FRAC_1_SQRT_2,
        _ => 0.9,
    };
    let room = |across: f32| match shape {
        rustgis_map::layout::LegendPatchShape::Circle => ((across - edge) * part).max(0.0),
        _ => (across * part).min(across - edge).max(0.0),
    };
    (((area.left() + area.right()) / 2.0, (area.top() + area.bottom()) / 2.0), (room(area.width()), room(area.height())))
}

/// How tall the text under a class's title is, against the legend's labels.
pub(super) const TEXT_PART: f32 = 0.9;

/// The smallest a code is written, against the legend's labels: past it, it is left out and said.
const LEAST_CODE: f32 = 0.5;

/// The pixels a code is measured at, whatever it is drawn at: a measure is in whole pixels, and a
/// code drawn at one resolution is drawn at another.
const CODE_MEASURED_PX: f32 = 200.0;

/// Where a class's `code` is written in its patch `area`, outlined `edge` pixels wide, and how
/// tall: `x`, its middle and its pixels, `px` at most. Its ink is in the patch's middle. The codes
/// of a legend are as tall, whatever their letters, except one narrowed to its patch. `None` when
/// it would be smaller than [`LEAST_CODE`].
pub(super) fn code_at(
    code: &str,
    (area, shape, edge): (Rect, rustgis_map::layout::LegendPatchShape, f32),
    px: f32,
    face: text::Face,
) -> Option<(f32, f32, f32)> {
    let ((mx, my), (wide, high)) = code_room(area, shape, edge);
    let extent = |s: &str| text::styled_bounds(s, CODE_MEASURED_PX, face, 0.0);
    let ink = extent(code)?;
    // A capital and a descender, or a taller letter of its own.
    let tall = extent("Hg").map_or(0.0, |b| b.height()).max(ink.height());
    // Pixels drawn for each measured one.
    let k = (px / CODE_MEASURED_PX).min(wide / ink.width()).min(high / tall);
    let drawn = k * CODE_MEASURED_PX;
    let at = (mx - k * (ink.left() + ink.right()) / 2.0, my - k * (ink.top() + ink.bottom()) / 2.0);
    (drawn >= px * LEAST_CODE).then_some((at.0, at.1, drawn))
}

/// The colour a class's code is written over: its box's fill at the layer's `opacity`, over the
/// `paper`; of stacked fills (hatches, gradients, pictures), the mean of what they draw.
pub(super) fn under_code(
    l: &rustgis_map::Layer,
    (s, fills): (&rustgis_map::Symbol, &[rustgis_map::fills::FillLayer]),
    (cell_w, cell_h): (f32, f32),
    (ppp, across, k, edge): (f32, swatch::PatchSize, f32, f32),
    (opacity, paper): (f32, Rgba),
) -> Rgba {
    let over = |c: Rgba| paper.lerp(c.with_alpha(255), f64::from(c.a()) / 255.0 * f64::from(opacity.clamp(0.0, 1.0)));
    if fills.is_empty() {
        return over(s.fill);
    }
    let cell = (0.0, 0.0, cell_w, cell_h);
    let (Some(area), Some(mut c)) =
        (swatch::swatch_box(cell, across), Canvas::try_new(cell_w.ceil().max(1.0) as u32, cell_h.ceil().max(1.0) as u32))
    else {
        return over(s.fill);
    };
    swatch::stacked_swatch(&mut c, cell, l, (s, &[], fills), (ppp, across), k);
    let ((mx, my), (wide, high)) = code_room(area, across.shape, edge);
    let within = |v: usize, mid: f32, half: f32| (v as f32 + 0.5 - mid).abs() <= half.max(0.5);
    let columns = c.width() as usize;
    let (mut sum, mut n) = ([0.0f64; 4], 0.0f64);
    for (i, p) in c.pixmap().pixels().iter().enumerate() {
        if within(i % columns, mx, wide / 2.0) && within(i / columns, my, high / 2.0) {
            for (sum, v) in sum.iter_mut().zip([p.red(), p.green(), p.blue(), p.alpha()]) {
                *sum += f64::from(v);
            }
            n += 1.0;
        }
    }
    if n == 0.0 || sum[3] == 0.0 {
        return paper;
    }
    // Premultiplied, so each channel's mean is over the alpha's.
    let [r, g, b, a] = sum;
    let of = |v: f64| (v / a * 255.0).round().clamp(0.0, 255.0) as u8;
    over(Rgba::new(of(r), of(g), of(b), (a / n).round() as u8))
}
