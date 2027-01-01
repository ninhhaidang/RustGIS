//! View settings: post-processing effects (illumination, weather, visual and camera effects,
//! colour adjustments), colour vision simulation, scene drawing mode, view clipping, display
//! quality, and on-screen navigation aids.

use serde::{Deserialize, Serialize};

use crate::color::Rgba;

/// Weather drawn over the map.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Weather {
    #[default]
    None,
    Haze,
    Fog,
    Rain,
    Snow,
}

/// Simulated colour vision deficiency.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorVision {
    #[default]
    Normal,
    Protanopia,
    Deuteranopia,
    Tritanopia,
    Achromatopsia,
}

impl ColorVision {
    pub const ALL: [ColorVision; 5] =
        [ColorVision::Normal, ColorVision::Protanopia, ColorVision::Deuteranopia, ColorVision::Tritanopia, ColorVision::Achromatopsia];
    pub fn code(self) -> &'static str {
        match self {
            ColorVision::Normal => "normal",
            ColorVision::Protanopia => "protanopia",
            ColorVision::Deuteranopia => "deuteranopia",
            ColorVision::Tritanopia => "tritanopia",
            ColorVision::Achromatopsia => "achromatopsia",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            ColorVision::Normal => "Normal vision",
            ColorVision::Protanopia => "Protanopia (no red)",
            ColorVision::Deuteranopia => "Deuteranopia (no green)",
            ColorVision::Tritanopia => "Tritanopia (no blue)",
            ColorVision::Achromatopsia => "Achromatopsia (no colour)",
        }
    }
    pub fn from_code(s: &str) -> Option<ColorVision> {
        ColorVision::ALL.into_iter().find(|c| c.code().eq_ignore_ascii_case(s.trim()))
    }
    /// An opaque colour as someone with it sees it: what [`Self::matrix`] makes of it, as the
    /// simulated map is drawn.
    pub fn simulate(self, c: Rgba) -> Rgba {
        let Some(matrix) = self.matrix() else { return c };
        let [r, g, b] = c.linear();
        let seen = matrix.map(|row| f64::from(row[0]) * r + f64::from(row[1]) * g + f64::from(row[2]) * b);
        Rgba::from_linear(seen).with_alpha(c.a())
    }
    /// The colour matrix (linear RGB) simulating it.
    pub fn matrix(self) -> Option<[[f32; 3]; 3]> {
        // Machado, Oliveira and Fernandes (2009), severity 1.0.
        match self {
            ColorVision::Normal => None,
            ColorVision::Protanopia => {
                Some([[0.152_286, 1.052_583, -0.204_868], [0.114_503, 0.786_281, 0.099_216], [-0.003_882, -0.048_116, 1.051_998]])
            }
            ColorVision::Deuteranopia => {
                Some([[0.367_322, 0.860_646, -0.227_968], [0.280_085, 0.672_501, 0.047_413], [-0.011_820, 0.042_940, 0.968_881]])
            }
            ColorVision::Tritanopia => {
                Some([[1.255_528, -0.076_749, -0.178_779], [-0.078_411, 0.930_809, 0.147_602], [0.004_733, 0.691_367, 0.303_900]])
            }
            ColorVision::Achromatopsia => Some([[0.2126, 0.7152, 0.0722], [0.2126, 0.7152, 0.0722], [0.2126, 0.7152, 0.0722]]),
        }
    }
}

/// Effects applied to the drawn map.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ViewEffects {
    /// Stars in the space around the globe.
    #[serde(default = "yes")]
    pub stars: bool,
    /// Daylight and night shading for this time (seconds since 1970, UTC), when set.
    #[serde(default)]
    pub sun_time: Option<f64>,
    #[serde(default)]
    pub weather: Weather,
    /// Darkened corners.
    #[serde(default)]
    pub vignette: bool,
    /// Outlines of shapes drawn over the map (an edge filter).
    #[serde(default)]
    pub edges: bool,
    /// Blur toward the top and bottom of the view, as a miniature (tilt-shift) camera.
    #[serde(default)]
    pub tilt_shift: bool,
    /// Film grain.
    #[serde(default)]
    pub grain: bool,
    /// −100 to 100.
    #[serde(default)]
    pub brightness: f64,
    #[serde(default)]
    pub contrast: f64,
    #[serde(default)]
    pub saturation: f64,
    /// 0 to 100.
    #[serde(default)]
    pub sepia: f64,
}

fn yes() -> bool {
    true
}

impl Default for ViewEffects {
    fn default() -> Self {
        ViewEffects {
            stars: true,
            sun_time: None,
            weather: Weather::None,
            vignette: false,
            edges: false,
            tilt_shift: false,
            grain: false,
            brightness: 0.0,
            contrast: 0.0,
            saturation: 0.0,
            sepia: 0.0,
        }
    }
}

impl ViewEffects {
    /// No effect to apply after drawing the map (the stars are part of drawing it).
    pub fn is_none(&self) -> bool {
        ViewEffects { stars: true, ..self.clone() } == ViewEffects::default()
    }
}

/// Where a map's terrain comes from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum TerrainSource {
    /// A raster layer of the map holding heights in metres (a DEM), by name.
    Layer(String),
    /// Elevation tiles: an XYZ URL template whose PNG or WebP tiles encode heights in their
    /// colours.
    Tiles { url: String, encoding: TerrainEncoding },
}

/// How elevation tiles encode heights in a pixel's red, green and blue.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TerrainEncoding {
    /// Mapzen/AWS Terrarium: `R × 256 + G + B / 256 − 32768`.
    #[default]
    Terrarium,
    /// Mapbox Terrain-RGB (also MapTiler's): `−10000 + (R × 65536 + G × 256 + B) × 0.1`.
    Mapbox,
}

impl TerrainEncoding {
    pub fn code(self) -> &'static str {
        match self {
            TerrainEncoding::Terrarium => "terrarium",
            TerrainEncoding::Mapbox => "mapbox",
        }
    }

    pub fn from_code(s: &str) -> Option<TerrainEncoding> {
        match s.trim().to_ascii_lowercase().as_str() {
            "terrarium" => Some(TerrainEncoding::Terrarium),
            "mapbox" | "terrain-rgb" | "terrainrgb" | "maptiler" => Some(TerrainEncoding::Mapbox),
            _ => None,
        }
    }

    /// The height (metres) a pixel's red, green and blue encode.
    pub fn height(self, r: u8, g: u8, b: u8) -> f64 {
        let (r, g, b) = (f64::from(r), f64::from(g), f64::from(b));
        match self {
            TerrainEncoding::Terrarium => r * 256.0 + g + b / 256.0 - 32768.0,
            TerrainEncoding::Mapbox => -10000.0 + (r * 65536.0 + g * 256.0 + b) * 0.1,
        }
    }
}

/// A map's terrain: where its heights come from and how much they are exaggerated.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Terrain {
    pub source: TerrainSource,
    #[serde(default = "one")]
    pub exaggeration: f64,
    /// A block diagram (#1914): the ground cut to a box, its sides walls down to a base. None
    /// drapes the map as far as the view reaches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block: Option<TerrainBlock>,
    /// Water bodies drawn flat at their level (#1915). None: the ground's heights everywhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub water: Option<TerrainWater>,
}

fn one() -> f64 {
    1.0
}

/// The colour of a block diagram's walls when none is given: a sandy brown.
pub const BLOCK_WALLS: crate::color::Rgba = crate::color::Rgba::rgb(0xC8, 0xB8, 0x9A);

fn block_walls() -> crate::color::Rgba {
    BLOCK_WALLS
}

/// A block diagram cut from a map's terrain (#1914): only the ground inside the box is drawn, and
/// its sides facing the eye are walls from the ground's profile down to a flat base.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TerrainBlock {
    /// The box, `[xmin, ymin, xmax, ymax]` in the map's units (Web Mercator metres: terrain
    /// shows on a Web Mercator map only). None: the terrain layer's extent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extent: Option<[f64; 4]>,
    /// Metres from the lowest ground in the box down to the base, before exaggeration. None:
    /// half the box's relief, at least [`BLOCK_MIN_DEPTH`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<f64>,
    /// The walls' colour, and where [`TerrainBlock::walls_layer`] has no polygon.
    #[serde(default = "block_walls")]
    pub walls: crate::color::Rgba,
    /// A polygon layer, by name (as the terrain's DEM), that colours the walls: along each wall,
    /// the colour the layer's symbology gives the polygon under the box's edge, its contacts
    /// straight down (schematic: no dip or thickness). None: the walls are `walls` all along.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub walls_layer: Option<String>,
    /// A band along the top of the walls from a second polygon layer (#2607): soil over the rock
    /// `walls_layer` shows. None: no band.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub walls_top: Option<WallsTop>,
    /// The outline the ground is cut to inside the box (#2318).
    #[serde(default, skip_serializing_if = "BlockShape::is_box")]
    pub shape: BlockShape,
    /// The terrain's water in the walls' section (#2317): where the box's edge runs inside a
    /// water polygon, a band of water from its level down to its floor. None: the walls rise to
    /// the water's level as ground.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub water: Option<BlockWater>,
}

/// The band along the top of a block diagram's walls (#2607): under each polygon of `layer` (by
/// name, as the terrain's DEM) the box's edge meets, its fill, `thickness` deep below the ground,
/// its contacts straight across it. Schematic: as a rule far thicker than the real soil.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WallsTop {
    pub layer: String,
    /// How deep the band reaches down from the ground, before exaggeration.
    pub thickness: BandThickness,
}

/// How thick a block's walls' top band is (#2607): metres all along, or a numeric field of its
/// layer holding each polygon's (no band under a polygon without a value over 0 there). Saved as
/// a number, or as `{"field": name}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BandThickness {
    Metres(f64),
    Field { field: String },
}

/// The outline a block diagram's ground is cut to (#2318).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BlockShape {
    /// The box itself.
    #[default]
    Box,
    /// The largest circle inside the box, centred in it, or one of `radius` (map units) when
    /// that is smaller.
    Circle {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        radius: Option<f64>,
    },
    /// The polygons of `layer` (by name, as the terrain's DEM) that `filter` picks among the rows
    /// its definition query keeps (all of them without one): the ground inside them, each hole a
    /// well, the box being the one round them.
    Polygon {
        layer: String,
        #[serde(rename = "where", default, skip_serializing_if = "Option::is_none")]
        filter: Option<String>,
    },
}

impl BlockShape {
    pub fn is_box(&self) -> bool {
        *self == BlockShape::Box
    }
}

impl TerrainBlock {
    /// Whether the block has a box of its own, not the DEM's: an extent, or polygons (#2318),
    /// whose box it takes.
    pub fn own_box(&self) -> bool {
        self.extent.is_some() || matches!(self.shape, BlockShape::Polygon { .. })
    }
}

/// How deep the water a block diagram's walls cut through is (#2317). A DEM holds the water's
/// surface, not its bed, so the depth is given: schematic unless it comes from a field, or the
/// bed is read from a raster of its heights (#2434).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BlockWater {
    /// Metres from the level down to the floor, before exaggeration: every water body's, or
    /// those with no value of `field`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<f64>,
    /// A numeric field of the terrain's water layer holding each water body's depth (metres).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// A raster layer of the bed's heights (metres, on the DEM's vertical datum; the DEM itself
    /// when it is topo-bathymetric), kept by name (#2434): the floor along the walls' water where
    /// it has data, never above the level, else the field's depth or `depth`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bed: Option<String>,
}

/// The least depth (metres, before exaggeration) of a block diagram's base below its lowest
/// ground when no depth is given.
pub const BLOCK_MIN_DEPTH: f64 = 100.0;

/// The shortest side of a block diagram's box (Web Mercator metres): shorter, it was most likely
/// given in degrees.
pub const BLOCK_MIN_SIDE: f64 = 10.0;

/// The deepest a block diagram's base lies below its lowest ground (metres, before exaggeration).
pub const BLOCK_MAX_DEPTH: f64 = 20_000.0;

impl TerrainBlock {
    /// Why this block can't be drawn, when it can't: its box (ordered, within the Web Mercator
    /// world, at least [`BLOCK_MIN_SIDE`] a side and not in degrees), its depth (0 to
    /// [`BLOCK_MAX_DEPTH`]), a circle's radius (at least half that side), a polygon shape's layer
    /// (and no extent: it takes its polygons' box) and opaque walls.
    /// Checked where a block is set and where a project is read, so a saved block that fails it
    /// is never drawn.
    pub fn check(&self) -> Result<(), String> {
        if let Some([x0, y0, x1, y1]) = self.extent {
            if !([x0, y0, x1, y1].iter().all(|v| v.is_finite()) && x0 < x1 && y0 < y1) {
                return Err("block's extent is [xmin, ymin, xmax, ymax], numbers with xmin < xmax and ymin < ymax".into());
            }
            let world = rustgis_geom::MERCATOR_R * std::f64::consts::PI;
            if [x0, y0, x1, y1].iter().any(|v| v.abs() > world) {
                return Err(format!("block's extent is in Web Mercator metres, within ±{world:.0}"));
            }
            // Degrees given for metres make a box a fraction of a metre wide, or one within ±180 by
            // ±90 of (0, 0): a block under 360 m by 180 m in the Gulf of Guinea, never the one meant.
            let degrees = x0 >= -180.0 && x1 <= 180.0 && y0 >= -90.0 && y1 <= 90.0;
            if degrees || x1 - x0 < BLOCK_MIN_SIDE || y1 - y0 < BLOCK_MIN_SIDE {
                return Err(format!(
                    "block's extent is in Web Mercator metres, at least {BLOCK_MIN_SIDE} a side (longitude and latitude in degrees need converting)"
                ));
            }
        }
        if let Some(d) = self.depth
            && !(d.is_finite() && (0.0..=BLOCK_MAX_DEPTH).contains(&d))
        {
            return Err(format!("block's depth is metres, 0 to {BLOCK_MAX_DEPTH:.0}"));
        }
        if let BlockShape::Circle { radius: Some(r) } = self.shape
            && !(r.is_finite() && r >= BLOCK_MIN_SIDE / 2.0)
        {
            return Err(format!("block's radius is in Web Mercator metres, at least {}", BLOCK_MIN_SIDE / 2.0));
        }
        if let BlockShape::Polygon { layer, .. } = &self.shape {
            if layer.trim().is_empty() {
                return Err("block's shape needs a layer: a polygon layer of the outline".into());
            }
            if self.extent.is_some() {
                return Err("a block cut to polygons takes their box: give no extent".into());
            }
        }
        if self.walls.a() != 255 {
            return Err("block's walls is an opaque colour, #RRGGBB".into());
        }
        if let Some(t) = &self.walls_top {
            if t.layer.trim().is_empty() {
                return Err("block's walls' top needs a layer: a polygon layer of the band's units".into());
            }
            match &t.thickness {
                BandThickness::Metres(d) if !(d.is_finite() && *d > 0.0 && *d <= BLOCK_MAX_DEPTH) => {
                    return Err(format!("block's walls' top thickness is metres, over 0 and up to {BLOCK_MAX_DEPTH:.0}"));
                }
                BandThickness::Field { field } if field.trim().is_empty() => {
                    return Err("block's walls' top thickness field needs a name: a numeric field of the top layer".into());
                }
                _ => {}
            }
        }
        if let Some(w) = &self.water {
            if w.depth.is_none() && w.field.is_none() && w.bed.is_none() {
                return Err(
                    "block's water needs a depth (metres), a field of the water layer holding them, or a bed raster of its heights".into(),
                );
            }
            if w.bed.as_deref().is_some_and(|b| b.trim().is_empty()) {
                return Err("block's water bed is a raster layer of the bed's heights".into());
            }
            if let Some(d) = w.depth
                && !(d.is_finite() && (0.0..=BLOCK_MAX_DEPTH).contains(&d))
            {
                return Err(format!("block's water depth is metres, 0 to {BLOCK_MAX_DEPTH:.0}"));
            }
        }
        Ok(())
    }
}

/// A terrain's water (#1915): inside each polygon of a layer the ground is flat, at the lowest
/// height along the polygon's shore or at the value of a field, instead of the DEM's heights
/// (a surface model is often noisy or stepped over water).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TerrainWater {
    /// The polygon layer of water bodies, by name (as the terrain's DEM).
    pub layer: String,
    /// A numeric field holding each water body's level (metres); a row without one takes its
    /// shore's lowest height. None: every water body's shore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    /// How brightly a tilted view's water shines where it would reflect the sun toward the eye,
    /// 0 (none) to 1 (white at the brightest point).
    #[serde(default = "water_glint")]
    pub glint: f64,
    /// How dark the band along the water's shore is at the outline, 0 (none) to 1 (black),
    /// fading to nothing a few pixels inside it.
    #[serde(default = "water_shore")]
    pub shore: f64,
}

/// A terrain's water's sun glint when none is given (#1915): broad and faint.
pub const WATER_GLINT: f64 = 0.3;

fn water_glint() -> f64 {
    WATER_GLINT
}

/// A terrain's water's shore band when none is given (#1915): a soft darkening, as relief
/// artists draw the edge of a lake.
pub const WATER_SHORE: f64 = 0.35;

fn water_shore() -> f64 {
    WATER_SHORE
}

/// The most a terrain's heights are exaggerated.
pub const MAX_EXAGGERATION: f64 = 20.0;

/// The exaggeration the terrain draws for a saved `given`: within `0..=MAX_EXAGGERATION` (a
/// negative zero as 0), and 1 for a value that is not a number.
pub fn drawn_exaggeration(given: f64) -> f64 {
    if given.is_finite() {
        // `+ 0.0` turns a negative zero into 0.
        given.clamp(0.0, MAX_EXAGGERATION) + 0.0
    } else {
        1.0
    }
}

/// How the map draws.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ViewSettings {
    #[serde(default)]
    pub effects: ViewEffects,
    /// Session-only (like the next few): how the screen shows the map, not part of the project.
    #[serde(skip)]
    pub color_vision: ColorVision,
    /// Polygons as outlines only (the scene's wireframe drawing mode).
    #[serde(default)]
    pub wireframe: bool,
    /// Features farther than this many metres from the view's centre aren't drawn, when set.
    #[serde(default)]
    pub clip_distance: Option<f64>,
    /// The ground's relief in a tilted view, when set: heights from a DEM, which the map is
    /// draped over (as MapLibre's terrain).
    #[serde(default)]
    pub terrain: Option<Terrain>,
    /// Speed over quality: no antialiasing.
    #[serde(skip)]
    pub fast: bool,
    /// The on-screen navigator (compass, zoom slider and pan pad).
    #[serde(skip)]
    pub navigator: bool,
    /// Keyboard (WASD) walking navigation instead of mouse panning. Session-only: a reopened
    /// project starts with ordinary navigation, so the keys aren't captured unexpectedly.
    #[serde(skip)]
    pub first_person: bool,
}

/// An animation keyframe: a view, and the seconds taken to reach it from the previous one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Keyframe {
    pub center: rustgis_geom::Coord,
    pub scale: f64,
    #[serde(default = "two")]
    pub seconds: f64,
    /// The view's bearing (degrees clockwise from north, as [`crate::camera::Camera::bearing`]),
    /// `None` in a keyframe saved before keyframes kept it (#4497): the animation then keeps the
    /// camera's own bearing there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearing: Option<f64>,
    /// The view's pitch (degrees from looking straight down, as
    /// [`crate::camera::Camera::pitch`]), `None` as for [`Keyframe::bearing`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch: Option<f64>,
}

impl Keyframe {
    /// Whether the keyframe keeps a bearing or a pitch: what a release before keyframes kept them
    /// would play at the camera's own and save without, even north-up and untilted (0), which
    /// this release would then read back as following the camera.
    pub fn keeps_turn(&self) -> bool {
        self.bearing.is_some() || self.pitch.is_some()
    }

    /// The bearing and pitch `e` (0 to 1, already eased) of the way from keyframe `a` to `b`,
    /// a keyframe without one taking `camera`'s (bearing, pitch). The bearing turns the short way
    /// round: from 350° to 10° is 20° clockwise, not 340° back.
    pub fn turn_between(a: &Keyframe, b: &Keyframe, e: f64, camera: (f64, f64)) -> (f64, f64) {
        use crate::camera::{normalize_bearing, normalize_pitch};
        let e = if e.is_finite() { e.clamp(0.0, 1.0) } else { 0.0 };
        let (from, to) = (normalize_bearing(a.bearing.unwrap_or(camera.0)), normalize_bearing(b.bearing.unwrap_or(camera.0)));
        let bearing = normalize_bearing(from + normalize_bearing(to - from) * e);
        let (from, to) = (normalize_pitch(a.pitch.unwrap_or(camera.1)), normalize_pitch(b.pitch.unwrap_or(camera.1)));
        (bearing, normalize_pitch(from + (to - from) * e))
    }
}

fn two() -> f64 {
    2.0
}

#[cfg(test)]
mod exaggeration_tests {
    use super::{MAX_EXAGGERATION, drawn_exaggeration};

    #[test]
    fn drawn_exaggeration_is_within_the_limits() {
        for (given, drawn) in
            [(45.0, MAX_EXAGGERATION), (-3.0, 0.0), (20.0, 20.0), (0.0, 0.0), (1.5, 1.5), (f64::MAX, 20.0), (f64::MIN, 0.0)]
        {
            assert_eq!(drawn_exaggeration(given), drawn, "{given}");
        }
        assert!(drawn_exaggeration(-0.0).is_sign_positive(), "a negative zero is stored as 0");
        for odd in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(drawn_exaggeration(odd), 1.0, "{odd}");
        }
    }
}
