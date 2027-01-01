//! A drawing kept as what was drawn, for writers that keep vectors ([`crate::pdf`]): filled and
//! stroked paths, runs of glyphs, pictures and groups, bottom first, in the drawing's pixels
//! (y down, from its top left). A group composites its items as one layer: with an opacity, a
//! blend mode and a clip, as the renderer composites a layer drawn offscreen.

use std::sync::Arc;

use ab_glyph::{Font, FontRef, GlyphId};
use rustgis_map::effects::Blend;
use tiny_skia::Pixmap;
use tiny_skia::{Color, FillRule, LineCap, LineJoin, Path, PixmapRef, Transform};

/// The most items one drawing keeps, groups' items included: a writer's content grows with it.
pub const MAX_ITEMS: usize = 20_000_000;

/// The most a drawing's content may come to ([`Drawing::cost`]), in bytes: past it, what is drawn
/// is refused and the drawing says so ([`Drawing::overflowed`]), for its caller to draw it another
/// way (as a picture) and say so.
pub const MAX_COST: usize = if cfg!(target_arch = "wasm32") { 64 << 20 } else { 256 << 20 };

#[cfg(any(test, feature = "testing"))]
thread_local! {
    /// A smaller [`MAX_COST`] for a test to reach.
    pub(crate) static TEST_MAX_COST: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// [`MAX_COST`] (in tests, any smaller limit set for them).
pub(crate) fn max_cost() -> usize {
    #[cfg(any(test, feature = "testing"))]
    if let Some(limit) = TEST_MAX_COST.with(std::cell::Cell::get) {
        return limit;
    }
    MAX_COST
}

/// A drawing `width` × `height` pixels; see the module.
pub struct Drawing {
    pub width: f32,
    pub height: f32,
    /// The root's items; `open` holds the groups begun and not yet ended, innermost last.
    items: Vec<Item>,
    open: Vec<Group>,
    count: usize,
    cost: usize,
    /// Something drawn was refused: the drawing passed [`MAX_ITEMS`] or [`MAX_COST`].
    overflowed: bool,
    /// The glyphs (by face and id) whose outlines are counted in `cost`, and what each counted.
    outlines: std::collections::HashMap<(usize, u16), usize>,
    /// The shared pixels counted in `cost`, by their address (held, so it isn't reused while
    /// they are keys): a writer keeps them once, however many places they are drawn in.
    shared: std::collections::HashMap<usize, Arc<Pixels>>,
    /// It holds features that blend with each other ([`Drawing::begin_feature`]).
    isolated: bool,
}

/// One thing drawn.
pub enum Item {
    Fill { path: Path, brush: Brush, rule: FillRule, transform: Transform },
    Stroke { path: Path, color: Color, stroke: Stroke, transform: Transform },
    Glyphs(GlyphRun),
    Image(Image),
    Group(Group),
}

/// What a path is filled with. Gradients pad past their ends.
#[derive(Clone, Debug, PartialEq)]
pub enum Brush {
    Solid(Color),
    /// Colour stops (offsets 0..=1, ascending) along the line from `start` to `end`.
    Linear {
        start: (f32, f32),
        end: (f32, f32),
        stops: Vec<(f32, Color)>,
        transform: Transform,
    },
    /// Colour stops from the circle (`start`, `r0`) to the circle (`end`, `r1`).
    Radial {
        start: (f32, f32),
        r0: f32,
        end: (f32, f32),
        r1: f32,
        stops: Vec<(f32, Color)>,
        transform: Transform,
    },
}

/// A stroke's style, as `tiny_skia::Stroke` has it (solid: a dashed line is kept as its dashes).
#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub width: f32,
    pub cap: LineCap,
    pub join: LineJoin,
    pub miter_limit: f32,
}

impl Default for Stroke {
    /// One pixel wide, butt-capped, mitred: tiny-skia's default.
    fn default() -> Stroke {
        Stroke { width: 1.0, cap: LineCap::Butt, join: LineJoin::Miter, miter_limit: 4.0 }
    }
}

/// Glyphs of one face along a baseline: `transform` takes the run's space (the baseline along
/// y = 0, x from the run's origin, y down) to the drawing.
pub struct GlyphRun {
    pub font: &'static FontRef<'static>,
    /// The em, in the run's pixels.
    pub size: f32,
    pub color: Color,
    pub transform: Transform,
    pub glyphs: Vec<Glyph>,
    /// A halo's copy of the text, drawn under it (#1815): its glyphs filled and stroked this wide
    /// (in the run's pixels), rounded, in `color`. `None` for the text itself.
    pub halo: Option<f32>,
    /// A second visual strike of the same text, excluded from accessible/searchable text.
    pub decorative: bool,
    /// A line along its glyphs' edges (#3459), over their fill; `None` for text filled only.
    pub outline: Option<GlyphOutline>,
    /// Lines inside its glyphs instead of their fill (#3459); `None` for text filled so.
    pub hatch: Option<GlyphHatch>,
}

/// Parallel lines inside a run's glyphs (#3459), in the run's colour, instead of their fill: at
/// `angle` (radians from the baseline, counter-clockwise), `spacing` apart and `width` wide (in
/// the run's pixels). They lie level however the glyphs lean: `slant` is the shear a synthetic
/// italic gives the run (its transform's own, before anything placed it).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphHatch {
    pub angle: f32,
    pub spacing: f32,
    pub width: f32,
    pub slant: f32,
}

/// The most lines a hatch makes in one run (#3459): past it, the letters are filled.
const HATCH_LINES_MAX: f32 = 50_000.0;
/// What a hatch line costs a drawing: a move and a line, each two numbers, as a document writes them.
const HATCH_LINE_COST: usize = 40;

impl GlyphHatch {
    /// The width to stroke [`GlyphRun::hatch_lines`] with, in the run's space, so the lines are
    /// `width` wide across once the run's slant leans them. A line along `(cos, -sin)` where the
    /// glyphs are drawn runs along `(cos + slant·sin, -sin)` in the run's space, and the lean (of
    /// determinant 1) widens a band across it by that vector's length.
    pub(crate) fn stroke_width(&self) -> f32 {
        let (sin, cos) = self.angle.sin_cos();
        let len = (cos + self.slant * sin).hypot(sin);
        if len.is_finite() && len > 0.0 { self.width / len } else { self.width }
    }
}

/// The line along a run's glyph edges (#3459): `width` wide (in the run's pixels), centred on the
/// edge, round-joined, in `color`. Without `fill` the glyphs are not filled, only outlined.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphOutline {
    pub color: Color,
    pub width: f32,
    pub fill: bool,
}

impl GlyphRun {
    /// The outline drawn: one of a width that is a positive number, on a run that isn't a halo's
    /// copy. One that isn't leaves the run as filled text, as a halo of no width draws nothing.
    pub(crate) fn drawn_outline(&self) -> Option<GlyphOutline> {
        self.outline.filter(|o| self.halo.is_none() && o.width.is_finite() && o.width > 0.0)
    }

    /// Whether its glyphs are filled: unless they are hatched, or the outline drawn says not.
    pub(crate) fn filled(&self) -> bool {
        self.drawn_hatch().is_none() && self.drawn_outline().is_none_or(|o| o.fill)
    }

    /// The hatch drawn: one of a spacing and width that are positive numbers, on a run that isn't
    /// a halo's copy. One that isn't leaves the run filled.
    pub(crate) fn drawn_hatch(&self) -> Option<GlyphHatch> {
        self.hatch.filter(|h| {
            self.halo.is_none()
                && [h.angle, h.slant].iter().all(|v| v.is_finite())
                && [h.spacing, h.width].iter().all(|v| v.is_finite() && *v > 0.0)
        })
    }

    /// The lines of `h` across the glyph outlines `path` (in the run's space, as
    /// [`GlyphRun::outline`] gives it), one through the run's origin and the rest `spacing` apart,
    /// each reaching past the glyphs' bounds; `None` when there are none, or more than 50 000 (the
    /// glyphs' extent across the lines over their spacing: a long line of the largest letters at
    /// the closest spacing), which their callers then fill.
    /// Over the cap, one notice says hatched text was drawn filled.
    pub(crate) fn hatch_lines(path: &Path, h: GlyphHatch) -> Option<Path> {
        let (lean, along, across, (first, last), (t0, t1)) = Self::hatch_span(path, h)?;
        if last - first > HATCH_LINES_MAX {
            // Filled by its callers instead: said, so a strict run and the tools see it.
            crate::approximations::note_loss(
                "\0text hatch filled".to_string(),
                rustgis_data::loss::LossCode::ApproximatedTextHatch,
                "Hatched text drawn filled, as a line of it would take more than 50 000 lines at its hatch's spacing".to_string(),
            );
            return None;
        }
        let (t0, t1) = (t0 - h.width, t1 + h.width);
        let mut pb = tiny_skia::PathBuilder::new();
        // Counted, not stepped: far from the origin a float wouldn't move by one.
        for i in 0..=(last - first) as u32 {
            let c = (first + i as f32) * h.spacing;
            pb.move_to(across.0 * c + along.0 * t0, across.1 * c + along.1 * t0);
            pb.line_to(across.0 * c + along.0 * t1, across.1 * c + along.1 * t1);
        }
        pb.finish()?.transform(lean.invert()?)
    }

    /// How many lines [`GlyphRun::hatch_lines`] makes for `h` across `path`: `None` past the cap
    /// (drawn filled) or where none can be made. Said nothing: a drawing's budget counts them.
    pub(crate) fn hatch_count(path: &Path, h: GlyphHatch) -> Option<usize> {
        let (.., (first, last), _) = Self::hatch_span(path, h)?;
        (last - first <= HATCH_LINES_MAX).then_some((last - first) as usize + 1)
    }

    /// Where the lines of `h` across `path` lie: the lean they are laid out level in, the unit
    /// vectors along and across them, the first and last line's index (a float, finite) and how
    /// far they reach along, past the glyphs' bounds.
    #[expect(clippy::type_complexity, reason = "the parts of one layout, used together by two callers")]
    fn hatch_span(path: &Path, h: GlyphHatch) -> Option<(Transform, (f32, f32), (f32, f32), (f32, f32), (f32, f32))> {
        // Laid out level in the leant space, where the glyphs are drawn, and leant back.
        let lean = Transform::from_row(1.0, 0.0, h.slant, 1.0, 0.0, 0.0);
        let b = path.clone().transform(lean)?.bounds();
        let (sin, cos) = h.angle.sin_cos();
        // Along a line, and across the lines, y down: a positive angle turns counter-clockwise.
        let (along, across) = ((cos, -sin), (sin, cos));
        let corners = [(b.left(), b.top()), (b.right(), b.top()), (b.left(), b.bottom()), (b.right(), b.bottom())];
        let span = |(dx, dy): (f32, f32)| {
            corners.iter().map(|(x, y)| x * dx + y * dy).fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)))
        };
        let ((a0, a1), (t0, t1)) = (span(across), span(along));
        let (first, last) = ((a0 / h.spacing).floor(), (a1 / h.spacing).ceil());
        if !(first.is_finite() && last.is_finite()) {
            return None;
        }
        Some((lean, along, across, (first, last), (t0, t1)))
    }

    /// The run's glyph outlines as one path, in the run's space (before `transform`); `None`
    /// for a run with no outline (spaces).
    pub(crate) fn outline(&self) -> Option<Path> {
        let upm = self.font.units_per_em().filter(|u| u.is_finite() && *u > 0.0).unwrap_or(1000.0);
        let k = self.size / upm;
        let mut pb = tiny_skia::PathBuilder::new();
        for g in &self.glyphs {
            let Some(o) = self.font.outline(g.id) else { continue };
            let at = |p: ab_glyph::Point| (g.x + p.x * k, -p.y * k);
            let mut last = None;
            for c in &o.curves {
                let (a, e) = match c {
                    ab_glyph::OutlineCurve::Line(a, b)
                    | ab_glyph::OutlineCurve::Quad(a, _, b)
                    | ab_glyph::OutlineCurve::Cubic(a, _, _, b) => (*a, *b),
                };
                if last != Some(a) {
                    if last.is_some() {
                        pb.close();
                    }
                    let (x, y) = at(a);
                    pb.move_to(x, y);
                }
                match c {
                    ab_glyph::OutlineCurve::Line(_, b) => {
                        let (x, y) = at(*b);
                        pb.line_to(x, y);
                    }
                    ab_glyph::OutlineCurve::Quad(_, q, b) => {
                        let ((qx, qy), (x, y)) = (at(*q), at(*b));
                        pb.quad_to(qx, qy, x, y);
                    }
                    ab_glyph::OutlineCurve::Cubic(_, q1, q2, b) => {
                        let ((ax, ay), (bx, by), (x, y)) = (at(*q1), at(*q2), at(*b));
                        pb.cubic_to(ax, ay, bx, by, x, y);
                    }
                }
                last = Some(e);
            }
            if last.is_some() {
                pb.close();
            }
        }
        pb.finish()
    }

    /// The stroke a halo run's glyphs are drawn with: `width` wide, rounded.
    pub(crate) fn halo_stroke(width: f32) -> Stroke {
        Stroke { width, cap: LineCap::Round, join: LineJoin::Round, ..Stroke::default() }
    }
}

/// A glyph at its pen position along the run, and the character it stands for (what copying
/// the text gives).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glyph {
    pub id: GlyphId,
    pub x: f32,
    pub ch: char,
}

/// A picture placed: its [`Pixels`], which `transform` takes from their pixel space (0..width,
/// 0..height, y down) to the drawing.
pub struct Image {
    pub pixels: Arc<Pixels>,
    pub transform: Transform,
    pub opacity: f32,
    /// Smoothed when scaled up (pictures and rasters drawn smooth), rather than blocky.
    pub smooth: bool,
    /// Its pixels are drawn in many places (a picture marker at each point, see
    /// [`Drawing::shared_image`]): a writer keeps them once and places them at each.
    pub shared: bool,
}

/// A picture's pixels, kept compressed: zlib RGB and, where any isn't opaque, zlib alpha. Pictures
/// placed from the same `Arc` are one picture to a writer (see [`Image::shared`]).
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub(crate) rgb_z: Vec<u8>,
    pub(crate) alpha_z: Option<Vec<u8>>,
}

/// Items composited together: see the module. `transform` takes the items' space to the
/// drawing's; the clip is in the drawing's.
pub struct Group {
    pub items: Vec<Item>,
    pub opacity: f32,
    pub blend: Blend,
    pub clip: Option<Clip>,
    pub transform: Transform,
    /// The layer its items make, named: a layout element, a map layer or its labels, which a PDF
    /// writes as an optional content group so a vector editor opens it as a layer (#1815).
    pub layer: Option<String>,
    /// Which layer it is, where its name doesn't say (a map layer's id): groups with the same
    /// name and id are runs of one layer (a map layer's labels, drawn among others'). Without
    /// one, each group is a layer of its own, however named.
    pub layer_id: Option<u64>,
    /// Its items blend with each other (a layer's features, #2521), so they are composited on
    /// their own even at full opacity and Normal blend, or they would blend with what is beneath.
    pub isolated: bool,
}

/// A clip path: what is outside it isn't drawn.
#[derive(Clone, Debug)]
pub struct Clip {
    pub path: Path,
    pub rule: FillRule,
    pub transform: Transform,
}

impl Drawing {
    /// An empty drawing `width` × `height` pixels (a size that isn't positive is one pixel).
    pub fn new(width: f32, height: f32) -> Drawing {
        let size = |v: f32| if v.is_finite() && v > 0.0 { v } else { 1.0 };
        Drawing {
            width: size(width),
            height: size(height),
            items: Vec::new(),
            open: Vec::new(),
            count: 0,
            cost: 0,
            overflowed: false,
            outlines: Default::default(),
            shared: Default::default(),
            isolated: false,
        }
    }

    /// Roughly how many bytes a writer gives it: what callers budget a document by.
    pub fn cost(&self) -> usize {
        self.cost
    }

    /// Whether nothing is drawn yet.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Whether something drawn was refused, the drawing having passed [`MAX_ITEMS`] or
    /// [`MAX_COST`]: it is then incomplete.
    pub fn overflowed(&self) -> bool {
        self.overflowed
    }

    /// Fills `path`, moved by `transform`, with `brush`; nothing for a transform or brush that
    /// isn't finite.
    pub fn fill(&mut self, path: Path, brush: Brush, rule: FillRule, transform: Transform) {
        if transform.is_finite() && brush.is_valid() {
            self.cost += path_cost(&path) + if matches!(brush, Brush::Solid(_)) { 0 } else { 400 };
            self.push(Item::Fill { path, brush, rule, transform });
        }
    }

    /// Strokes `path`, moved by `transform`, in `color`; nothing for a width that isn't finite.
    pub fn stroke(&mut self, path: Path, color: Color, stroke: Stroke, transform: Transform) {
        if transform.is_finite() && stroke.width.is_finite() && stroke.width >= 0.0 {
            self.cost += path_cost(&path) + 8;
            self.push(Item::Stroke { path, color, stroke, transform });
        }
    }

    /// Sets a run of glyphs; nothing for an empty run or a size or transform that isn't finite.
    pub fn glyphs(&mut self, run: GlyphRun) {
        if !run.glyphs.is_empty() && run.size.is_finite() && run.size > 0.0 && run.transform.is_finite() {
            self.cost += 60 + run.glyphs.len() * 8;
            // Each glyph's outline, written once in the document's fonts, counts the first time.
            // A run a writer may draw as its glyphs' outlines, a path written at each run (#4371),
            // counts them again: a halo (a PDF's face set in outlines fills and strokes them) and
            // a drawn outline (stroked over filled letters in any face, or alone in outlines).
            // A hatch (#3459) writes its lines at each run, and in outlines its glyphs' outlines as
            // the clip: counted so a drawing too large for a document falls back to a picture.
            let hatch = run.drawn_hatch().and_then(|h| run.outline().and_then(|p| GlyphRun::hatch_count(&p, h)));
            if let Some(n) = hatch {
                self.cost = self.cost.saturating_add(n.saturating_mul(HATCH_LINE_COST));
            }
            let as_path = run.halo.is_some_and(|w| w.is_finite() && w > 0.0) || run.drawn_outline().is_some() || hatch.is_some();
            let face = std::ptr::from_ref(run.font) as usize;
            let mut path = 0usize;
            for g in &run.glyphs {
                let c = match self.outlines.entry((face, g.id.0)) {
                    std::collections::hash_map::Entry::Occupied(e) => *e.get(),
                    std::collections::hash_map::Entry::Vacant(e) => {
                        let c = 64 + run.font.outline(g.id).map_or(0, |o| o.curves.len() * 40);
                        e.insert(c);
                        self.cost += c;
                        c
                    }
                };
                path = path.saturating_add(c);
            }
            if as_path {
                self.cost = self.cost.saturating_add(path);
            }
            self.push(Item::Glyphs(run));
        }
    }

    /// Places `image` with `transform` (see [`Image`]); a picture with nothing in it is left out.
    pub fn image(&mut self, image: PixmapRef, transform: Transform, opacity: f32, smooth: bool) {
        if !transform.is_finite() || opacity.is_nan() || opacity <= 0.0 {
            return;
        }
        if let Some(pixels) = Pixels::new(image) {
            self.image_compressed(pixels, transform, opacity, smooth);
        }
    }

    /// [`Drawing::image`] of a picture compressed already.
    pub(crate) fn image_compressed(&mut self, pixels: Pixels, transform: Transform, opacity: f32, smooth: bool) {
        if !transform.is_finite() || opacity.is_nan() || opacity <= 0.0 {
            return;
        }
        self.cost += pixels.cost() + 300;
        self.push(Item::Image(Image { pixels: Arc::new(pixels), transform, opacity: opacity.min(1.0), smooth, shared: false }));
    }

    /// Places `pixels`, drawn in many places (a picture marker at each point), with `transform`
    /// (see [`Image`]): counted once in the drawing's cost, as a writer keeps them once.
    pub fn shared_image(&mut self, pixels: &Arc<Pixels>, transform: Transform, opacity: f32, smooth: bool) {
        if !transform.is_finite() || opacity.is_nan() || opacity <= 0.0 {
            return;
        }
        // Refused as `push` refuses, before the pixels are kept: a drawing past its budget doesn't
        // hold on to pixels it never places.
        let key = Arc::as_ptr(pixels) as usize;
        let added = if self.shared.contains_key(&key) { 300 } else { pixels.cost() + 300 };
        if self.count >= MAX_ITEMS || self.cost.saturating_add(added) > max_cost() {
            self.overflowed = true;
            return;
        }
        self.shared.entry(key).or_insert_with(|| Arc::clone(pixels));
        self.cost += added;
        let image = Image { pixels: Arc::clone(pixels), transform, opacity: opacity.min(1.0), smooth, shared: true };
        self.push(Item::Image(image));
    }

    /// Starts a group: what is drawn until [`Drawing::end_group`] is composited as one.
    pub fn begin_group(&mut self, opacity: f32, blend: Blend, clip: Option<Clip>) {
        let opacity = if opacity.is_finite() { opacity.clamp(0.0, 1.0) } else { 1.0 };
        let clip = clip.filter(|c| c.transform.is_finite());
        self.cost += clip.as_ref().map_or(0, |c| path_cost(&c.path)) + 120;
        let transform = Transform::identity();
        self.open.push(Group { items: Vec::new(), opacity, blend, clip, transform, layer: None, layer_id: None, isolated: false });
    }

    /// Starts a feature that blends with those before it by `blend`, until [`Drawing::end_group`]:
    /// this drawing, placed on another, is then a group of its own ([`Group::isolated`]).
    pub(crate) fn begin_feature(&mut self, blend: Blend) {
        self.isolated = true;
        self.begin_group(1.0, blend, None);
    }

    /// Starts a layer named `name` (and identified by `id`, see [`Group::layer_id`]): what is drawn
    /// until [`Drawing::end_group`] is one, drawn as it would be without it (see [`Group::layer`]).
    pub fn begin_layer(&mut self, name: &str, id: Option<u64>) {
        self.cost += 120 + name.len();
        let layer = Some(name.chars().filter(|c| !c.is_control()).take(200).collect());
        let (opacity, blend, transform) = (1.0, Blend::Normal, Transform::identity());
        self.open.push(Group { items: Vec::new(), opacity, blend, clip: None, transform, layer, layer_id: id, isolated: false });
    }

    /// Places `child` as a group: its items moved by `transform` (from its space to this
    /// drawing's), composited with `opacity` and `blend`, inside `clip` (in this drawing's
    /// space). Nothing for an empty drawing or a transform that isn't finite.
    pub fn place(&mut self, mut child: Drawing, transform: Transform, opacity: f32, blend: Blend, clip: Option<Clip>) {
        self.overflowed |= child.overflowed;
        if !transform.is_finite() || child.is_empty() {
            return;
        }
        // Outlines this drawing already counts are written once: not counted again.
        // Shared pixels too.
        let held: usize = child.outlines.iter().filter(|(k, _)| self.outlines.contains_key(k)).map(|(_, c)| *c).sum::<usize>()
            + child.shared.iter().filter(|(k, _)| self.shared.contains_key(k)).map(|(_, p)| p.cost()).sum::<usize>();
        let (count, cost, isolated) = (child.count, child.cost.saturating_sub(held), child.isolated);
        let outlines = std::mem::take(&mut child.outlines);
        let shared = std::mem::take(&mut child.shared);
        let (_, _, items) = child.finish();
        // (A group's own entry counts too, and its clip's path.)
        let clip = clip.filter(|c| c.transform.is_finite());
        let cost = cost + 120 + clip.as_ref().map_or(0, |c| path_cost(&c.path));
        if self.count.saturating_add(count) > MAX_ITEMS || self.cost.saturating_add(cost) > max_cost() {
            self.overflowed = true;
            return;
        }
        self.outlines.extend(outlines);
        self.shared.extend(shared);
        self.count += count;
        self.cost += cost;
        let opacity = if opacity.is_finite() { opacity.clamp(0.0, 1.0) } else { 1.0 };
        self.add(Item::Group(Group { items, opacity, blend, clip, transform, layer: None, layer_id: None, isolated }));
    }

    /// Ends the innermost group begun; nothing when none is open. An empty group is left out.
    pub fn end_group(&mut self) {
        if let Some(g) = self.open.pop()
            && !g.items.is_empty()
        {
            self.add(Item::Group(g));
        }
    }

    /// Places `image` beneath everything kept so far, the groups still open included (a layer's
    /// drop shadow, [`crate::shadow`]). Features that blend with each other don't with it.
    pub(crate) fn image_beneath(&mut self, image: PixmapRef, transform: Transform) {
        let (open, mut kept) = (std::mem::take(&mut self.open), std::mem::take(&mut self.items));
        if std::mem::take(&mut self.isolated) && !kept.is_empty() {
            self.begin_group(1.0, Blend::Normal, None);
            if let Some(g) = self.open.pop() {
                kept = vec![Item::Group(Group { items: kept, isolated: true, ..g })];
            }
        }
        self.image(image, transform, 1.0, true);
        self.items.extend(kept);
        self.open = open;
    }

    /// Draws what is kept so far back onto `pm`, moved by `at` ([`replay_with`]); the items of
    /// groups still open are drawn as they are, without the group's opacity, blend or clip. False
    /// when a group's own pixels couldn't be allocated.
    pub(crate) fn replay_onto(&self, pm: &mut Pixmap, at: Transform) -> bool {
        let decoded = &mut Decoded::default();
        replay_with(&self.items, pm, at, decoded)
            && self.open.iter().all(|g| replay_with(&g.items, pm, at.pre_concat(g.transform), decoded))
    }

    /// The items, every group ended.
    pub fn finish(mut self) -> (f32, f32, Vec<Item>) {
        while !self.open.is_empty() {
            self.end_group();
        }
        (self.width, self.height, self.items)
    }

    /// Adds a drawn item, unless the drawing is past its budget (it then says it overflowed).
    fn push(&mut self, item: Item) {
        if self.count >= MAX_ITEMS || self.cost > max_cost() {
            self.overflowed = true;
            return;
        }
        self.count += 1;
        self.add(item);
    }

    /// Adds `item` to the innermost open group, or the drawing itself.
    fn add(&mut self, item: Item) {
        match self.open.last_mut() {
            Some(g) => g.items.push(item),
            None => self.items.push(item),
        }
    }
}

/// Roughly what a path's operators take: a dozen bytes a point.
fn path_cost(path: &Path) -> usize {
    16 + path.points().len() * 12
}

impl Brush {
    /// Whether it can be drawn: finite geometry and, for a gradient, a stop at least.
    fn is_valid(&self) -> bool {
        let finite = |p: &(f32, f32)| p.0.is_finite() && p.1.is_finite();
        match self {
            Brush::Solid(_) => true,
            Brush::Linear { start, end, stops, transform } => finite(start) && finite(end) && !stops.is_empty() && transform.is_finite(),
            Brush::Radial { start, r0, end, r1, stops, transform } => {
                finite(start) && finite(end) && r0.is_finite() && r1.is_finite() && !stops.is_empty() && transform.is_finite()
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    /// How many times pictures were decoded ([`Pixels::pixmap`]), for a test.
    static DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Test hook: [`deflate_rows`] fails, as when compressing does.
    pub(crate) static FAIL_DEFLATE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Pixels {
    /// `pm` compressed (see [`compress_rgba`]); `None` for one with nothing showing.
    pub(crate) fn new(pm: PixmapRef) -> Option<Pixels> {
        let (rgb_z, alpha_z) = compress_rgba(pm)?;
        Some(Pixels { width: pm.width(), height: pm.height(), rgb_z, alpha_z })
    }

    /// What a writer gives them: their compressed bytes.
    pub(crate) fn cost(&self) -> usize {
        self.rgb_z.len() + self.alpha_z.as_ref().map_or(0, Vec::len)
    }

    /// The picture's pixels, decompressed (its alpha where it keeps one).
    pub(crate) fn pixmap(&self) -> Option<tiny_skia::Pixmap> {
        #[cfg(test)]
        DECODES.with(|d| d.set(d.get() + 1));
        let rgb = miniz_oxide::inflate::decompress_to_vec_zlib(&self.rgb_z).ok()?;
        let alpha = match &self.alpha_z {
            Some(a) => Some(miniz_oxide::inflate::decompress_to_vec_zlib(a).ok()?),
            None => None,
        };
        let mut pm = tiny_skia::Pixmap::new(self.width, self.height)?;
        for (i, px) in pm.pixels_mut().iter_mut().enumerate() {
            let a = alpha.as_ref().map_or(Some(255), |a| a.get(i).copied())?;
            let c = |k: usize| rgb.get(i * 3 + k).copied();
            *px = tiny_skia::ColorU8::from_rgba(c(0)?, c(1)?, c(2)?, a).premultiply();
        }
        Some(pm)
    }
}

/// `pm`'s colours (unpremultiplied) as zlib RGB, a row at a time so a large picture never holds
/// a second full-size copy, and its alpha as zlib grey where any pixel isn't opaque; `None` if a
/// picture with no pixel showing, or if compressing fails.
pub(crate) fn compress_rgba(pm: PixmapRef) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
    let px = pm.pixels();
    if px.iter().all(|p| p.alpha() == 0) {
        return None;
    }
    let w = pm.width().max(1) as usize;
    let rgb = deflate_rows(px.chunks(w), |line, row| {
        row.extend(line.iter().flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue()]
        }))
    })?;
    let alpha = if px.iter().any(|p| p.alpha() < 255) {
        Some(deflate_rows(px.chunks(w), |line, row| row.extend(line.iter().map(|p| p.alpha())))?)
    } else {
        None
    };
    Some((rgb, alpha))
}

/// Deflates (zlib) the rows `fill` writes, one row at a time; `None` if compressing fails.
pub(crate) fn deflate_rows<'a, T: 'a>(rows: impl Iterator<Item = &'a [T]>, mut fill: impl FnMut(&[T], &mut Vec<u8>)) -> Option<Vec<u8>> {
    #[cfg(test)]
    if FAIL_DEFLATE.get() {
        return None;
    }
    use miniz_oxide::deflate::core::{CompressorOxide, TDEFLFlush, TDEFLStatus, compress_to_output, create_comp_flags_from_zip_params};
    let mut z = CompressorOxide::new(create_comp_flags_from_zip_params(6, 15, 0));
    let mut out = Vec::new();
    let mut row = Vec::new();
    for line in rows {
        row.clear();
        fill(line, &mut row);
        let (status, used) = compress_to_output(&mut z, &row, TDEFLFlush::None, |b| {
            out.extend_from_slice(b);
            true
        });
        if used != row.len() || matches!(status, TDEFLStatus::BadParam | TDEFLStatus::PutBufFailed) {
            return None;
        }
    }
    let (status, _) = compress_to_output(&mut z, &[], TDEFLFlush::Finish, |b| {
        out.extend_from_slice(b);
        true
    });
    (status == TDEFLStatus::Done).then_some(out)
}

/// `items` with every layer's group replaced by its items, at any depth: for tests that look at
/// what is drawn, not at the layers it is in.
#[cfg(test)]
pub(crate) fn without_layers(items: Vec<Item>) -> Vec<Item> {
    items
        .into_iter()
        .flat_map(|i| match i {
            Item::Group(g) if g.layer.is_some() => without_layers(g.items),
            Item::Group(g) => vec![Item::Group(Group { items: without_layers(g.items), ..g })],
            other => vec![other],
        })
        .collect()
}

/// A run's hatch `h` drawn in pixels (#3459): its lines stroked in `paint`, inside the glyph
/// outlines `path`, both moved by `at` onto a canvas `size` pixels. Drawn in a picture the size of
/// what the glyphs cover on the canvas, to be placed at the corner given with it, so a large page
/// needs no mask its size; `None` where they cover none of it, or there are no lines.
pub(crate) fn hatch_pixels(
    path: &Path,
    h: GlyphHatch,
    paint: &tiny_skia::Paint,
    at: Transform,
    size: (u32, u32),
) -> Option<(i32, i32, Pixmap)> {
    let lines = GlyphRun::hatch_lines(path, h)?;
    let canvas = tiny_skia::IntRect::from_xywh(0, 0, size.0, size.1)?;
    let area = path.bounds().transform(at)?.round_out()?.intersect(&canvas)?;
    let shift = at.post_translate(-(area.x() as f32), -(area.y() as f32));
    let mut mask = tiny_skia::Mask::new(area.width(), area.height())?;
    mask.fill_path(path, FillRule::Winding, true, shift);
    let mut pic = Pixmap::new(area.width(), area.height())?;
    let stroke = tiny_skia::Stroke { width: h.stroke_width(), ..tiny_skia::Stroke::default() };
    pic.stroke_path(&lines, paint, &stroke, shift, Some(&mask));
    Some((area.x(), area.y(), pic))
}

/// [`replay_with`], for tests comparing a recording with what the renderer draws.
#[cfg(test)]
pub(crate) fn replay(items: &[Item], pm: &mut Pixmap, base: Transform) -> bool {
    replay_with(items, pm, base, &mut Decoded::default())
}

/// The most pixels of decoded pictures a replay keeps: 16 MB.
const DECODED_PIXELS: usize = 1 << 22;

/// The pictures placed in many places ([`Image::shared`], a picture marker at each point) that a
/// replay has decoded, by their pixels, so each is decoded once rather than at every place: as
/// many as fit in [`DECODED_PIXELS`], the oldest let go first. Freed when the replay ends.
#[derive(Default)]
struct Decoded {
    kept: std::collections::VecDeque<(Arc<Pixels>, Option<Arc<Pixmap>>)>,
    pixels: usize,
}

impl Decoded {
    /// `pixels` decoded, kept for the places after when shared; `None` when they can't be.
    fn get(&mut self, pixels: &Arc<Pixels>, shared: bool) -> Option<Arc<Pixmap>> {
        if !shared {
            return pixels.pixmap().map(Arc::new);
        }
        if let Some((_, pic)) = self.kept.iter().find(|(p, _)| Arc::ptr_eq(p, pixels)) {
            return pic.clone();
        }
        let pic = pixels.pixmap().map(Arc::new);
        let n = (pixels.width as usize).saturating_mul(pixels.height as usize);
        if n <= DECODED_PIXELS {
            while self.pixels.saturating_add(n) > DECODED_PIXELS {
                let Some((old, _)) = self.kept.pop_front() else { break };
                self.pixels = self.pixels.saturating_sub((old.width as usize).saturating_mul(old.height as usize));
            }
            self.kept.push_back((Arc::clone(pixels), pic.clone()));
            self.pixels += n;
        }
        pic
    }
}

/// The box `items`, moved by `base`, are drawn in, a pixel wide of them; `None` where that isn't
/// known without drawing them (text, groups).
pub(crate) fn reach(items: &[Item], base: Transform) -> Option<tiny_skia::Rect> {
    let of = |i: &Item| match i {
        Item::Fill { path, transform, .. } => path.bounds().transform(base.pre_concat(*transform)),
        Item::Stroke { path, stroke, transform, .. } => {
            let past = stroke.width * stroke.miter_limit.max(1.0);
            path.bounds().outset(past, past)?.transform(base.pre_concat(*transform))
        }
        Item::Image(i) => {
            let own = tiny_skia::Rect::from_xywh(0.0, 0.0, i.pixels.width as f32, i.pixels.height as f32)?;
            own.transform(base.pre_concat(i.transform))
        }
        Item::Glyphs(_) | Item::Group(_) => None,
    };
    let mut all = items.iter().map(of);
    let first = all.next()??;
    all.try_fold(first, |a, b| {
        let b = b?;
        tiny_skia::Rect::from_ltrb(a.left().min(b.left()), a.top().min(b.top()), a.right().max(b.right()), a.bottom().max(b.bottom()))
    })?
    .outset(1.0, 1.0)
}

/// Draws `items` (moved by `base`) back onto pixels with tiny-skia, the shared pictures decoded
/// so far in `decoded`: for a layer's drop shadow cast from its recording ([`crate::shadow`],
/// through [`Drawing::replay_onto`]). False, and drawn only in part, when a group's own pixels or
/// mask couldn't be allocated (reserved without aborting).
fn replay_with(items: &[Item], pm: &mut Pixmap, base: Transform, decoded: &mut Decoded) -> bool {
    use tiny_skia::{GradientStop, Paint, PixmapPaint, Point, SpreadMode};
    let paint = |c: Color| {
        let mut p = Paint::default();
        p.set_color(c);
        p
    };
    for item in items {
        match item {
            Item::Fill { path, brush, rule, transform } => {
                let stops = |s: &[(f32, Color)]| s.iter().map(|(t, c)| GradientStop::new(*t, *c)).collect::<Vec<_>>();
                let shader = match brush {
                    Brush::Solid(c) => Some(tiny_skia::Shader::SolidColor(*c)),
                    Brush::Linear { start, end, stops: s, transform: g } => tiny_skia::LinearGradient::new(
                        Point::from_xy(start.0, start.1),
                        Point::from_xy(end.0, end.1),
                        stops(s),
                        SpreadMode::Pad,
                        *g,
                    ),
                    Brush::Radial { start, r0, end, r1, stops: s, transform: g } => tiny_skia::RadialGradient::new(
                        Point::from_xy(start.0, start.1),
                        *r0,
                        Point::from_xy(end.0, end.1),
                        *r1,
                        stops(s),
                        SpreadMode::Pad,
                        *g,
                    ),
                };
                if let Some(shader) = shader {
                    pm.fill_path(path, &Paint { shader, ..Paint::default() }, *rule, base.pre_concat(*transform), None);
                }
            }
            Item::Stroke { path, color, stroke, transform } => {
                let st = tiny_skia::Stroke {
                    width: stroke.width,
                    line_cap: stroke.cap,
                    line_join: stroke.join,
                    miter_limit: stroke.miter_limit,
                    dash: None,
                };
                pm.stroke_path(path, &paint(*color), &st, base.pre_concat(*transform), None);
            }
            Item::Glyphs(run) => {
                if let Some(path) = run.outline() {
                    let at = base.pre_concat(run.transform);
                    // A hatch whose lines can't be drawn is a fill, so the letters never vanish.
                    let hatched = run.drawn_hatch().map(|h| hatch_pixels(&path, h, &paint(run.color), at, (pm.width(), pm.height())));
                    if run.filled() || matches!(hatched, Some(None)) {
                        pm.fill_path(&path, &paint(run.color), tiny_skia::FillRule::Winding, at, None);
                    }
                    let round = |w: f32| {
                        let s = GlyphRun::halo_stroke(w);
                        tiny_skia::Stroke { width: s.width, line_cap: s.cap, line_join: s.join, ..tiny_skia::Stroke::default() }
                    };
                    if let Some(Some((x, y, pic))) = hatched {
                        pm.draw_pixmap(x, y, pic.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
                    }
                    if let Some(w) = run.halo {
                        pm.stroke_path(&path, &paint(run.color), &round(w), at, None);
                    }
                    if let Some(o) = run.drawn_outline() {
                        pm.stroke_path(&path, &paint(o.color), &round(o.width), at, None);
                    }
                }
            }
            Item::Image(image) => {
                let Some(pic) = decoded.get(&image.pixels, image.shared) else { continue };
                // As smooth as it was drawn: a raster drawn as its cells stays blocky.
                let quality = if image.smooth { tiny_skia::FilterQuality::Bilinear } else { tiny_skia::FilterQuality::Nearest };
                let pp = PixmapPaint { opacity: image.opacity, quality, ..PixmapPaint::default() };
                pm.draw_pixmap(0, 0, Pixmap::as_ref(&pic), &pp, base.pre_concat(image.transform), None);
            }
            // Unclipped, opaque and of normal blend: drawn straight on, which is what its own
            // pixels placed over the canvas would give (source-over is associative), without them.
            Item::Group(g) if g.clip.is_none() && g.opacity >= 1.0 && g.blend == Blend::Normal && !g.isolated => {
                if !replay_with(&g.items, pm, base.pre_concat(g.transform), decoded) {
                    return false;
                }
            }
            Item::Group(g) => {
                // Its own pixels over what its clip leaves of the canvas (a polygon's conical
                // gradient is kept as a picture clipped to it), else over what its items reach (a
                // layer may have a feature's group for each of many thousands).
                let Some(canvas) = tiny_skia::IntRect::from_xywh(0, 0, pm.width(), pm.height()) else { continue };
                let area = match &g.clip {
                    Some(c) => {
                        let bounds = c.path.bounds().transform(base.pre_concat(c.transform)).and_then(|r| r.round_out());
                        match bounds.and_then(|r| r.intersect(&canvas)) {
                            Some(a) => a,
                            None => continue,
                        }
                    }
                    None => match reach(&g.items, base.pre_concat(g.transform)).and_then(|r| r.round_out()) {
                        Some(r) => match r.intersect(&canvas) {
                            Some(a) => a,
                            None => continue,
                        },
                        None => canvas,
                    },
                };
                let shift = Transform::from_translate(-(area.x() as f32), -(area.y() as f32));
                let Some(mut own) = crate::shadow::try_pixmap(area.width(), area.height()) else { return false };
                if !replay_with(&g.items, &mut own, shift.pre_concat(base.pre_concat(g.transform)), decoded) {
                    return false;
                }
                if let Some(c) = &g.clip {
                    let Some(mut m) = crate::shadow::try_mask(area.width(), area.height()) else { return false };
                    m.fill_path(&c.path, c.rule, true, shift.pre_concat(base.pre_concat(c.transform)));
                    own.apply_mask(&m);
                }
                let pp = PixmapPaint { opacity: g.opacity, blend_mode: crate::blend_mode(g.blend), ..PixmapPaint::default() };
                crate::color_blend::place_pixmap(&mut pm.as_mut(), area.x(), area.y(), own.as_ref(), &pp);
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::PathBuilder;

    fn square() -> Path {
        PathBuilder::from_rect(tiny_skia::Rect::from_xywh(1.0, 1.0, 4.0, 4.0).unwrap())
    }

    /// An unclipped group at full opacity and normal blend is drawn straight on, as its items
    /// would be; a see-through one is placed from its own pixels, at its opacity.
    #[test]
    fn a_plain_group_replays_as_its_items() {
        // A red square and a see-through black outline, in a group at `opacity` or in none.
        let items = |opacity: Option<f32>| {
            let mut d = Drawing::new(10.0, 10.0);
            if let Some(o) = opacity {
                d.begin_group(o, Blend::Normal, None);
            }
            d.fill(square(), Brush::Solid(Color::from_rgba8(200, 40, 40, 255)), FillRule::Winding, Transform::identity());
            d.stroke(square(), Color::from_rgba8(0, 0, 0, 128), Stroke::default(), Transform::from_translate(2.0, 2.0));
            if opacity.is_some() {
                d.end_group();
            }
            d.finish().2
        };
        let drawn = |items: &[Item]| {
            let mut pm = Pixmap::new(10, 10).unwrap();
            assert!(replay(items, &mut pm, Transform::identity()));
            pm
        };
        let group = items(Some(1.0));
        assert!(matches!(group.as_slice(), [Item::Group(_)]));
        assert_eq!(drawn(&group).data(), drawn(&items(None)).data());
        // At half its opacity, from its own pixels: the fill where the outline doesn't reach.
        let px = drawn(&items(Some(0.5))).pixel(1, 1).unwrap();
        assert!((99..=101).contains(&px.red()) && (127..=128).contains(&px.alpha()), "{px:?}");
    }

    /// A hatched run is charged for its lines (and its outlines, a clip in outlines), so a page
    /// of hatched text too large for a document falls back to a picture (#3459).
    #[test]
    fn a_hatch_charges_its_lines_to_the_drawing() {
        let font = crate::text::label_font().unwrap();
        let run = |hatch: Option<GlyphHatch>| GlyphRun {
            font,
            size: 60.0,
            color: Color::BLACK,
            transform: Transform::from_translate(4.0, 56.0),
            glyphs: vec![Glyph { id: ab_glyph::Font::glyph_id(font, 'H'), x: 0.0, ch: 'H' }],
            halo: None,
            decorative: false,
            outline: None,
            hatch,
        };
        let cost = |hatch: Option<GlyphHatch>| {
            let mut d = Drawing::new(100.0, 100.0);
            d.glyphs(run(hatch));
            d.cost()
        };
        let upright = GlyphHatch { angle: std::f32::consts::FRAC_PI_2, spacing: 0.5, width: 0.1, slant: 0.0 };
        let (plain, hatched) = (cost(None), cost(Some(upright)));
        // Lines across the H, half a pixel apart: about its width over the spacing. The label font
        // is the system's interface face, whose H differs by platform, so only a floor is asserted.
        let count = |h: GlyphHatch| run(None).outline().and_then(|p| GlyphRun::hatch_count(&p, h)).unwrap();
        let lines = count(upright);
        assert!(lines > 50, "{lines}");
        assert!(hatched >= plain + lines * HATCH_LINE_COST, "{plain} {hatched} {lines}");
        // Each line is charged: twice the spacing costs exactly the lines it leaves out (the
        // outlines' charge is the same for both).
        let wide = GlyphHatch { spacing: 1.0, ..upright };
        assert_eq!(hatched - cost(Some(wide)), (lines - count(wide)) * HATCH_LINE_COST);
        // Past the cap it is filled, and charged as filled letters are.
        assert!(cost(Some(GlyphHatch { spacing: 1e-4, ..upright })) < hatched);
        crate::approximations::take();
    }

    /// A hatch's lines lie at its angle however the glyphs lean (#3459): made in the leant space
    /// and leant back, so a synthetic italic's shear puts upright ones upright again.
    #[test]
    fn a_hatch_is_level_however_its_glyphs_lean() {
        let square = PathBuilder::from_rect(tiny_skia::Rect::from_xywh(0.0, -20.0, 20.0, 20.0).unwrap());
        let upright = GlyphHatch { angle: std::f32::consts::FRAC_PI_2, spacing: 3.0, width: 1.0, slant: -0.25 };
        let lean = Transform::from_row(1.0, 0.0, -0.25, 1.0, 0.0, 0.0);
        let lines = GlyphRun::hatch_lines(&square, upright).unwrap().transform(lean).unwrap();
        let mut ends = Vec::new();
        for s in lines.segments() {
            match s {
                tiny_skia::PathSegment::MoveTo(p) | tiny_skia::PathSegment::LineTo(p) => ends.push(p),
                _ => {}
            }
        }
        assert!(ends.len() >= 14 && ends.chunks(2).all(|l| (l[0].x - l[1].x).abs() < 1e-3), "{ends:?}");
        // Spacing apart, across the square's leant bounds.
        let xs: Vec<f32> = ends.chunks(2).map(|l| l[0].x).collect();
        assert!(xs.windows(2).all(|w| (w[1] - w[0] - 3.0).abs() < 1e-3), "{xs:?}");
        // Stroked narrower in the run's space by what the lean widens them, so they are as wide
        // across as set: upright lines on a -0.25 slant by sqrt(1 + 0.25²); level ones not at all.
        assert!((upright.stroke_width() * 1.0625f32.sqrt() - 1.0).abs() < 1e-5, "{}", upright.stroke_width());
        assert_eq!(GlyphHatch { angle: 0.0, ..upright }.stroke_width(), 1.0);
        assert_eq!(GlyphHatch { slant: 0.0, ..upright }.stroke_width(), 1.0);
        // A band stroked so and leant keeps its width across: its area over its length.
        let one = PathBuilder::from_rect(tiny_skia::Rect::from_xywh(0.0, -20.0, 1.0, 20.0).unwrap());
        let diagonal = GlyphHatch { angle: 0.75 * std::f32::consts::PI, spacing: 2.0, width: 1.9, slant: -0.2126 };
        let first = GlyphRun::hatch_lines(&one, GlyphHatch { spacing: 100.0, ..diagonal }).unwrap();
        let mut pb = PathBuilder::new();
        pb.move_to(first.points()[0].x, first.points()[0].y);
        pb.line_to(first.points()[1].x, first.points()[1].y);
        let line = pb.finish().unwrap();
        let band = line.stroke(&tiny_skia::Stroke { width: diagonal.stroke_width(), ..Default::default() }, 1.0).unwrap();
        let band = band.transform(Transform::from_row(1.0, 0.0, -0.2126, 1.0, 0.0, 0.0)).unwrap();
        let leant = line.transform(Transform::from_row(1.0, 0.0, -0.2126, 1.0, 0.0, 0.0)).unwrap();
        let ends: Vec<_> = leant.points().to_vec();
        let length = ((ends[1].x - ends[0].x).powi(2) + (ends[1].y - ends[0].y).powi(2)).sqrt();
        let pts = band.points();
        let area = pts.iter().zip(pts.iter().cycle().skip(1)).map(|(a, b)| a.x * b.y - b.x * a.y).sum::<f32>().abs() / 2.0;
        assert!((area / length - 1.9).abs() < 0.01, "{}", area / length);
        // Too many lines to make is none, and said; replayed, the letters are then filled, not
        // left blank.
        crate::approximations::take();
        assert!(GlyphRun::hatch_lines(&square, GlyphHatch { spacing: 1e-4, ..upright }).is_none());
        // One notice however many times it is drawn.
        assert!(GlyphRun::hatch_lines(&square, GlyphHatch { spacing: 1e-4, ..upright }).is_none());
        let said = crate::approximations::take();
        assert!(said.len() == 1 && said[0].loss == Some(rustgis_data::loss::LossCode::ApproximatedTextHatch), "{said:?}");
        // Counted as lines, none past the cap: what a drawing's budget is charged with.
        assert_eq!(GlyphRun::hatch_count(&square, GlyphHatch { spacing: 1e-4, ..upright }), None);
        assert!(GlyphRun::hatch_count(&square, upright).is_some_and(|n| (7..=10).contains(&n)));
        assert!(GlyphRun::hatch_lines(&square, upright).is_some() && crate::approximations::take().is_empty());
        // Far from the run's origin, where a float no longer steps by one, the lines still end.
        let far = PathBuilder::from_rect(tiny_skia::Rect::from_xywh(4.0e7, -20.0, 20.0, 20.0).unwrap());
        assert!(GlyphRun::hatch_lines(&far, GlyphHatch { spacing: 1.0, slant: 0.0, ..upright }).is_some());
        let font = crate::text::label_font().unwrap();
        let black = |hatch: Option<GlyphHatch>| {
            let mut d = Drawing::new(60.0, 60.0);
            d.glyphs(GlyphRun {
                font,
                size: 60.0,
                color: Color::BLACK,
                transform: Transform::from_translate(4.0, 56.0),
                glyphs: vec![Glyph { id: ab_glyph::Font::glyph_id(font, 'H'), x: 0.0, ch: 'H' }],
                halo: None,
                decorative: false,
                outline: None,
                hatch,
            });
            let mut pm = Pixmap::new(60, 60).unwrap();
            assert!(replay(&d.finish().2, &mut pm, Transform::identity()));
            pm.pixels().iter().filter(|p| p.alpha() > 128).count()
        };
        let solid = black(None);
        assert!(solid > 100 && black(Some(GlyphHatch { spacing: 1e-4, ..upright })) == solid);
        assert!(black(Some(GlyphHatch { spacing: 6.0, slant: 0.0, ..upright })) * 2 < solid);
        // A halo's copy under the text is never hatched, whatever it is given: it is filled.
        let copy = GlyphRun {
            font,
            size: 60.0,
            color: Color::BLACK,
            transform: Transform::identity(),
            glyphs: Vec::new(),
            halo: Some(2.0),
            decorative: false,
            outline: None,
            hatch: Some(upright),
        };
        assert!(copy.drawn_hatch().is_none() && copy.filled());
    }

    /// An outlined run (#3459) replays its outline in its own colour over its fill, or alone; a
    /// halo's copy keeps none.
    #[test]
    fn an_outlined_run_replays_its_outline() {
        let font = crate::text::label_font().unwrap();
        let run = |fill, halo| GlyphRun {
            font,
            size: 60.0,
            color: Color::BLACK,
            transform: Transform::from_translate(4.0, 56.0),
            glyphs: vec![Glyph { id: ab_glyph::Font::glyph_id(font, 'H'), x: 0.0, ch: 'H' }],
            halo,
            decorative: false,
            outline: Some(GlyphOutline { color: Color::from_rgba8(255, 0, 0, 255), width: 2.0, fill }),
            hatch: None,
        };
        let inks = |run: GlyphRun| {
            let mut d = Drawing::new(60.0, 60.0);
            d.glyphs(run);
            let mut pm = Pixmap::new(60, 60).unwrap();
            assert!(replay(&d.finish().2, &mut pm, Transform::identity()));
            let count = |f: fn(&tiny_skia::PremultipliedColorU8) -> bool| pm.pixels().iter().filter(|p| f(p)).count();
            (count(|p| p.alpha() == 255 && p.red() < 30), count(|p| p.alpha() > 200 && p.red() > 220 && p.green() < 30))
        };
        let (black, red) = inks(run(true, None));
        assert!(black > 50 && red > 50, "{black} {red}");
        assert_eq!(inks(run(false, None)).0, 0, "no fill");
        assert!(inks(run(false, None)).1 > 50);
        // A halo's copy is filled and stroked in its own colour, without the outline.
        assert_eq!(inks(run(false, Some(2.0))).1, 0);
    }

    /// A picture placed in many places (a picture marker) is decoded once in a replay and drawn at
    /// each place, with that place's transform and opacity.
    #[test]
    fn a_shared_picture_is_decoded_once_in_a_replay() {
        let mut dot = Pixmap::new(4, 4).unwrap();
        dot.fill(Color::from_rgba8(200, 40, 40, 255));
        let pixels = Arc::new(Pixels::new(dot.as_ref()).unwrap());
        let mut d = Drawing::new(60.0, 10.0);
        for i in 0..10 {
            d.shared_image(&pixels, Transform::from_translate(i as f32 * 6.0, 2.0), if i % 2 == 0 { 1.0 } else { 0.5 }, false);
        }
        let (_, _, items) = d.finish();
        DECODES.with(|n| n.set(0));
        let mut pm = Pixmap::new(60, 10).unwrap();
        assert!(replay(&items, &mut pm, Transform::identity()));
        assert_eq!(DECODES.with(std::cell::Cell::get), 1);
        // Each place with its own opacity.
        let alpha = |x: u32| pm.pixel(x, 3).map(|p| p.alpha());
        assert_eq!((alpha(1), alpha(13)), (Some(255), Some(255)));
        assert!(alpha(7).is_some_and(|a| (127..=128).contains(&a)), "{:?}", alpha(7));
    }

    /// A picture drawn blocky (a raster drawn as its cells) is replayed blocky, and one drawn
    /// smooth is replayed smooth.
    #[test]
    fn a_picture_is_replayed_as_smooth_as_it_was_drawn() {
        // A red cell beside a blue one, each grown to 5 by 5 pixels.
        let mut cells = Pixmap::new(2, 1).unwrap();
        cells.pixels_mut()[0] = tiny_skia::ColorU8::from_rgba(255, 0, 0, 255).premultiply();
        cells.pixels_mut()[1] = tiny_skia::ColorU8::from_rgba(0, 0, 255, 255).premultiply();
        // The colours across the replayed row, at mid-height.
        let row = |smooth: bool| {
            let mut d = Drawing::new(10.0, 5.0);
            d.image(cells.as_ref(), Transform::from_scale(5.0, 5.0), 1.0, smooth);
            let (_, _, items) = d.finish();
            let mut pm = Pixmap::new(10, 5).unwrap();
            assert!(replay(&items, &mut pm, Transform::identity()));
            (0..10).map(|x| pm.pixel(x, 2).map(|p| (p.red(), p.blue()))).collect::<Vec<_>>()
        };
        let red = Some((255, 0));
        let blue = Some((0, 255));
        assert_eq!(row(false), [red, red, red, red, red, blue, blue, blue, blue, blue]);
        assert!(row(true).iter().any(|c| *c != red && *c != blue), "{:?}", row(true));
    }

    #[test]
    fn groups_nest_and_empty_ones_are_left_out() {
        let mut d = Drawing::new(10.0, 10.0);
        d.fill(square(), Brush::Solid(Color::BLACK), FillRule::Winding, Transform::identity());
        d.begin_group(0.5, Blend::Multiply, None);
        d.begin_group(1.0, Blend::Normal, None);
        d.end_group();
        d.stroke(square(), Color::WHITE, Stroke::default(), Transform::identity());
        // Left open: finishing ends it.
        let (_, _, items) = d.finish();
        assert_eq!(items.len(), 2);
        let Item::Group(g) = &items[1] else { panic!("a group") };
        assert_eq!((g.items.len(), g.opacity, g.blend), (1, 0.5, Blend::Multiply));
        assert!(matches!(g.items[0], Item::Stroke { .. }));
    }

    #[test]
    fn nothing_unusable_is_kept() {
        let mut d = Drawing::new(f32::NAN, -1.0);
        assert_eq!((d.width, d.height), (1.0, 1.0));
        let bad = Transform::from_row(f32::NAN, 0.0, 0.0, 1.0, 0.0, 0.0);
        d.fill(square(), Brush::Solid(Color::BLACK), FillRule::Winding, bad);
        let no_stops = Brush::Linear { start: (0.0, 0.0), end: (1.0, 0.0), stops: vec![], transform: Transform::identity() };
        d.fill(square(), no_stops, FillRule::Winding, Transform::identity());
        d.stroke(square(), Color::BLACK, Stroke { width: f32::INFINITY, ..Stroke::default() }, Transform::identity());
        let clear = Pixmap::new(3, 3).unwrap();
        d.image(clear.as_ref(), Transform::identity(), 1.0, false);
        let mut red = Pixmap::new(3, 3).unwrap();
        red.fill(Color::from_rgba8(255, 0, 0, 255));
        d.image(red.as_ref(), Transform::identity(), 0.0, false);
        assert!(d.is_empty() && d.cost() == 0);
    }

    #[test]
    fn a_drawing_past_its_budget_refuses_more_and_says_so() {
        TEST_MAX_COST.with(|l| l.set(Some(200)));
        let mut d = Drawing::new(10.0, 10.0);
        for _ in 0..10 {
            d.fill(square(), Brush::Solid(Color::BLACK), FillRule::Winding, Transform::identity());
        }
        assert!(d.overflowed());
        let kept = d.count;
        assert!(kept > 0 && kept < 10, "kept {kept}");
        // A group holding an overflowed drawing is incomplete too.
        let mut parent = Drawing::new(10.0, 10.0);
        parent.place(d, Transform::identity(), 1.0, Blend::Normal, None);
        assert!(parent.overflowed());
        TEST_MAX_COST.with(|l| l.set(None));
        let mut fine = Drawing::new(10.0, 10.0);
        fine.fill(square(), Brush::Solid(Color::BLACK), FillRule::Winding, Transform::identity());
        assert!(!fine.overflowed());
    }

    #[test]
    fn a_glyph_outline_counts_once_however_many_drawings_set_it() {
        let font = crate::text::label_font().unwrap();
        let run = || GlyphRun {
            font,
            size: 12.0,
            color: Color::BLACK,
            transform: Transform::identity(),
            glyphs: vec![Glyph { id: ab_glyph::Font::glyph_id(font, 'W'), x: 0.0, ch: 'W' }],
            halo: None,
            decorative: false,
            outline: None,
            hatch: None,
        };
        let mut page = Drawing::new(10.0, 10.0);
        page.glyphs(run());
        let once = page.cost();
        let mut child = Drawing::new(10.0, 10.0);
        child.glyphs(run());
        let child_cost = child.cost();
        page.place(child, Transform::identity(), 1.0, Blend::Normal, None);
        // The child's own run counts (60 + 8), its outline doesn't again.
        assert_eq!(page.cost(), once + 68 + 120, "child alone came to {child_cost}");
        // A placed group's clip counts, as a begun group's does.
        let before = page.cost();
        let mut clipped = Drawing::new(10.0, 10.0);
        clipped.fill(square(), Brush::Solid(Color::BLACK), FillRule::Winding, Transform::identity());
        let inner = clipped.cost();
        let clip = Clip { path: square(), rule: FillRule::Winding, transform: Transform::identity() };
        page.place(clipped, Transform::identity(), 1.0, Blend::Normal, Some(clip));
        assert_eq!(page.cost(), before + inner + 120 + path_cost(&square()));
    }

    /// A run written as its glyphs' outlines (a halo, a drawn outline) counts the path at each
    /// run, as the PDF writer writes it each time; filled text only once per glyph (#4371).
    #[test]
    fn a_run_drawn_as_its_outlines_counts_the_path_each_time() {
        let font = crate::text::label_font().unwrap();
        let run = |halo, outline| GlyphRun {
            font,
            size: 12.0,
            color: Color::BLACK,
            transform: Transform::identity(),
            glyphs: vec![Glyph { id: ab_glyph::Font::glyph_id(font, 'W'), x: 0.0, ch: 'W' }],
            halo,
            decorative: false,
            outline,
            hatch: None,
        };
        let mut first = Drawing::new(10.0, 10.0);
        first.glyphs(run(None, None));
        let glyph = first.cost() - 68;
        assert!(glyph > 64, "W has curves: {glyph}");
        let outlined = |fill| Some(GlyphOutline { color: Color::BLACK, width: 1.0, fill });
        let cases = [
            ("filled", None, None, 0),
            ("halo", Some(2.0), None, glyph),
            ("halo of no width", Some(0.0), None, 0),
            ("outline over filled letters", None, outlined(true), glyph),
            ("outline alone", None, outlined(false), glyph),
            ("outline of no width", None, Some(GlyphOutline { color: Color::BLACK, width: 0.0, fill: true }), 0),
        ];
        for (what, halo, outline, path) in cases {
            let mut d = Drawing::new(10.0, 10.0);
            d.glyphs(run(None, None));
            let before = d.cost();
            for _ in 0..3 {
                d.glyphs(run(halo, outline));
            }
            assert_eq!(d.cost() - before, 3 * (68 + path), "{what}");
        }
        // Many outlined runs pass a budget that as many filled ones stay under.
        TEST_MAX_COST.with(|l| l.set(Some(glyph + 68 * 40 + glyph * 10)));
        let mut filled = Drawing::new(10.0, 10.0);
        let mut outlines = Drawing::new(10.0, 10.0);
        for _ in 0..30 {
            filled.glyphs(run(None, None));
            outlines.glyphs(run(None, outlined(true)));
        }
        TEST_MAX_COST.with(|l| l.set(None));
        assert!(!filled.overflowed() && outlines.overflowed());
    }

    /// Pixels drawn in many places count once, in a drawing and in one it's placed in that has
    /// them already; a picture of its own counts at each place.
    #[test]
    fn shared_pixels_count_once() {
        let mut pic = Pixmap::new(8, 8).unwrap();
        pic.fill(Color::from_rgba8(10, 20, 30, 255));
        let px = Arc::new(Pixels::new(pic.as_ref()).unwrap());
        let mut d = Drawing::new(10.0, 10.0);
        d.shared_image(&px, Transform::identity(), 1.0, true);
        d.shared_image(&px, Transform::from_translate(2.0, 0.0), 0.5, true);
        assert_eq!(d.cost(), px.cost() + 600);
        let mut child = Drawing::new(10.0, 10.0);
        child.shared_image(&px, Transform::identity(), 1.0, true);
        d.place(child, Transform::identity(), 1.0, Blend::Normal, None);
        assert_eq!(d.cost(), px.cost() + 900 + 120, "held already");
        let mut own = Drawing::new(10.0, 10.0);
        own.image(pic.as_ref(), Transform::identity(), 1.0, true);
        own.image(pic.as_ref(), Transform::identity(), 1.0, true);
        assert_eq!(own.cost(), 2 * (px.cost() + 300));
        let (_, _, items) = d.finish();
        let Item::Image(first) = &items[0] else { panic!("a picture") };
        assert!(first.shared && Arc::ptr_eq(&first.pixels, &px));
        // Past the budget, a placement is refused before its pixels are kept.
        TEST_MAX_COST.with(|l| l.set(Some(px.cost() + 299)));
        let held = Arc::strong_count(&px);
        let mut full = Drawing::new(10.0, 10.0);
        full.shared_image(&px, Transform::identity(), 1.0, true);
        TEST_MAX_COST.with(|l| l.set(None));
        assert!(full.overflowed() && full.is_empty() && full.shared.is_empty() && Arc::strong_count(&px) == held);
    }

    #[test]
    fn pictures_keep_alpha_only_when_they_need_it() {
        let mut d = Drawing::new(10.0, 10.0);
        let mut opaque = Pixmap::new(4, 2).unwrap();
        opaque.fill(Color::from_rgba8(10, 20, 30, 255));
        let mut half = Pixmap::new(4, 2).unwrap();
        half.fill(Color::from_rgba8(200, 100, 0, 128));
        d.image(opaque.as_ref(), Transform::identity(), 1.0, true);
        d.image(half.as_ref(), Transform::identity(), 1.0, true);
        let (_, _, items) = d.finish();
        let [Item::Image(a), Item::Image(b)] = items.as_slice() else { panic!("two pictures") };
        assert!(a.pixels.alpha_z.is_none());
        let rgb = miniz_oxide::inflate::decompress_to_vec_zlib(&b.pixels.rgb_z).unwrap();
        let alpha = miniz_oxide::inflate::decompress_to_vec_zlib(b.pixels.alpha_z.as_ref().unwrap()).unwrap();
        assert_eq!((rgb.len(), alpha.len()), (4 * 2 * 3, 4 * 2));
        // Unpremultiplied: the colour is the colour, the alpha apart.
        assert!(rgb[0].abs_diff(200) <= 1 && rgb[1].abs_diff(100) <= 1 && alpha[0] == 128);
    }
}
