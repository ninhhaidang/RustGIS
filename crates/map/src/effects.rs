//! Layer display effects: blending, masking, display filters, point aggregation and 2.5D
//! extrusion with lighting and shadows.

use serde::{Deserialize, Serialize};

/// How a layer's pixels combine with what's beneath.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Blend {
    #[default]
    Normal,
    Multiply,
    Screen,
    /// The two colours summed, up to white (QGIS's Addition; Plus or Linear Dodge elsewhere). A
    /// document saving it requires `blend-add`.
    Add,
    Overlay,
    /// Darkens below mid grey and lightens above it, gently; mid grey changes nothing. A document
    /// saving this or one of the next three requires `blend-tones`.
    SoftLight,
    /// As Soft Light, but stronger: Overlay with the two layers swapped.
    HardLight,
    /// The layer's hue and saturation, with the brightness of what's beneath.
    Color,
    /// The layer's brightness, with the hue and saturation of what's beneath.
    Luminosity,
    Darken,
    Lighten,
    Difference,
}

impl Blend {
    /// Whether it is Normal, which a saved layer leaves out ([`crate::Layer::feature_blend`]).
    pub fn is_normal(&self) -> bool {
        *self == Blend::Normal
    }

    /// Whether it is one of the modes a document saving it requires `blend-tones` for (#3998).
    pub fn is_tones(self) -> bool {
        matches!(self, Blend::SoftLight | Blend::HardLight | Blend::Color | Blend::Luminosity)
    }

    pub const ALL: [Blend; 12] = [
        Blend::Normal,
        Blend::Multiply,
        Blend::Screen,
        Blend::Add,
        Blend::Overlay,
        Blend::SoftLight,
        Blend::HardLight,
        Blend::Color,
        Blend::Luminosity,
        Blend::Darken,
        Blend::Lighten,
        Blend::Difference,
    ];
    pub fn code(self) -> &'static str {
        match self {
            Blend::Normal => "normal",
            Blend::Multiply => "multiply",
            Blend::Screen => "screen",
            Blend::Add => "add",
            Blend::Overlay => "overlay",
            Blend::SoftLight => "softLight",
            Blend::HardLight => "hardLight",
            Blend::Color => "color",
            Blend::Luminosity => "luminosity",
            Blend::Darken => "darken",
            Blend::Lighten => "lighten",
            Blend::Difference => "difference",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Blend::Normal => "Normal",
            Blend::Multiply => "Multiply",
            Blend::Screen => "Screen",
            // Not "Add", which the interface's buttons say of adding something.
            Blend::Add => "Additive",
            Blend::Overlay => "Overlay",
            Blend::SoftLight => "Soft Light",
            Blend::HardLight => "Hard Light",
            Blend::Color => "Color",
            Blend::Luminosity => "Luminosity",
            Blend::Darken => "Darken",
            Blend::Lighten => "Lighten",
            Blend::Difference => "Difference",
        }
    }
    pub fn from_code(s: &str) -> Option<Blend> {
        Blend::ALL.into_iter().find(|b| b.code().eq_ignore_ascii_case(s.trim()))
    }
}

/// A scale-dependent filter: between two scales only features matching `where_` draw. When
/// several apply at a scale, a feature must match all of them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DisplayFilter {
    pub name: String,
    /// Applies when zoomed in beyond 1:`min_scale` (out-beyond limit), if set.
    #[serde(default)]
    pub min_scale: Option<f64>,
    /// Applies when zoomed out beyond 1:`max_scale` (in-beyond limit), if set.
    #[serde(default)]
    pub max_scale: Option<f64>,
    #[serde(rename = "where")]
    pub where_: String,
}

impl DisplayFilter {
    pub fn applies(&self, scale: f64) -> bool {
        self.min_scale.is_none_or(|m| scale <= m) && self.max_scale.is_none_or(|m| scale >= m)
    }
}

/// A layer shown only where a raster's values are in a range (#3147): read at its first band, as
/// the map draws that raster. Either end may be open. Past an end the layer fades out over
/// `feather` (in the raster's units) instead of being cut; `inside: false` shows it outside the
/// range instead. Where the raster has no value, the layer is hidden either way.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ValueMask {
    /// The raster layer, by name, as a polygon mask names its layer.
    pub raster: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default = "yes")]
    pub inside: bool,
    #[serde(default)]
    pub feather: f64,
}

impl ValueMask {
    /// Why the range can't mask: an end or the feather that is no number, an end past the other,
    /// or a feather below 0.
    pub fn check(&self) -> Result<(), String> {
        if self.min.iter().chain(&self.max).any(|v| !v.is_finite()) {
            return Err("min and max are numbers, or null for an open end".into());
        }
        if let (Some(lo), Some(hi)) = (self.min, self.max)
            && lo > hi
        {
            return Err(format!("min {lo} is above max {hi}"));
        }
        if !(self.feather.is_finite() && self.feather >= 0.0) {
            return Err("feather is 0 or more, in the raster's units".into());
        }
        Ok(())
    }

    /// How much of the layer shows where the raster's value is `v`: 1 in the range, falling to 0
    /// a feather past either end (at once with no feather), the reverse outside; 0 with no value.
    pub fn share(&self, v: f64) -> f64 {
        if !v.is_finite() {
            return 0.0;
        }
        let edge = |past: f64| match past {
            p if p <= 0.0 => 1.0,
            p if self.feather > 0.0 => (1.0 - p / self.feather).max(0.0),
            _ => 0.0,
        };
        let inside = self.min.map_or(1.0, |lo| edge(lo - v)) * self.max.map_or(1.0, |hi| edge(v - hi));
        if self.inside { inside } else { 1.0 - inside }
    }
}

/// How far a [`DropShadow`] may be offset either way, in points.
pub const SHADOW_OFFSET_POINTS: f64 = 100.0;
/// The widest blur a [`DropShadow`] or an [`OuterGlow`] takes, in points.
pub const SHADOW_BLUR_POINTS: f64 = 50.0;

/// A soft shadow under a vector layer's drawing (#3734): the layer's shapes, offset across and
/// down, blurred and tinted, drawn just beneath it. Sizes are in points, as strokes and markers
/// are, so the view and a layout at another resolution look alike. Labels cast none. A key left
/// out of a saved one takes its default.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DropShadow {
    /// The offset across (right) and down, in points ([`SHADOW_OFFSET_POINTS`] either way).
    pub dx: f64,
    pub dy: f64,
    /// How far the edge spreads, in points (0 to [`SHADOW_BLUR_POINTS`]; 0: a hard edge).
    pub blur: f64,
    /// Its colour; a translucent one is drawn with its alpha times `opacity`.
    pub color: crate::Rgba,
    /// 0 to 1.
    pub opacity: f64,
}

impl Default for DropShadow {
    fn default() -> Self {
        DropShadow { dx: 1.0, dy: 1.5, blur: 2.0, color: crate::Rgba::rgb(0, 0, 0), opacity: 0.5 }
    }
}

impl DropShadow {
    /// Why the settings can't be drawn as they are: an offset, a blur or an opacity outside its
    /// range, or not a number.
    pub fn check(&self) -> Result<(), String> {
        let lim = SHADOW_OFFSET_POINTS;
        if ![self.dx, self.dy].iter().all(|v| v.is_finite() && v.abs() <= lim) {
            return Err(format!("dx and dy are -{lim} to {lim} points"));
        }
        if !(self.blur.is_finite() && (0.0..=SHADOW_BLUR_POINTS).contains(&self.blur)) {
            return Err(format!("blur is 0 to {SHADOW_BLUR_POINTS} points"));
        }
        if !(self.opacity.is_finite() && (0.0..=1.0).contains(&self.opacity)) {
            return Err("opacity is 0 to 1".into());
        }
        Ok(())
    }

    /// Whether it shows: its opacity and its colour's alpha above 0.
    pub fn shows(&self) -> bool {
        self.opacity > 0.0 && self.color.0[3] > 0
    }

    /// The shadow drawn: each setting held to its range (a file edited by hand may hold any
    /// number; one that isn't a number takes the default), as [`DropShadow::check`] would have it.
    pub fn drawn(&self) -> DropShadow {
        let d = DropShadow::default();
        let held = |v: f64, lo: f64, hi: f64, or: f64| if v.is_finite() { v.clamp(lo, hi) } else { or };
        let lim = SHADOW_OFFSET_POINTS;
        DropShadow {
            dx: held(self.dx, -lim, lim, d.dx),
            dy: held(self.dy, -lim, lim, d.dy),
            blur: held(self.blur, 0.0, SHADOW_BLUR_POINTS, d.blur),
            color: self.color,
            opacity: held(self.opacity, 0.0, 1.0, d.opacity),
        }
    }
}

/// The widest spread an [`OuterGlow`] takes, in points.
pub const GLOW_SPREAD_POINTS: f64 = 50.0;

/// A soft glow round a vector layer's drawing (#3734): the layer's shapes, widened by the spread,
/// blurred and tinted, drawn just beneath it (over its drop shadow, when it has one). Sizes are in
/// points, as [`DropShadow`]'s are. Labels cast none. A key left out of a saved one takes its
/// default.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OuterGlow {
    /// How far the shapes are widened before the blur, in points (0 to [`GLOW_SPREAD_POINTS`]).
    pub spread: f64,
    /// How far the edge spreads, in points (0 to [`SHADOW_BLUR_POINTS`]; 0: a hard edge).
    pub blur: f64,
    /// Its colour; a translucent one is drawn with its alpha times `opacity`.
    pub color: crate::Rgba,
    /// 0 to 1.
    pub opacity: f64,
}

impl Default for OuterGlow {
    fn default() -> Self {
        OuterGlow { spread: 1.0, blur: 3.0, color: crate::Rgba::rgb(255, 255, 255), opacity: 0.9 }
    }
}

impl OuterGlow {
    /// Why the settings can't be drawn as they are: a spread, a blur or an opacity outside its
    /// range, or not a number.
    pub fn check(&self) -> Result<(), String> {
        if !(self.spread.is_finite() && (0.0..=GLOW_SPREAD_POINTS).contains(&self.spread)) {
            return Err(format!("spread is 0 to {GLOW_SPREAD_POINTS} points"));
        }
        if !(self.blur.is_finite() && (0.0..=SHADOW_BLUR_POINTS).contains(&self.blur)) {
            return Err(format!("blur is 0 to {SHADOW_BLUR_POINTS} points"));
        }
        if !(self.opacity.is_finite() && (0.0..=1.0).contains(&self.opacity)) {
            return Err("opacity is 0 to 1".into());
        }
        Ok(())
    }

    /// Whether it shows: its opacity and its colour's alpha above 0.
    pub fn shows(&self) -> bool {
        self.opacity > 0.0 && self.color.0[3] > 0
    }

    /// The glow drawn: each setting held to its range (one that isn't a number takes the
    /// default), as [`OuterGlow::check`] would have it.
    pub fn drawn(&self) -> OuterGlow {
        let d = OuterGlow::default();
        let held = |v: f64, lo: f64, hi: f64, or: f64| if v.is_finite() { v.clamp(lo, hi) } else { or };
        OuterGlow {
            spread: held(self.spread, 0.0, GLOW_SPREAD_POINTS, d.spread),
            blur: held(self.blur, 0.0, SHADOW_BLUR_POINTS, d.blur),
            color: self.color,
            opacity: held(self.opacity, 0.0, 1.0, d.opacity),
        }
    }
}

/// How far each of a [`Tone`]'s settings goes, either way.
pub const TONE_RANGE: f64 = 100.0;

/// A raster or tile layer's colours adjusted (#5200): greyed, lightened or darkened, its contrast
/// changed. Each is -100 to 100, 0 as the layer is, and means what it does in
/// [`crate::view::ViewEffects`], which adjusts the whole view. Transparency isn't touched. A key
/// left out of a saved one is 0.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tone {
    /// -100: greys; 100: twice as vivid.
    #[serde(skip_serializing_if = "is_zero")]
    pub saturation: f64,
    /// -100: black; 100: white.
    #[serde(skip_serializing_if = "is_zero")]
    pub brightness: f64,
    /// -100: one flat grey; 100: twice the contrast.
    #[serde(skip_serializing_if = "is_zero")]
    pub contrast: f64,
    /// Only inside, or only outside, a polygon layer's shapes; the whole layer when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mask: Option<ToneMask>,
}

/// The widest edge a [`ToneMask`] fades over, in millimetres.
pub const TONE_FEATHER_MM: f64 = 50.0;

/// Where a [`Tone`] applies (#5200): inside a polygon layer's shapes, or outside them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToneMask {
    /// The polygon layer, by name, as a layer's own mask names one ([`crate::Map::mask_polygon_layer`]).
    pub layer: String,
    #[serde(default = "yes")]
    pub inside: bool,
    /// How far past the shapes' edge, in millimetres on the page, the inside fades out (0: cut
    /// there), as a [`ValueMask`]'s range does past its ends; the outside is the rest.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub feather: f64,
}

impl Tone {
    /// Why the settings can't be drawn as they are: one outside its range, or not a number.
    pub fn check(&self) -> Result<(), String> {
        for (name, v) in [("saturation", self.saturation), ("brightness", self.brightness), ("contrast", self.contrast)] {
            if !(v.is_finite() && (-TONE_RANGE..=TONE_RANGE).contains(&v)) {
                return Err(format!("{name} is -{TONE_RANGE} to {TONE_RANGE}"));
            }
        }
        if self.mask.as_ref().is_some_and(|m| !(0.0..=TONE_FEATHER_MM).contains(&m.feather)) {
            return Err(format!("feather is 0 to {TONE_FEATHER_MM} mm"));
        }
        Ok(())
    }

    /// The tone drawn: each setting held to its range (one that isn't a number is 0), as
    /// [`Tone::check`] would have it.
    pub fn drawn(&self) -> Tone {
        let within = |v: f64, lo: f64, hi: f64| if v.is_finite() { v.clamp(lo, hi) } else { 0.0 };
        let held = |v: f64| within(v, -TONE_RANGE, TONE_RANGE);
        let mask = self.mask.as_ref().map(|m| ToneMask { feather: within(m.feather, 0.0, TONE_FEATHER_MM), ..m.clone() });
        Tone { saturation: held(self.saturation), brightness: held(self.brightness), contrast: held(self.contrast), mask }
    }

    /// Whether it changes a colour: a setting that isn't 0.
    pub fn shows(&self) -> bool {
        Tone { mask: None, ..self.drawn() } != Tone::default()
    }

    /// The polygon layer its mask names, of a tone that shows.
    pub fn mask_layer(&self) -> Option<&str> {
        self.mask.as_ref().filter(|_| self.shows()).map(|m| m.layer.as_str())
    }
}

/// Points drawn as bins coloured by how many fall in each, or as a heat map.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Aggregation {
    pub hexagons: bool,
    /// Bin size in points.
    pub size: f64,
    /// Drawn as a heat map in place of bins (#882 piece 8b, #2522). `hexagons` and `size` are kept
    /// so the Aggregation menu's bins return to them; `layer.aggregation` with a bin shape and no
    /// `size` takes 24 points. A project saving one requires `heat-map`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heat: Option<HeatMap>,
    /// Drawn as clusters in place of bins (#882 piece 8c), when there is no heat map. `hexagons`
    /// and `size` are kept as for a heat map. A project saving one requires `point-clusters`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster: Option<Cluster>,
    /// Drawn displaced in place of bins (#882 piece 8c), when there is no heat map or clusters:
    /// points near one another spread around their middle. `hexagons` and `size` are kept as for
    /// a heat map. A project saving one requires `point-displacement`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub displacement: Option<Displacement>,
}

impl Aggregation {
    /// Hexagon or square bins `size` points across.
    pub fn bins(hexagons: bool, size: f64) -> Self {
        Aggregation { hexagons, size, heat: None, cluster: None, displacement: None }
    }

    /// Whether the points are drawn as bins or a heat map, none of them on its own: clusters
    /// draw the points that have no other near them, displacement all of them.
    pub fn hides_points(&self) -> bool {
        self.heat.is_some() || (self.cluster.is_none() && self.displacement.is_none())
    }
}

/// RustGIS points (1/96 inch) per millimetre, in which QGIS's defaults are given.
const MM: f64 = crate::layout::PT_PER_MM;

/// The nearest and farthest a cluster's points lie apart, and its symbol's smallest and largest
/// size, in points on the page.
pub const CLUSTER_DISTANCE_POINTS: (f64, f64) = (1.0, 200.0);
pub const CLUSTER_SIZE_POINTS: (f64, f64) = (4.0, 100.0);

/// Points drawn near one another on the page as one symbol, the number of them written on it, as
/// QGIS's point cluster renderer draws them: in the layer's order, a point joins the cluster
/// whose first point lies within `distance` of it across and down (the nearest by the cluster's
/// middle, if more than one does), else it starts one. A cluster of one point draws that point
/// with the layer's own symbol, its label and diagram; a cluster of more draws its symbol at the
/// middle of its points. They are worked out again for every frame, so they follow the zoom.
/// Identify and selection reach the points themselves.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cluster {
    /// How far apart, in points on the page ([`CLUSTER_DISTANCE_POINTS`]).
    pub distance: f64,
    /// The symbol's size, a circle's diameter in points ([`CLUSTER_SIZE_POINTS`]).
    pub size: f64,
    /// The symbol's fill; None: its points' own colour where they all have one, else the
    /// layer's first symbol's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<crate::Rgba>,
    /// Its outline, half a point wide.
    #[serde(default = "cluster_outline")]
    pub outline: crate::Rgba,
    /// The colour the number of its points is written in, at four fifths of its size; None: no
    /// number.
    #[serde(default = "cluster_count")]
    pub count: Option<crate::Rgba>,
}

fn cluster_outline() -> crate::Rgba {
    crate::Rgba::rgb(35, 35, 35)
}

fn cluster_count() -> Option<crate::Rgba> {
    Some(crate::Rgba::rgb(255, 255, 255))
}

impl Default for Cluster {
    /// QGIS 4.4.0's: 3 millimetres apart; a circle of 4 millimetres, outlined dark grey, its
    /// number in white.
    fn default() -> Self {
        Cluster { distance: 3.0 * MM, size: 4.0 * MM, fill: None, outline: cluster_outline(), count: cluster_count() }
    }
}

impl Cluster {
    /// Why the settings can't be drawn, if they can't: a distance or a size outside its range.
    pub fn check(&self) -> Result<(), String> {
        let within = |v: f64, (lo, hi): (f64, f64)| v.is_finite() && (lo..=hi).contains(&v);
        if !within(self.distance, CLUSTER_DISTANCE_POINTS) {
            let (lo, hi) = CLUSTER_DISTANCE_POINTS;
            return Err(format!("distance is {lo} to {hi} points"));
        }
        if !within(self.size, CLUSTER_SIZE_POINTS) {
            let (lo, hi) = CLUSTER_SIZE_POINTS;
            return Err(format!("symbolSize is {lo} to {hi} points"));
        }
        Ok(())
    }

    /// The distance and size drawn: the saved ones held to their ranges (a file edited by hand
    /// may hold any number; not a number: the default).
    pub fn drawn(&self) -> (f64, f64) {
        let d = Cluster::default();
        let hold = |v: f64, (lo, hi): (f64, f64), or: f64| if v.is_finite() { v.clamp(lo, hi) } else { or };
        (hold(self.distance, CLUSTER_DISTANCE_POINTS, d.distance), hold(self.size, CLUSTER_SIZE_POINTS, d.size))
    }
}

/// How wide a displaced group's ring or grid lines are at most, its gap and its centre symbol at
/// most, in points.
pub const DISPLACEMENT_RING_WIDTH_POINTS: f64 = 20.0;
pub const DISPLACEMENT_GAP_POINTS: f64 = 100.0;
pub const DISPLACEMENT_CENTRE_POINTS: f64 = 100.0;

/// Points near one another on the page drawn apart, as QGIS's point displacement renderer draws
/// them: grouped as [`Cluster`] groups them, each point of a group of more than one is drawn with
/// its own symbol at its place around the group's middle ([`displaced_layout`]), over a ring
/// (or, on a grid, lines joining the places) and a centre symbol at the middle. A point with no
/// other near it is drawn where it is. Worked out again for every frame, so they follow the zoom.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Displacement {
    /// How far apart, in points on the page ([`CLUSTER_DISTANCE_POINTS`]).
    pub distance: f64,
    /// How a group's points are placed around its middle.
    #[serde(default)]
    pub placement: Placement,
    /// The ring's (on a grid, the lines') colour; None: none drawn.
    #[serde(default = "ring_colour")]
    pub ring: Option<crate::Rgba>,
    /// The ring's width in points.
    #[serde(default = "ring_width")]
    pub ring_width: f64,
    /// Points more between the middle and the ring, or between a grid's places, in points.
    #[serde(default)]
    pub gap: f64,
    /// The centre symbol's fill, a circle outlined in `centre_outline`; None: no centre symbol (nor
    /// room kept for one).
    #[serde(default = "centre_fill")]
    pub centre: Option<crate::Rgba>,
    /// The centre symbol's diameter in points.
    #[serde(default = "centre_size")]
    pub centre_size: f64,
    /// The centre symbol's outline colour (dark grey by default); None: no outline. A centre clear
    /// and with no outline draws nothing but keeps its room, as QGIS's clear centre symbol does.
    /// Written only when not the default.
    #[serde(default = "centre_outline", skip_serializing_if = "is_centre_outline")]
    pub centre_outline: Option<crate::Rgba>,
}

/// How a displaced group's points are placed around its middle ([`displaced_layout`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Placement {
    /// On one ring, wide enough for them all.
    #[default]
    Ring,
    /// On rings around the centre symbol, each holding as many as fit.
    Rings,
    /// On a grid around the middle, row by row.
    Grid,
}

impl Placement {
    /// Its name in commands and projects.
    pub fn code(self) -> &'static str {
        match self {
            Placement::Ring => "ring",
            Placement::Rings => "rings",
            Placement::Grid => "grid",
        }
    }
}

fn ring_colour() -> Option<crate::Rgba> {
    Some(crate::Rgba::rgb(125, 125, 125))
}

fn ring_width() -> f64 {
    0.4 * MM
}

fn centre_fill() -> Option<crate::Rgba> {
    Some(crate::Rgba::rgb(255, 0, 0))
}

fn centre_size() -> f64 {
    2.0 * MM
}

/// QGIS's default centre symbol's outline, dark grey.
pub const CENTRE_OUTLINE: crate::Rgba = crate::Rgba::rgb(35, 35, 35);

fn centre_outline() -> Option<crate::Rgba> {
    Some(CENTRE_OUTLINE)
}

fn is_centre_outline(o: &Option<crate::Rgba>) -> bool {
    *o == centre_outline()
}

impl Default for Displacement {
    /// QGIS 4.4.0's: 3 millimetres apart, on a ring 0.4 millimetres wide in grey, with no gap, and
    /// a red centre circle of 2 millimetres.
    fn default() -> Self {
        Displacement {
            distance: Cluster::default().distance,
            placement: Placement::Ring,
            ring: ring_colour(),
            ring_width: ring_width(),
            gap: 0.0,
            centre: centre_fill(),
            centre_size: centre_size(),
            centre_outline: centre_outline(),
        }
    }
}

impl Displacement {
    /// Why the settings can't be drawn, if they can't: a number outside its range.
    pub fn check(&self) -> Result<(), String> {
        let within = |v: f64, (lo, hi): (f64, f64)| v.is_finite() && (lo..=hi).contains(&v);
        let (lo, hi) = CLUSTER_DISTANCE_POINTS;
        if !within(self.distance, CLUSTER_DISTANCE_POINTS) {
            return Err(format!("distance is {lo} to {hi} points"));
        }
        if !within(self.ring_width, (0.0, DISPLACEMENT_RING_WIDTH_POINTS)) {
            return Err(format!("ringWidth is 0 to {DISPLACEMENT_RING_WIDTH_POINTS} points"));
        }
        if !within(self.gap, (0.0, DISPLACEMENT_GAP_POINTS)) {
            return Err(format!("gap is 0 to {DISPLACEMENT_GAP_POINTS} points"));
        }
        if !within(self.centre_size, (0.0, DISPLACEMENT_CENTRE_POINTS)) {
            return Err(format!("centerSize is 0 to {DISPLACEMENT_CENTRE_POINTS} points"));
        }
        Ok(())
    }

    /// The numbers drawn, held to their ranges (a file edited by hand may hold any; not a
    /// number: the default): distance, ring width, gap and centre size, in points.
    pub fn drawn(&self) -> (f64, f64, f64, f64) {
        let d = Displacement::default();
        let hold = |v: f64, (lo, hi): (f64, f64), or: f64| if v.is_finite() { v.clamp(lo, hi) } else { or };
        (
            hold(self.distance, CLUSTER_DISTANCE_POINTS, d.distance),
            hold(self.ring_width, (0.0, DISPLACEMENT_RING_WIDTH_POINTS), d.ring_width),
            hold(self.gap, (0.0, DISPLACEMENT_GAP_POINTS), d.gap),
            hold(self.centre_size, (0.0, DISPLACEMENT_CENTRE_POINTS), d.centre_size),
        )
    }

    /// The centre symbol's size drawn: none without a centre symbol.
    pub fn drawn_centre(&self) -> f64 {
        if self.centre.is_some() { self.drawn().3 } else { 0.0 }
    }
}

/// Where a displaced group's points are drawn, as QGIS 4.4.0 places them (measured, not copied):
/// each point's offset from the group's middle in points, across and down the page, in the
/// group's order; and what joins them, a ring of a radius or a grid's lines between places.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplacedLayout {
    pub offsets: Vec<(f64, f64)>,
    /// The ring's radius in points (the outermost ring's for [`Placement::Rings`]).
    pub ring: Option<f64>,
    /// A grid's lines, each joining two places by their index in `offsets`.
    pub lines: Vec<(usize, usize)>,
}

/// How far from a group's middle, in points, any of its `n` symbols (none wider than `side`) can
/// reach in [`displaced_layout`] by `placement`: a bound close to it, cheap enough to leave a
/// group off the picture out before laying it out.
pub fn displaced_reach(n: usize, side: f64, centre: f64, gap: f64, placement: Placement) -> f64 {
    let d = side * std::f64::consts::SQRT_2;
    let n = n as f64;
    // Rings hold more the farther out they are, so no more than √n + 2 are needed; a grid has
    // about √n rows and columns.
    let steps = n.sqrt().ceil() + 2.0;
    let far = match placement {
        Placement::Ring => (d / 2.0).max(n * d / std::f64::consts::TAU) + gap,
        Placement::Rings => centre + d / 2.0 + steps * (d + gap),
        Placement::Grid => steps * (side + centre / 2.0 + gap) * std::f64::consts::SQRT_2,
    };
    far + d / 2.0
}

/// The layout of a group of `n` points displaced by `placement`: `side` is the largest of the
/// group's symbols across (points), `centre` the centre symbol's size (0 when none), `gap` the
/// points more between places. With `d` a symbol's diagonal (`side` × √2):
///
/// - on a ring, of radius the larger of `d / 2` and `n d / 2π`, plus `gap`, the first point below
///   the middle and the others in turn counter-clockwise on the page;
/// - on rings, the first `d / 2` plus the centre's diagonal over two from the middle, each further
///   one `d` out, the k-th `k` gaps more, each holding as many as fit `d` apart along it;
/// - on a grid of cells `side` plus half the centre plus `gap` across, filled row by row from the
///   top left, as many columns as rows (one fewer when the last row would hold fewer than one
///   whole row) and centred on the middle by its columns.
pub fn displaced_layout(n: usize, side: f64, centre: f64, gap: f64, placement: Placement) -> DisplacedLayout {
    let d = side * std::f64::consts::SQRT_2;
    let around = |r: f64, m: usize| {
        (0..m).map(move |i| {
            let a = std::f64::consts::TAU * i as f64 / m as f64;
            (r * a.sin(), r * a.cos())
        })
    };
    if n < 2 {
        return DisplacedLayout { offsets: vec![(0.0, 0.0); n], ring: None, lines: Vec::new() };
    }
    match placement {
        Placement::Ring => {
            let r = (d / 2.0).max(n as f64 * d / std::f64::consts::TAU) + gap;
            DisplacedLayout { offsets: around(r, n).collect(), ring: Some(r), lines: Vec::new() }
        }
        Placement::Rings => {
            let first = centre * std::f64::consts::SQRT_2 / 2.0 + d / 2.0;
            let (mut offsets, mut ring, mut k) = (Vec::with_capacity(n), 0.0, 1usize);
            while offsets.len() < n {
                let r = (first + (k - 1) as f64 * d + k as f64 * gap).max(0.0);
                let fit = if d > 0.0 { (std::f64::consts::TAU * r / d).floor().max(1.0) as usize } else { n };
                let m = fit.min(n - offsets.len());
                offsets.extend(around(r, m));
                ring = r;
                k += 1;
            }
            DisplacedLayout { offsets, ring: Some(ring), lines: Vec::new() }
        }
        Placement::Grid => {
            let g = (n as f64).sqrt().ceil() as usize;
            let cols = if n - (g - 1) * (g - 1) < g { g - 1 } else { g }.max(1);
            let cell = side + centre / 2.0 + gap;
            let origin = -((cols - 1) as f64) / 2.0 * cell;
            let offsets: Vec<(f64, f64)> = (0..n).map(|i| (origin + (i % cols) as f64 * cell, origin + (i / cols) as f64 * cell)).collect();
            let mut lines = Vec::new();
            for i in 0..n {
                if i % cols + 1 < cols && i + 1 < n {
                    lines.push((i, i + 1));
                }
                if i + cols < n {
                    lines.push((i, i + cols));
                }
            }
            DisplacedLayout { offsets, ring: None, lines }
        }
    }
}

/// Points grouped into clusters as QGIS's point cluster renderer groups them, in a plane of any
/// unit (a map's coordinates, or a picture's pixels): in the order they are added, a point joins
/// the cluster whose first point lies within the distance of it across and down, the one whose
/// middle is nearest when more do, else it starts one. The drawing ([`Cluster`]) and the map's
/// hit tests ([`crate::Map::hits_at`], [`crate::Map::hits_in`]) group with it alike.
pub struct ClusterGrouping {
    distance: f64,
    groups: Vec<ClusterAt>,
    /// The last cluster started in each cell (cells `distance` across, by their first point),
    /// and by cluster the one started before it in its cell: a chain per cell, with no list of
    /// its own to hold.
    cells: std::collections::HashMap<(i64, i64), usize, CellHash>,
    before: Vec<usize>,
}

/// Hashes a cell's two indices with a multiply and a turn each, as FxHash does, from a seed
/// drawn for each grouping: grouping looks up nine cells a point, every frame, and the standard
/// hasher takes most of that time. The seed keeps a file's coordinates from being placed so
/// that their cells collide, which would make the grouping quadratic.
pub struct CellHash {
    seed: u64,
}

impl Default for CellHash {
    fn default() -> Self {
        use std::hash::{BuildHasher, Hasher};
        CellHash { seed: std::collections::hash_map::RandomState::new().build_hasher().finish() }
    }
}

impl std::hash::BuildHasher for CellHash {
    type Hasher = CellHasher;

    fn build_hasher(&self) -> CellHasher {
        CellHasher(self.seed)
    }
}

/// The hasher of [`CellHash`].
pub struct CellHasher(u64);

impl std::hash::Hasher for CellHasher {
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.write_u64(u64::from(*b));
        }
    }

    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }

    fn write_i64(&mut self, v: i64) {
        self.write_u64(v as u64);
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

/// A cluster's first point, the sum of its points and how many it has.
#[derive(Clone, Copy, Debug)]
pub struct ClusterAt {
    pub first: (f64, f64),
    pub sum: (f64, f64),
    pub count: u32,
}

impl ClusterAt {
    /// The middle of its points, where its symbol is drawn.
    pub fn middle(&self) -> (f64, f64) {
        let n = self.count.max(1) as f64;
        (self.sum.0 / n, self.sum.1 / n)
    }
}

impl ClusterGrouping {
    /// Grouping at `distance` in the plane's unit (held above 0).
    pub fn new(distance: f64) -> Self {
        let distance = if distance.is_finite() && distance > 0.0 { distance } else { f64::MIN_POSITIVE };
        ClusterGrouping { distance, groups: Vec::new(), cells: Default::default(), before: Vec::new() }
    }

    /// Adds a point: the cluster it went to, or None for one with no place.
    pub fn add(&mut self, x: f64, y: f64) -> Option<usize> {
        self.join(x, y, true)
    }

    /// Adds a point as [`add`](Self::add) does, but when `may_start` is false only to a cluster
    /// there is: None for one that would start its own, which is left out of the grouping.
    pub fn join(&mut self, x: f64, y: f64, may_start: bool) -> Option<usize> {
        if !(x.is_finite() && y.is_finite()) {
            return None;
        }
        let d = self.distance;
        // Held a step inside i64's range, so that a cell's neighbours exist (a far coordinate saturates).
        let cell = |v: f64| ((v / d).floor() as i64).clamp(i64::MIN + 1, i64::MAX - 1);
        let (cx, cy) = (cell(x), cell(y));
        let mut best: Option<(f64, usize)> = None;
        for i in cx - 1..=cx + 1 {
            for j in cy - 1..=cy + 1 {
                let mut at = self.cells.get(&(i, j)).copied();
                while let Some(k) = at {
                    at = self.before.get(k).copied().filter(|b| *b != usize::MAX);
                    let Some(g) = self.groups.get(k) else { break };
                    if (g.first.0 - x).abs() > d || (g.first.1 - y).abs() > d {
                        continue;
                    }
                    let (mx, my) = g.middle();
                    let dist = (mx - x).powi(2) + (my - y).powi(2);
                    if best.is_none_or(|(b, _)| dist < b) {
                        best = Some((dist, k));
                    }
                }
            }
        }
        if best.is_none() && !may_start {
            return None;
        }
        Some(match best {
            Some((_, k)) => {
                if let Some(g) = self.groups.get_mut(k) {
                    g.sum = (g.sum.0 + x, g.sum.1 + y);
                    g.count = g.count.saturating_add(1);
                }
                k
            }
            None => {
                let k = self.groups.len();
                self.groups.push(ClusterAt { first: (x, y), sum: (x, y), count: 1 });
                self.before.push(self.cells.insert((cx, cy), k).unwrap_or(usize::MAX));
                k
            }
        })
    }

    /// The clusters, in the order they were started.
    pub fn groups(&self) -> &[ClusterAt] {
        &self.groups
    }
}

/// The point a feature is clustered by: a point's own, or a multipoint's one point; none for a
/// multipoint of several or another shape, which is drawn as it is.
pub fn cluster_point(g: &rustgis_data::Geometry) -> Option<rustgis_data::Coord> {
    match g {
        rustgis_data::Geometry::Point(c) => Some(*c),
        rustgis_data::Geometry::MultiPoint(v) if v.len() == 1 => v.first().copied(),
        // A multipoint of several points is drawn as it is: one place for all would hide those
        // apart from the others under a cluster's circle.
        _ => None,
    }
}

/// The share of a heat map's densities, from none up, whose colours fade in from clear: a density
/// `t` of the ramp is drawn with its colour's alpha times `t / HEAT_FADE` below it.
pub const HEAT_FADE: f64 = 0.2;

/// A counted point bin's colour at its share `t` (0 to 1) of the largest bin, as the map and its
/// legends draw it: the Ember ramp from its first distinct shade to its high end.
pub fn bin_colour(t: f64) -> crate::Rgba {
    crate::Ramp::Ember.at(0.15 + 0.85 * t.clamp(0.0, 1.0)).with_alpha(210)
}

/// The heat map's colour at a density `t` (0 to 1) of `ramp`, as it is drawn: the ramp's colour,
/// faded in from clear below [`HEAT_FADE`].
pub fn heat_colour(ramp: &crate::Ramp, t: f64) -> crate::Rgba {
    let c = ramp.at(t);
    c.with_alpha((f64::from(c.a()) * (t / HEAT_FADE).clamp(0.0, 1.0)).round() as u8)
}

/// The smallest and largest heat map radius in points, and in metres.
pub const HEAT_RADIUS_POINTS: (f64, f64) = (1.0, 200.0);
pub const HEAT_RADIUS_METRES: (f64, f64) = (0.01, 1_000_000.0);

/// A heat map: each point spreads its weight over a disc of `radius` with a quartic (biweight)
/// kernel, `(1 - (d/r)²)²`, as QGIS's heat map renderer does; the sum at each pixel is coloured on
/// `ramp` from 0 to `max`, the low end fading to transparent so what is beneath shows through.
/// It is worked out again for every frame at the view's resolution, so it follows the zoom.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HeatMap {
    /// The kernel's radius, in points on the page ([`HEAT_RADIUS_POINTS`]), or in metres on the
    /// ground with `metres` ([`HEAT_RADIUS_METRES`]).
    pub radius: f64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub metres: bool,
    /// Each point's weight: a numeric field's name or an expression in the language of
    /// [`rustgis_data::query`]; a point whose weight is no number, or below 0, adds nothing.
    /// None: 1 for every point. An expression is worked out again on every frame, as the heat is,
    /// for each point within a radius of the view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<String>,
    /// The density drawn at the ramp's end; None: the densest pixel of the frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    #[serde(default = "heat_ramp")]
    pub ramp: crate::Ramp,
}

fn heat_ramp() -> crate::Ramp {
    crate::Ramp::Inferno
}

impl Default for HeatMap {
    fn default() -> Self {
        HeatMap { radius: 20.0, metres: false, weight: None, max: None, ramp: heat_ramp() }
    }
}

impl HeatMap {
    /// Why the settings can't be drawn, if they can't: a radius outside its range, or a maximum
    /// that isn't a number above 0.
    pub fn check(&self) -> Result<(), String> {
        let (lo, hi) = if self.metres { HEAT_RADIUS_METRES } else { HEAT_RADIUS_POINTS };
        if !(self.radius.is_finite() && (lo..=hi).contains(&self.radius)) {
            let unit = if self.metres { "metres" } else { "points" };
            return Err(format!("radius is {lo} to {hi} {unit}"));
        }
        if self.max.is_some_and(|m| !(m.is_finite() && m > 0.0)) {
            return Err("max is a number above 0, or null for the densest pixel of the view".into());
        }
        Ok(())
    }

    /// The radius drawn: the saved one held to its range (a file edited by hand may hold any
    /// number; not a number: the default), as [`HeatMap::check`] would have it.
    pub fn drawn_radius(&self) -> f64 {
        let (lo, hi) = if self.metres { HEAT_RADIUS_METRES } else { HEAT_RADIUS_POINTS };
        if self.radius.is_finite() {
            self.radius.clamp(lo, hi)
        } else if self.metres {
            1000.0
        } else {
            HeatMap::default().radius
        }
    }

    /// The maximum drawn: the saved one when it is a number above 0, else the densest place.
    pub fn drawn_max(&self) -> Option<f64> {
        self.max.filter(|m| m.is_finite() && *m > 0.0)
    }

    /// The label a legend's colour bar has at its high end for the fixed maximum it is drawn
    /// with ([`HeatMap::drawn_max`]); none for the densest place. From 1 up it has a class bound's
    /// form; below 1 it is written in full, and one too small or too large with an exponent.
    pub fn max_label(&self) -> Option<String> {
        let label = |m: f64| match m {
            // Below 1, two places would round it: 0.014 as "0.01".
            m if (1e-6..1.0).contains(&m) => format!("{m}"),
            m if (1.0..1e15).contains(&m) => crate::symbology::fmt_num(m),
            m => format!("{m:e}"),
        };
        self.drawn_max().map(label)
    }

    /// The kernel's value at `d2`, the squared distance over the squared radius: 1 at the
    /// centre, 0 from the radius on.
    pub fn kernel(d2: f32) -> f32 {
        if d2 >= 1.0 {
            0.0
        } else {
            let k = 1.0 - d2;
            k * k
        }
    }
}

/// How polygons rise above the map, drawn as an oblique 2.5D view.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Extrusion {
    /// Height in metres from this field, else `height`.
    #[serde(default)]
    pub field: Option<String>,
    #[serde(default)]
    pub height: f64,
    /// Heights are multiplied by this.
    #[serde(default = "one")]
    pub factor: f64,
    /// Walls facing away from the viewer aren't drawn.
    #[serde(default = "yes")]
    pub face_culling: bool,
    /// Walls are shaded by the way they face the light.
    #[serde(default = "yes")]
    pub lighting: bool,
    /// Extruded shapes cast a shadow on the map.
    #[serde(default)]
    pub shadows: bool,
    /// Base in metres from this field, else `base`: walls rise from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_field: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub base: f64,
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

/// The columns of a dataset an extrusion reads, found once per layer.
#[derive(Clone, Copy, Debug, Default)]
pub struct ExtrusionColumns {
    pub height: Option<usize>,
    pub base: Option<usize>,
}

impl Default for Extrusion {
    fn default() -> Self {
        Self { field: None, height: 0.0, factor: 1.0, face_culling: true, lighting: true, shadows: false, base_field: None, base: 0.0 }
    }
}

impl Extrusion {
    /// The columns of `ds` this extrusion reads; find them once, then use `metres_at`.
    pub fn columns(&self, ds: &rustgis_data::Dataset) -> ExtrusionColumns {
        ExtrusionColumns {
            height: self.field.as_deref().and_then(|f| ds.field_index(f)),
            base: self.base_field.as_deref().and_then(|f| ds.field_index(f)),
        }
    }

    /// How high (metres) feature `row` of `ds` is extruded, with its columns `c` found already:
    /// its height field, else `height`, times `factor`.
    pub fn metres_at(&self, ds: &rustgis_data::Dataset, row: usize, c: ExtrusionColumns) -> f64 {
        c.height.and_then(|i| ds.value(row, i).as_f64()).filter(|v| v.is_finite()).unwrap_or(self.height) * self.factor
    }

    /// How high (metres) the walls of feature `row` of `ds` start: its base field, else `base`
    /// when the value is no number (empty, or text that isn't one), like the height; times
    /// `factor`, with its columns `c` found already. The result is 0 when it is no finite number
    /// or negative.
    pub fn base_metres_at(&self, ds: &rustgis_data::Dataset, row: usize, c: ExtrusionColumns) -> f64 {
        let b = c.base.and_then(|i| ds.value(row, i).as_f64()).filter(|v| v.is_finite()).unwrap_or(self.base) * self.factor;
        if b.is_finite() && b > 0.0 { b } else { 0.0 }
    }
}

fn one() -> f64 {
    1.0
}

fn yes() -> bool {
    true
}

#[cfg(test)]
mod value_mask_tests {
    use super::ValueMask;

    fn mask(min: Option<f64>, max: Option<f64>, inside: bool, feather: f64) -> ValueMask {
        ValueMask { raster: "slope".into(), min, max, inside, feather }
    }

    #[test]
    fn a_layer_fades_out_a_feather_past_either_end() {
        let m = mask(Some(20.0), Some(40.0), true, 5.0);
        let shares = [10.0, 15.0, 17.5, 20.0, 30.0, 40.0, 42.5, 45.0, 50.0].map(|v| m.share(v));
        assert_eq!(shares, [0.0, 0.0, 0.5, 1.0, 1.0, 1.0, 0.5, 0.0, 0.0]);
        let outside = ValueMask { inside: false, ..m.clone() };
        assert_eq!([17.5, 30.0, 50.0].map(|v| outside.share(v)), [0.5, 0.0, 1.0], "the reverse outside");
        let cut = mask(Some(25.0), None, true, 0.0);
        assert_eq!([24.999, 25.0, 1e9].map(|v| cut.share(v)), [0.0, 1.0, 1.0], "no feather: cut at the end, the other open");
        for m in [m, outside, cut, mask(None, None, false, 0.0)] {
            assert_eq!(m.share(f64::NAN), 0.0, "no value hides the layer either way");
        }
    }

    #[test]
    fn a_saved_value_mask_reads_back_and_its_defaults_are_inside_with_no_feather() {
        let m = mask(Some(300.0), None, false, 50.0);
        assert_eq!(serde_json::from_str::<ValueMask>(&serde_json::to_string(&m).unwrap()).unwrap(), m);
        let plain: ValueMask = serde_json::from_str(r#"{"raster":"dem"}"#).unwrap();
        assert_eq!(plain, ValueMask { raster: "dem".into(), min: None, max: None, inside: true, feather: 0.0 });
    }
}

#[cfg(test)]
mod extrusion_tests {
    use super::*;
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value};

    fn rows(values: Vec<Value>) -> Dataset {
        let mut ds = Dataset::new("b", GeometryType::Polygon, vec![Field::new("b", FieldType::Double)]);
        for v in values {
            ds.push(None, vec![v]);
        }
        ds
    }

    #[test]
    fn a_base_comes_from_its_field_else_the_constant_times_the_factor() {
        let ds = rows(vec![Value::Float(10.0), Value::Null, Value::Text("4".into())]);
        let x = Extrusion { base_field: Some("b".into()), base: 3.0, factor: 2.0, ..Extrusion::default() };
        assert_eq!(x.base_metres_at(&ds, 0, x.columns(&ds)), 20.0, "from the field, with the factor");
        assert_eq!(x.base_metres_at(&ds, 1, x.columns(&ds)), 6.0, "no value: the constant, with the factor");
        assert_eq!(x.base_metres_at(&ds, 2, x.columns(&ds)), 8.0, "a number in text");
        let constant = Extrusion { base: 5.0, ..Extrusion::default() };
        assert_eq!(constant.base_metres_at(&ds, 0, constant.columns(&ds)), 5.0, "no field: the constant");
        let unknown = Extrusion { base_field: Some("nope".into()), base: 5.0, ..Extrusion::default() };
        assert_eq!(unknown.base_metres_at(&ds, 0, unknown.columns(&ds)), 5.0, "a field the layer lacks: the constant");
        assert_eq!(
            {
                let none = Extrusion::default();
                none.base_metres_at(&ds, 0, none.columns(&ds))
            },
            0.0,
            "no base: the ground"
        );
    }

    #[test]
    fn a_base_that_is_no_number_or_is_negative_is_the_ground() {
        let ds = rows(vec![Value::Text("tall".into()), Value::Float(f64::NAN), Value::Null, Value::Float(-4.0)]);
        let x = Extrusion { base_field: Some("b".into()), ..Extrusion::default() };
        for row in 0..4 {
            assert_eq!(x.base_metres_at(&ds, row, x.columns(&ds)), 0.0, "row {row}");
        }
        for (base, factor) in [(-1.0, 1.0), (f64::NAN, 1.0), (f64::INFINITY, 1.0), (5.0, -1.0), (5.0, f64::NAN)] {
            let x = Extrusion { base, factor, ..Extrusion::default() };
            assert_eq!(x.base_metres_at(&ds, 0, x.columns(&ds)), 0.0, "base {base}, factor {factor}");
        }
    }

    #[test]
    fn a_saved_extrusion_keeps_its_base_and_an_older_one_has_none() {
        let x = Extrusion { height: 30.0, base_field: Some("floor".into()), base: 12.5, ..Extrusion::default() };
        let back: Extrusion = serde_json::from_str(&serde_json::to_string(&x).unwrap()).unwrap();
        assert_eq!(back, x);
        let plain = serde_json::to_string(&Extrusion::default()).unwrap();
        assert!(!plain.contains("base"), "no base, no keys: {plain}");
        let old: Extrusion =
            serde_json::from_str(r#"{"field":"h","height":5.0,"factor":2.0,"face_culling":true,"lighting":false}"#).unwrap();
        assert_eq!((old.base_field, old.base), (None, 0.0));
        assert_eq!((old.field.as_deref(), old.height, old.factor, old.lighting), (Some("h"), 5.0, 2.0, false));
    }
}

/// The displaced layouts against QGIS 4.4.0's, measured on its renders at 96 dpi of points with
/// 4 mm symbols and a 2 mm centre symbol (`QgsPointDisplacementRenderer`; offsets as pixels
/// across and down, each the centre of its symbol's pixels).
#[cfg(test)]
mod displaced_layout_tests {
    use super::*;

    /// Pixels at 96 dpi to points (1/96 inch).
    const PX: f64 = 1.0;

    fn check(placement: Placement, gap_mm: f64, measured: &[(f64, f64)]) {
        let l = displaced_layout(measured.len(), 4.0 * MM, 2.0 * MM, gap_mm * MM, placement);
        for (i, ((x, y), (mx, my))) in l.offsets.iter().zip(measured).enumerate() {
            // A blob's centre sits half a pixel up and left of the place, and pixels are whole.
            let (mx, my) = ((mx + 0.5) * PX, (my + 0.5) * PX);
            assert!((x - mx).abs() < 0.9 && (y - my).abs() < 0.9, "{placement:?} {i}: ({x:.2}, {y:.2}) against QGIS's ({mx:.2}, {my:.2})");
        }
    }

    #[test]
    fn a_ring_places_as_qgis() {
        check(Placement::Ring, 0.0, &[(-0.5, 10.5), (8.5, -5.5), (-9.5, -5.5)]);
        check(Placement::Ring, 0.0, &[(-0.5, 16.5), (15.5, 4.5), (9.5, -14.5), (-10.5, -14.5), (-16.5, 4.5)]);
        check(Placement::Ring, 2.0, &[(-0.5, 24.5), (22.5, 7.5), (14.5, -20.5), (-14.6, -20.4), (-23.5, 7.5)]);
        let l = displaced_layout(5, 4.0 * MM, 2.0 * MM, 0.0, Placement::Ring);
        assert!((l.ring.unwrap() - 17.0 * PX).abs() < 0.5, "{l:?}");
    }

    #[test]
    fn rings_place_as_qgis() {
        let eight = [(-0.5, 15.5), (15.5, -0.5), (-0.5, -16.5), (-16.5, -0.5), (-0.5, 36.5), (37.5, -0.5), (-0.5, -37.5), (-37.5, -0.5)];
        check(Placement::Rings, 0.0, &eight);
        let gapped = [(-0.5, 23.5), (20.5, 11.5), (20.5, -12.5), (-0.5, -24.5), (-20.5, -12.5), (-20.5, 11.5), (-0.5, 52.5), (-0.5, -53.5)];
        check(Placement::Rings, 2.0, &gapped);
    }

    #[test]
    fn no_place_reaches_past_the_bound() {
        for placement in [Placement::Ring, Placement::Rings, Placement::Grid] {
            for n in [2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 16, 17, 25, 26, 40, 101, 500, 5000] {
                for (side, centre, gap) in [(11.3, 5.7, 0.0), (4.0, 0.0, 20.0), (40.0, 100.0, 3.0), (0.0, 0.0, 0.0)] {
                    let l = displaced_layout(n, side, centre, gap, placement);
                    let far = l.offsets.iter().map(|(x, y)| x.hypot(*y)).fold(l.ring.unwrap_or(0.0), f64::max) + side / 2.0;
                    assert!(far <= displaced_reach(n, side, centre, gap, placement), "{placement:?} {n} {side} {centre} {gap}: {far}");
                }
            }
        }
    }

    #[test]
    fn a_grid_places_as_qgis() {
        check(Placement::Grid, 0.0, &[(-0.5, -0.5), (-0.5, 18.5)]);
        check(Placement::Grid, 0.0, &[(-9.5, -9.5), (8.5, -9.5), (-9.5, 8.5)]);
        check(Placement::Grid, 0.0, &[(-9.5, -9.5), (8.5, -9.5), (-9.5, 8.5), (8.5, 8.5), (-9.5, 27.5)]);
        let seven = [(-19.5, -19.5), (-0.5, -19.5), (18.5, -19.5), (-19.5, -0.5), (-0.5, -0.5), (18.5, -0.5), (-19.5, 18.5)];
        check(Placement::Grid, 0.0, &seven);
        check(Placement::Grid, 2.0, &[(-13.5, -13.5), (12.5, -13.5), (-13.5, 12.5), (12.5, 12.5), (-13.5, 38.5)]);
        // Its lines join neighbours across and down, as QGIS draws them.
        let l = displaced_layout(7, 4.0 * MM, 2.0 * MM, 0.0, Placement::Grid);
        assert_eq!(l.lines, vec![(0, 1), (0, 3), (1, 2), (1, 4), (2, 5), (3, 4), (3, 6), (4, 5)]);
    }
}

#[cfg(test)]
mod heat_label_tests {
    use super::HeatMap;

    #[test]
    fn a_fixed_maximum_is_labelled_as_it_is_drawn() {
        let label = |max: f64| HeatMap { max: Some(max), ..HeatMap::default() }.max_label();
        for (max, said) in [
            (10.0, "10"),
            (10.5, "10.50"),
            (0.01, "0.01"),
            (0.014, "0.014"),
            (12345.0, "12K"),
            (0.001, "0.001"),
            (1e-9, "1e-9"),
            (1e30, "1e30"),
        ] {
            assert_eq!(label(max).as_deref(), Some(said), "{max}");
        }
        // Not drawn with: the densest place is.
        for max in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(label(max), None, "{max}");
        }
        assert_eq!(HeatMap::default().max_label(), None);
    }
}
