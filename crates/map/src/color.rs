//! Colours and colour ramps.

use serde::{Deserialize, Serialize};

mod matplotlib;
mod scientific;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rgba(pub [u8; 4]);

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Rgba([r, g, b, a])
    }
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Rgba([r, g, b, 255])
    }
    pub const TRANSPARENT: Rgba = Rgba([0, 0, 0, 0]);
    pub fn r(self) -> u8 {
        self.0[0]
    }
    pub fn g(self) -> u8 {
        self.0[1]
    }
    pub fn b(self) -> u8 {
        self.0[2]
    }
    pub fn a(self) -> u8 {
        self.0[3]
    }
    pub fn with_alpha(self, a: u8) -> Rgba {
        Rgba([self.0[0], self.0[1], self.0[2], a])
    }
    pub fn lerp(self, o: Rgba, t: f64) -> Rgba {
        let t = t.clamp(0.0, 1.0);
        let m = |a: u8, b: u8| (a as f64 + (b as f64 - a as f64) * t).round().clamp(0.0, 255.0) as u8;
        Rgba([m(self.0[0], o.0[0]), m(self.0[1], o.0[1]), m(self.0[2], o.0[2]), m(self.0[3], o.0[3])])
    }
    /// Darker (f < 1) or lighter (f > 1) version.
    pub fn shade(self, f: f64) -> Rgba {
        let s = |c: u8| {
            let c = c as f64;
            (if f < 1.0 { c * f } else { c + (255.0 - c) * (f - 1.0) }).round().clamp(0.0, 255.0) as u8
        };
        Rgba([s(self.0[0]), s(self.0[1]), s(self.0[2]), self.0[3]])
    }
    /// `#RRGGBB` or `#RRGGBBAA`.
    pub fn hex(self) -> String {
        if self.a() == 255 {
            format!("#{:02X}{:02X}{:02X}", self.r(), self.g(), self.b())
        } else {
            format!("#{:02X}{:02X}{:02X}{:02X}", self.r(), self.g(), self.b(), self.a())
        }
    }
    /// Always `#RRGGBBAA`, so a fully opaque colour still carries its alpha.
    pub fn hex8(self) -> String {
        format!("#{:02X}{:02X}{:02X}{:02X}", self.r(), self.g(), self.b(), self.a())
    }
    /// An opaque colour written `#RRGGBB`: six hex digits exactly, as [`Self::from_hex`] alone would
    /// take a sign in a pair (`#+F0000`).
    pub fn from_opaque_hex(s: &str) -> Option<Rgba> {
        let digits = s.trim().strip_prefix('#')?;
        (digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit())).then(|| Rgba::from_hex(digits)).flatten()
    }
    pub fn from_hex(s: &str) -> Option<Rgba> {
        let s = s.trim().trim_start_matches('#');
        let byte = |i: usize| s.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok());
        match s.len() {
            6 => Some(Rgba::rgb(byte(0)?, byte(2)?, byte(4)?)),
            8 => Some(Rgba::new(byte(0)?, byte(2)?, byte(4)?, byte(6)?)),
            _ => None,
        }
    }
}

/// What a colour ramp is for, which decides how its colours are handed out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RampKind {
    /// Low to high: interpolated between stops.
    #[default]
    Sequential,
    /// Two directions from a midpoint: interpolated between stops.
    Diverging,
    /// Unordered categories: each class takes the next stop, cycling.
    Qualitative,
}

/// Most stops a custom ramp keeps.
pub const MAX_RAMP_STOPS: usize = 256;

/// A colour ramp defined by the user (or a `.rgisramp` file): a name and two or more stops,
/// each a position in 0..=1 and a colour, sorted by position. It travels inside the renderers
/// that use it, so a layer file or package keeps its colours without the project's ramp list.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "CustomRampFile", into = "CustomRampFile")]
pub struct CustomRamp {
    name: String,
    kind: RampKind,
    stops: Vec<(f64, Rgba)>,
}

/// A custom ramp as files hold it: `stops` are colours (`"#RRGGBB"` or `"#RRGGBBAA"`), evenly
/// spaced, or `{"pos": 0..1, "color": "#…"}` for uneven spacing.
#[derive(Serialize, Deserialize)]
struct CustomRampFile {
    name: String,
    #[serde(default)]
    kind: RampKind,
    stops: Vec<StopFile>,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum StopFile {
    Color(String),
    At { pos: f64, color: String },
}

impl TryFrom<CustomRampFile> for CustomRamp {
    type Error = String;
    fn try_from(f: CustomRampFile) -> Result<Self, String> {
        let mut stops = Vec::with_capacity(f.stops.len().min(MAX_RAMP_STOPS));
        for s in f.stops.iter().take(MAX_RAMP_STOPS + 1) {
            let (pos, color) = match s {
                StopFile::Color(c) => (None, c),
                StopFile::At { pos, color } => (Some(*pos), color),
            };
            let c = Rgba::from_hex(color).ok_or_else(|| format!("'{color}' is not a colour (#RRGGBB or #RRGGBBAA)"))?;
            stops.push((pos, c));
        }
        CustomRamp::new(&f.name, f.kind, stops)
    }
}

impl From<CustomRamp> for CustomRampFile {
    fn from(r: CustomRamp) -> Self {
        let n = r.stops.len();
        let even = r.stops.iter().enumerate().all(|(i, (p, _))| (p - i as f64 / (n - 1).max(1) as f64).abs() < 1e-9);
        let stops = r
            .stops
            .into_iter()
            .map(|(pos, c)| if even { StopFile::Color(c.hex()) } else { StopFile::At { pos, color: c.hex() } })
            .collect();
        CustomRampFile { name: r.name, kind: r.kind, stops }
    }
}

impl CustomRamp {
    /// A ramp from its stops: a stop without a position is spaced evenly between its
    /// neighbours' (the first and last default to 0 and 1). Positions must be finite, within
    /// 0..=1 and ascending.
    pub fn new(name: &str, kind: RampKind, stops: Vec<(Option<f64>, Rgba)>) -> Result<CustomRamp, String> {
        let name: String = name.trim().chars().take(200).collect();
        if name.is_empty() {
            return Err("a colour ramp needs a name".into());
        }
        let min = if kind == RampKind::Qualitative { 1 } else { 2 };
        if stops.len() < min || stops.len() > MAX_RAMP_STOPS {
            return Err(format!("{name}: a colour ramp has {min} to {MAX_RAMP_STOPS} stops, not {}", stops.len()));
        }
        let n = stops.len();
        let mut pos: Vec<Option<f64>> = stops.iter().map(|s| s.0).collect();
        if let Some(Some(p)) = pos.iter().find(|p| p.is_some_and(|p| !(p.is_finite() && (0.0..=1.0).contains(&p)))) {
            return Err(format!("{name}: stop position {p} is outside 0 to 1"));
        }
        if let Some(first) = pos.first_mut() {
            first.get_or_insert(0.0);
        }
        if let Some(last) = pos.last_mut() {
            last.get_or_insert(1.0);
        }
        // Fill each run of missing positions evenly between the known ones around it.
        let mut i = 0;
        while i < n {
            if pos.get(i).copied().flatten().is_some() {
                i += 1;
                continue;
            }
            let a = i - 1;
            let b = (i..n).find(|&k| pos.get(k).copied().flatten().is_some()).unwrap_or(n - 1);
            let (pa, pb) = (pos.get(a).copied().flatten().unwrap_or(0.0), pos.get(b).copied().flatten().unwrap_or(1.0));
            for k in i..b {
                if let Some(p) = pos.get_mut(k) {
                    *p = Some(pa + (pb - pa) * (k - a) as f64 / (b - a) as f64);
                }
            }
            i = b + 1;
        }
        let stops: Vec<(f64, Rgba)> = pos.into_iter().zip(stops).map(|(p, (_, c))| (p.unwrap_or(0.0), c)).collect();
        if stops.windows(2).any(|w| matches!(w, [a, b] if b.0 < a.0)) {
            return Err(format!("{name}: stop positions must go up from 0 to 1"));
        }
        Ok(CustomRamp { name, kind, stops })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The name, to make it unique among a project's ramps (keep it non-empty).
    pub fn name_mut(&mut self) -> &mut String {
        &mut self.name
    }

    pub fn kind(&self) -> RampKind {
        self.kind
    }

    /// The stops, as (position, colour), sorted by position.
    pub fn stops(&self) -> &[(f64, Rgba)] {
        &self.stops
    }

    fn at(&self, t: f64) -> Rgba {
        let s = &self.stops;
        let (Some(first), Some(last)) = (s.first(), s.last()) else { return Rgba::rgb(128, 128, 128) };
        if self.kind == RampKind::Qualitative {
            let k = (t * (s.len() - 1) as f64).round() as usize;
            return s.get(k).map_or(last.1, |c| c.1);
        }
        if t <= first.0 {
            return first.1;
        }
        // Raster cells sample their full position, so finding a segment must not scan every
        // stop per cell. The first stop at or above t preserves repeated stops' boundary colour.
        let i = s.partition_point(|(p, _)| *p < t);
        match (i.checked_sub(1).and_then(|i| s.get(i)), s.get(i)) {
            (Some((p0, c0)), Some((p1, c1))) if p1 > p0 => c0.lerp(*c1, (t - p0) / (p1 - p0)),
            _ => last.1,
        }
    }
}

/// The groups the Symbology pane lists colour ramps in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RampGroup {
    /// Even steps in lightness: no false edges, readable in greyscale and by colour-blind readers.
    PerceptuallyUniform,
    Sequential,
    Diverging,
    /// Elevation and bathymetry.
    Topographic,
    Qualitative,
    /// The matplotlib colour map library: matplotlib's own maps, cmocean's and rio-tiler's.
    Matplotlib,
    /// The project's own ramps.
    Custom,
}

impl RampGroup {
    /// The groups, in the order they are listed.
    pub const ALL: [RampGroup; 7] = [
        RampGroup::PerceptuallyUniform,
        RampGroup::Sequential,
        RampGroup::Diverging,
        RampGroup::Topographic,
        RampGroup::Qualitative,
        RampGroup::Matplotlib,
        RampGroup::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            RampGroup::PerceptuallyUniform => "Perceptually Uniform",
            RampGroup::Sequential => "Sequential",
            RampGroup::Diverging => "Diverging",
            RampGroup::Topographic => "Topographic and Bathymetric",
            RampGroup::Qualitative => "Qualitative",
            RampGroup::Matplotlib => "Matplotlib",
            RampGroup::Custom => "Custom",
        }
    }
}

/// One of the matplotlib library's colour maps that isn't one of our own ramps already
/// (`color/matplotlib.rs`). Project files hold it by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Colormap(u8);

impl Colormap {
    /// Every one, in the library's order.
    pub fn all() -> impl Iterator<Item = Colormap> {
        (0..matplotlib::COLORMAPS.len().min(256)).map(|i| Colormap(i as u8))
    }

    /// By its name, matching case exactly when `exact` (matplotlib's names are case-sensitive).
    fn find(name: &str, exact: bool) -> Option<Colormap> {
        let name = name.trim();
        matplotlib::COLORMAPS
            .iter()
            .position(|c| if exact { c.name == name } else { c.name.eq_ignore_ascii_case(name) })
            .and_then(|i| u8::try_from(i).ok())
            .map(Colormap)
    }

    fn get(self) -> Option<&'static matplotlib::Colormap> {
        matplotlib::COLORMAPS.get(self.0 as usize)
    }

    /// Its matplotlib name (`"afmhot"`, `"RdYlBu"`).
    pub fn name(self) -> &'static str {
        self.get().map_or("gray", |c| c.name)
    }

    fn kind(self) -> RampKind {
        self.get().map_or(RampKind::Sequential, |c| c.kind)
    }

    fn stops(self) -> &'static [(u8, [u8; 3])] {
        self.get().map_or(&[], |c| c.stops)
    }

    fn at(self, t: f64) -> Rgba {
        let s = self.stops();
        let rgb = |c: [u8; 3]| Rgba::rgb(c[0], c[1], c[2]);
        let Some(&(_, last)) = s.last() else { return Rgba::rgb(128, 128, 128) };
        if self.kind() == RampKind::Qualitative {
            let k = (t * (s.len() - 1) as f64).round() as usize;
            return s.get(k).map_or(rgb(last), |c| rgb(c.1));
        }
        let x = t * 255.0;
        for w in s.windows(2) {
            if let [(p0, c0), (p1, c1)] = w
                && x <= *p1 as f64
            {
                let span = (*p1 as f64 - *p0 as f64).max(1.0);
                return rgb(*c0).lerp(rgb(*c1), (x - *p0 as f64) / span);
            }
        }
        rgb(last)
    }
}

impl Serialize for Colormap {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.name())
    }
}

/// A name this build doesn't know (a newer version's map, a hand edit) reads as `gray`, so the
/// project still opens.
impl<'de> Deserialize<'de> for Colormap {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let name = String::deserialize(d)?;
        let known = Colormap::find(&name, true).or_else(|| Colormap::find(&name, false));
        Ok(crate::fills::kept_or_unread(true, known).or_else(|| Colormap::find("gray", true)).unwrap_or(Colormap(0)))
    }
}

/// A colour ramp: one of our own (sequential, diverging and qualitative), one of the matplotlib
/// library's, or a custom one.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Ramp {
    #[default]
    Ember,
    Lagoon,
    Forest,
    Dusk,
    Thermal,
    Diverging,
    Greys,
    Harbour,
    /// Lowland green through tan to snow, for elevation.
    Terrain,
    /// Deep indigo through teal to bright yellow, perceptually even.
    Aurora,
    // Published scientific colour maps (`color/scientific.rs`).
    Viridis,
    Plasma,
    Inferno,
    Magma,
    Cividis,
    /// Crameri's perceptually even ramp for elevation and other data alike.
    Batlow,
    /// A rainbow, smoother than Jet: dark blue through green and yellow to dark red.
    Turbo,
    /// cmocean's dark blue to yellow-green, for salinity and other sequential data.
    Haline,
    Vik,
    Roma,
    Balance,
    /// Blue bathymetry below sea level, green-brown land above it (split at the middle).
    Oleron,
    /// cmocean's ocean blues and land greens and browns (split at the middle).
    Topo,
    /// cmocean's pale yellow to deep blue, for water depth.
    Deep,
    /// One of the matplotlib library's colour maps.
    Matplotlib(Colormap),
    /// A ramp defined by the user.
    Custom(Box<CustomRamp>),
}

impl Ramp {
    pub const ALL: [Ramp; 24] = [
        Ramp::Ember,
        Ramp::Lagoon,
        Ramp::Forest,
        Ramp::Dusk,
        Ramp::Thermal,
        Ramp::Diverging,
        Ramp::Greys,
        Ramp::Terrain,
        Ramp::Aurora,
        Ramp::Harbour,
        Ramp::Viridis,
        Ramp::Plasma,
        Ramp::Inferno,
        Ramp::Magma,
        Ramp::Cividis,
        Ramp::Batlow,
        Ramp::Turbo,
        Ramp::Haline,
        Ramp::Vik,
        Ramp::Roma,
        Ramp::Balance,
        Ramp::Oleron,
        Ramp::Topo,
        Ramp::Deep,
    ];

    /// The name commands take (`"Ember"`, or a custom ramp's own name).
    pub fn name(&self) -> &str {
        match self {
            Ramp::Ember => "Ember",
            Ramp::Lagoon => "Lagoon",
            Ramp::Forest => "Forest",
            Ramp::Dusk => "Dusk",
            Ramp::Thermal => "Thermal",
            Ramp::Diverging => "Diverging",
            Ramp::Greys => "Greys",
            Ramp::Harbour => "Harbour",
            Ramp::Terrain => "Terrain",
            Ramp::Aurora => "Aurora",
            Ramp::Viridis => "Viridis",
            Ramp::Plasma => "Plasma",
            Ramp::Inferno => "Inferno",
            Ramp::Magma => "Magma",
            Ramp::Cividis => "Cividis",
            Ramp::Batlow => "Batlow",
            Ramp::Turbo => "Turbo",
            Ramp::Haline => "Haline",
            Ramp::Vik => "Vik",
            Ramp::Roma => "Roma",
            Ramp::Balance => "Balance",
            Ramp::Oleron => "Oleron",
            Ramp::Topo => "Topo",
            Ramp::Deep => "Deep",
            Ramp::Matplotlib(c) => c.name(),
            Ramp::Custom(c) => c.name(),
        }
    }

    /// Matplotlib's `gray`: black to white, how single-band rasters are first drawn.
    pub fn gray() -> Ramp {
        Ramp::Matplotlib(Colormap::find("gray", true).unwrap_or(Colormap(0)))
    }

    /// Every built-in ramp: our own, then the matplotlib library's.
    pub fn builtin() -> impl Iterator<Item = Ramp> {
        Ramp::ALL.into_iter().chain(Colormap::all().map(Ramp::Matplotlib))
    }

    /// The whole matplotlib library as the pane lists it, in alphabetical order: its maps that
    /// are our own ramps already (Viridis, Balance, …) appear as those.
    pub fn matplotlib_library() -> Vec<Ramp> {
        let ours = [
            Ramp::Viridis,
            Ramp::Plasma,
            Ramp::Inferno,
            Ramp::Magma,
            Ramp::Cividis,
            Ramp::Turbo,
            Ramp::Haline,
            Ramp::Balance,
            Ramp::Deep,
            Ramp::Topo,
            Ramp::Greys,
        ];
        let mut all: Vec<Ramp> = ours.into_iter().chain(Colormap::all().map(Ramp::Matplotlib)).collect();
        all.sort_by_cached_key(|r| r.name().to_ascii_lowercase());
        all
    }

    pub fn kind(&self) -> RampKind {
        match self {
            Ramp::Harbour => RampKind::Qualitative,
            Ramp::Diverging | Ramp::Vik | Ramp::Roma | Ramp::Balance | Ramp::Oleron | Ramp::Topo => RampKind::Diverging,
            Ramp::Matplotlib(c) => c.kind(),
            Ramp::Custom(c) => c.kind(),
            _ => RampKind::Sequential,
        }
    }

    pub fn label(&self) -> &str {
        match self {
            Ramp::Ember => "Ember",
            Ramp::Lagoon => "Lagoon",
            Ramp::Forest => "Forest",
            Ramp::Dusk => "Dusk",
            Ramp::Thermal => "Thermal",
            Ramp::Diverging => "Red–Blue",
            Ramp::Greys => "Greys",
            Ramp::Harbour => "Harbour (qualitative)",
            Ramp::Terrain => "Terrain",
            Ramp::Aurora => "Aurora",
            Ramp::Turbo => "Turbo (rainbow)",
            Ramp::Topo => "Topo (land and sea)",
            Ramp::Deep => "Deep (bathymetry)",
            Ramp::Custom(c) => c.name(),
            // Their published names.
            _ => self.name(),
        }
    }

    /// The group the Symbology pane lists it under.
    pub fn group(&self) -> RampGroup {
        match self {
            Ramp::Viridis | Ramp::Plasma | Ramp::Inferno | Ramp::Magma | Ramp::Cividis | Ramp::Batlow | Ramp::Aurora => {
                RampGroup::PerceptuallyUniform
            }
            Ramp::Diverging | Ramp::Vik | Ramp::Roma | Ramp::Balance => RampGroup::Diverging,
            Ramp::Terrain | Ramp::Oleron | Ramp::Topo | Ramp::Deep => RampGroup::Topographic,
            Ramp::Harbour => RampGroup::Qualitative,
            Ramp::Matplotlib(_) => RampGroup::Matplotlib,
            Ramp::Custom(_) => RampGroup::Custom,
            _ => RampGroup::Sequential,
        }
    }

    /// A built-in ramp by name or label (custom ramps are looked up in the project). A name that
    /// matches case exactly wins: `"Terrain"` is ours, `"terrain"` matplotlib's.
    pub fn from_name(s: &str) -> Option<Ramp> {
        let s = s.trim();
        Ramp::builtin()
            .find(|r| r.name() == s)
            .or_else(|| Ramp::builtin().find(|r| r.name().eq_ignore_ascii_case(s) || r.label().eq_ignore_ascii_case(s)))
    }

    fn stops(&self) -> &'static [[u8; 3]] {
        match self {
            Ramp::Ember => &[[0xFF, 0xF3, 0xD6], [0xFD, 0xC9, 0x7A], [0xF5, 0x8A, 0x4B], [0xD9, 0x48, 0x3B], [0x8E, 0x1B, 0x3A]],
            Ramp::Lagoon => &[[0xEE, 0xF8, 0xF6], [0xA6, 0xDD, 0xD4], [0x52, 0xB3, 0xB6], [0x22, 0x7C, 0x9D], [0x17, 0x3F, 0x6E]],
            Ramp::Forest => &[[0xF4, 0xF9, 0xE8], [0xC2, 0xE3, 0x9C], [0x7B, 0xC0, 0x6A], [0x35, 0x8E, 0x4C], [0x10, 0x55, 0x33]],
            Ramp::Dusk => &[[0xF6, 0xEF, 0xF7], [0xD4, 0xB9, 0xDA], [0xB0, 0x7A, 0xB8], [0x7E, 0x45, 0x9A], [0x45, 0x1D, 0x6B]],
            Ramp::Thermal => &[[0x2C, 0x3E, 0x8C], [0x2E, 0x9F, 0xC0], [0xA8, 0xDA, 0x6A], [0xF9, 0xC7, 0x3A], [0xD8, 0x3A, 0x2A]],
            Ramp::Diverging => &[[0xB2, 0x2B, 0x35], [0xEE, 0x9A, 0x80], [0xF5, 0xF2, 0xEF], [0x8A, 0xB8, 0xDB], [0x2A, 0x5C, 0x9C]],
            Ramp::Greys => &[[0xF4, 0xF4, 0xF4], [0xC4, 0xC4, 0xC4], [0x8E, 0x8E, 0x8E], [0x55, 0x55, 0x55], [0x22, 0x22, 0x22]],
            Ramp::Terrain => {
                &[[0x2E, 0x7D, 0x4F], [0x8F, 0xBF, 0x6A], [0xE8, 0xD9, 0x8C], [0xB0, 0x82, 0x55], [0x8A, 0x6E, 0x5C], [0xF7, 0xF5, 0xF2]]
            }
            Ramp::Aurora => {
                &[[0x2B, 0x16, 0x5E], [0x3A, 0x4E, 0x9A], [0x23, 0x8A, 0x96], [0x3C, 0xB6, 0x7C], [0xA6, 0xD8, 0x4A], [0xF7, 0xE6, 0x3B]]
            }
            Ramp::Harbour => &[
                [0x3B, 0x7D, 0xD8],
                [0xE8, 0x7A, 0x41],
                [0x4C, 0xAF, 0x7A],
                [0xC9, 0x4F, 0x8C],
                [0xE3, 0xBE, 0x3C],
                [0x6F, 0x5B, 0xC9],
                [0x3F, 0xB5, 0xC2],
                [0xA6, 0x6E, 0x4E],
                [0x8D, 0x9B, 0x3A],
                [0xD9, 0x5D, 0x5D],
            ],
            Ramp::Viridis => scientific::VIRIDIS,
            Ramp::Plasma => scientific::PLASMA,
            Ramp::Inferno => scientific::INFERNO,
            Ramp::Magma => scientific::MAGMA,
            Ramp::Cividis => scientific::CIVIDIS,
            Ramp::Batlow => scientific::BATLOW,
            Ramp::Turbo => scientific::TURBO,
            Ramp::Haline => scientific::HALINE,
            Ramp::Vik => scientific::VIK,
            Ramp::Roma => scientific::ROMA,
            Ramp::Balance => scientific::BALANCE,
            Ramp::Oleron => scientific::OLERON,
            Ramp::Topo => scientific::TOPO,
            Ramp::Deep => scientific::DEEP,
            // Sampled from their own stops (`Colormap::at`, `CustomRamp::at`).
            Ramp::Matplotlib(_) | Ramp::Custom(_) => &[],
        }
    }

    pub fn is_qualitative(&self) -> bool {
        self.kind() == RampKind::Qualitative
    }

    /// Colour at `t` ∈ [0, 1] (qualitative ramps pick the nearest swatch).
    pub fn at(&self, t: f64) -> Rgba {
        let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
        match self {
            Ramp::Custom(c) => return c.at(t),
            Ramp::Matplotlib(c) => return c.at(t),
            _ => {}
        }
        let mut s = self.stops();
        let mut t = t;
        // Two runs of stops that meet at the middle without blending: sample the half `t` is in.
        if matches!(self, Ramp::Oleron | Ramp::Topo) {
            let (low, high) = s.split_at(scientific::SPLIT.min(s.len()));
            (s, t) = if t < 0.5 { (low, t * 2.0) } else { (high, t * 2.0 - 1.0) };
        }
        let n = s.len();
        if n == 0 {
            return Rgba::rgb(128, 128, 128);
        }
        let f = t * (n - 1) as f64;
        let i = (f.floor() as usize).min(n - 1);
        let j = (i + 1).min(n - 1);
        let c = |k: usize| s.get(k).map(|c| Rgba::rgb(c[0], c[1], c[2])).unwrap_or(Rgba::rgb(128, 128, 128));
        if self.is_qualitative() { c(f.round() as usize) } else { c(i).lerp(c(j), f - i as f64) }
    }

    /// Where in (0, 1) the ramp turns otherwise than between evenly spaced samples of it: a
    /// qualitative ramp's edges between swatches (each the nearest swatch's), a custom ramp's own
    /// stops, the middle of a ramp of two runs that meet without blending.
    pub fn turns(&self) -> Vec<f64> {
        let edges = |n: usize| (0..n.saturating_sub(1)).map(|k| (k as f64 + 0.5) / (n - 1) as f64).collect();
        match self {
            Ramp::Custom(c) if c.kind() == RampKind::Qualitative => edges(c.stops().len()),
            Ramp::Custom(c) => {
                let mut own: Vec<f64> = c.stops().iter().map(|(t, _)| *t).filter(|t| *t > 0.0 && *t < 1.0).collect();
                own.dedup();
                own
            }
            Ramp::Matplotlib(c) if c.kind() == RampKind::Qualitative => edges(c.stops().len()),
            Ramp::Oleron | Ramp::Topo => vec![0.5],
            _ if self.is_qualitative() => edges(self.stops().len()),
            _ => Vec::new(),
        }
    }

    /// The `k`-th of `n` evenly spaced colours. A qualitative ramp with `s` stops gives class `k`
    /// its stop `k % s`, made lighter or darker by its round past the stops ([`past_the_stops`]),
    /// so class `k` and class `k + s` are never the same colour. A custom ramp with exactly `n`
    /// stops hands out its stops as they are, so a stepped palette keeps its colours.
    pub fn pick(&self, k: usize, n: usize) -> Rgba {
        let qualitative = |stop: Option<Rgba>, s: usize| {
            let round = k.checked_div(s).unwrap_or(0);
            stop.map_or(Rgba::rgb(128, 128, 128), |c| past_the_stops(c, round, s))
        };
        if let Ramp::Custom(c) = self {
            let s = c.stops();
            if c.kind() == RampKind::Qualitative || s.len() == n {
                return qualitative(s.get(k % s.len().max(1)).map(|c| c.1), s.len());
            }
        }
        if let Ramp::Matplotlib(c) = self
            && c.kind() == RampKind::Qualitative
        {
            let s = c.stops();
            return qualitative(s.get(k % s.len().max(1)).map(|c| Rgba::rgb(c.1[0], c.1[1], c.1[2])), s.len());
        }
        if self.is_qualitative() {
            let s = self.stops();
            return qualitative(s.get(k % s.len().max(1)).map(|c| Rgba::rgb(c[0], c[1], c[2])), s.len());
        }
        if n <= 1 { self.at(0.6) } else { self.at(k as f64 / (n - 1) as f64) }
    }
}

/// The lightness steps of the rounds past a qualitative ramp's stops, in OKLab L (0 to 1): the
/// first round is the stops as they are.
const ROUND_STEPS: [f64; 5] = [0.0, -0.12, 0.12, -0.24, 0.24];

/// The lightness, in OKLab L, a shifted colour stays within.
const ROUND_LIGHTNESS: (f64, f64) = (0.15, 0.92);

/// How far below the top of [`ROUND_LIGHTNESS`] a stop's own lightness is taken from, so a dark
/// stop and a light one (black and white) don't step from the same place once the steps wrap.
const LIGHT_GAP: f64 = 0.07;

/// The lightness each set of five rounds past the first adds, for [`SETS`] sets, so a grey stop
/// (which a hue turn leaves as it is) changes too.
const SET_STEP: f64 = 0.023;
const SETS: usize = 3;

/// `stop` as round `round` past a qualitative ramp's `stops` stops hands it out. Round 0 is the
/// stop as it is. Rounds 1 to 4 make it lighter or darker by 12 % and 24 % in OKLab lightness
/// (−12, +12, −24, +24), within 15–92 %: a step past an end comes back in from the other, so the
/// five rounds keep their lightness at least 12 % apart. The same five come again with the hue
/// turned by 180° / `stops` more each time, and 2.3 % lighter for each of three sets, so a grey
/// stop too gives fifteen colours before one comes back. Class `k` and class `k + stops` always
/// differ. Its alpha stays.
///
/// OKLab: Björn Ottosson, "A perceptual color space for image processing" (2020).
fn past_the_stops(stop: Rgba, round: usize, stops: usize) -> Rgba {
    if round == 0 {
        return stop;
    }
    let step = ROUND_STEPS.get(round % ROUND_STEPS.len()).copied().unwrap_or(0.0);
    let set = round / ROUND_STEPS.len();
    // (Turns past a whole one repeat, so only those within one are counted.)
    let turns = set % (2 * stops.max(1));
    let lighter = (set % SETS) as f64 * SET_STEP;
    let [l, a, b] = oklab(stop);
    let (lo, hi) = ROUND_LIGHTNESS;
    let l = (l.clamp(lo, hi - LIGHT_GAP) - lo + step + lighter).rem_euclid(hi - lo) + lo;
    let angle = turns as f64 * std::f64::consts::PI / stops.max(1) as f64;
    let (sin, cos) = angle.sin_cos();
    let c = from_oklab([l, a * cos - b * sin, a * sin + b * cos]);
    c.with_alpha(stop.a())
}

impl Rgba {
    /// Its red, green and blue as linear light (0 to 1), its alpha left out.
    pub fn linear(self) -> [f64; 3] {
        [self.r(), self.g(), self.b()].map(|v| {
            let v = f64::from(v) / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        })
    }

    /// The opaque colour of linear light, each of its three clamped to 0 to 1.
    pub fn from_linear(rgb: [f64; 3]) -> Rgba {
        let [r, g, b] = rgb.map(|v| {
            let v = if v <= 0.003_130_8 { 12.92 * v } else { 1.055 * v.max(0.0).powf(1.0 / 2.4) - 0.055 };
            (v * 255.0).round().clamp(0.0, 255.0) as u8
        });
        Rgba::rgb(r, g, b)
    }

    /// How different two opaque colours look: the distance between them in OKLab, where black
    /// and white are 100 apart.
    pub fn distance(self, other: Rgba) -> f64 {
        let ([l, a, b], [m, c, d]) = (oklab(self), oklab(other));
        ((l - m).powi(2) + (a - c).powi(2) + (b - d).powi(2)).sqrt() * 100.0
    }
}

/// A colour's OKLab coordinates (L, a, b), from its sRGB.
fn oklab(c: Rgba) -> [f64; 3] {
    let [r, g, b] = c.linear();
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
    [
        0.210_454_255_3 * l + 0.793_617_785_0 * m - 0.004_072_046_8 * s,
        1.977_998_495_1 * l - 2.428_592_205_0 * m + 0.450_593_709_9 * s,
        0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766_0 * s,
    ]
}

/// Linear sRGB (red, green, blue, each 0 to 1 when in gamut) of OKLab coordinates (L, a, b).
fn linear_of_oklab([l, a, b]: [f64; 3]) -> [f64; 3] {
    let l_ = (l + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
    let m_ = (l - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
    let s_ = (l - 0.089_484_177_5 * a - 1.291_485_548_0 * b).powi(3);
    [
        4.076_741_662_1 * l_ - 3.307_711_591_3 * m_ + 0.230_969_929_2 * s_,
        -1.268_438_004_6 * l_ + 2.609_757_401_1 * m_ - 0.341_319_396_5 * s_,
        -0.004_196_086_3 * l_ - 0.703_418_614_7 * m_ + 1.707_614_701_0 * s_,
    ]
}

/// The sRGB colour of OKLab coordinates (L, a, b). One sRGB can't show is brought in by lowering
/// its chroma, keeping its lightness and hue, rather than by clipping each channel, so two
/// lightnesses stay two colours.
fn from_oklab([l, a, b]: [f64; 3]) -> Rgba {
    let shown = |rgb: [f64; 3]| rgb.iter().all(|v| (-1e-9..=1.0 + 1e-9).contains(v));
    let mut rgb = linear_of_oklab([l, a, b]);
    if !shown(rgb) {
        // The most chroma that shows, by halving (a grey of lightness 0 to 1 always does).
        let (mut most, mut least) = (0.0, 1.0);
        for _ in 0..30 {
            let t = (most + least) / 2.0;
            if shown(linear_of_oklab([l, a * t, b * t])) {
                most = t;
            } else {
                least = t;
            }
        }
        rgb = linear_of_oklab([l, a * most, b * most]);
    }
    Rgba::from_linear(rgb)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_are_compared_by_distance() {
        let (black, white) = (Rgba::rgb(0, 0, 0), Rgba::rgb(255, 255, 255));
        assert!((black.distance(white) - 100.0).abs() < 0.01, "{}", black.distance(white));
        assert_eq!(white.distance(white), 0.0);
        for v in 0..=255 {
            let c = Rgba::rgb(v, 255 - v, v / 2);
            assert_eq!(Rgba::from_linear(c.linear()), c);
        }
    }

    #[test]
    fn hex_roundtrip_and_ramps() {
        let c = Rgba::new(1, 2, 255, 128);
        assert_eq!(Rgba::from_hex(&c.hex()), Some(c));
        assert_eq!(Rgba::from_hex("#zz0000"), None);
        assert_eq!(Rgba::from_hex("#ééé"), None);
        for r in Ramp::builtin() {
            let _ = r.at(f64::NAN);
            let _ = r.pick(99, 3);
            let _ = r.pick(0, 0);
            assert_eq!(Ramp::from_name(r.name()), Some(r.clone()));
        }
    }

    #[test]
    fn scientific_ramps() {
        // Their published end colours.
        assert_eq!(Ramp::Viridis.at(0.0), Rgba::rgb(0x44, 0x01, 0x54));
        assert_eq!(Ramp::Viridis.at(1.0), Rgba::rgb(0xFD, 0xE7, 0x25));
        assert_eq!(Ramp::Magma.at(0.0), Rgba::rgb(0x00, 0x00, 0x04));
        // Names travel in project files as before, and older ones still read.
        for r in Ramp::builtin() {
            let text = serde_json::to_string(&r).unwrap();
            assert_eq!(serde_json::from_str::<Ramp>(&text).unwrap(), r, "{text}");
            assert_ne!(r.group(), RampGroup::Custom);
        }
        assert_eq!(serde_json::from_str::<Ramp>(r#""Aurora""#).unwrap(), Ramp::Aurora);
        assert_eq!(Ramp::from_name("topo (land and sea)"), Some(Ramp::Topo));
        // Each group but the project's own lists some, every one in exactly one.
        for g in RampGroup::ALL {
            assert_eq!(Ramp::builtin().any(|r| r.group() == g), g != RampGroup::Custom, "{g:?}");
        }
        // Oleron and Topo jump at sea level instead of blending through it.
        for r in [Ramp::Oleron, Ramp::Topo] {
            let (below, above) = (r.at(0.4999), r.at(0.5));
            let jump: i32 = (0..3).map(|i| (below.0[i] as i32 - above.0[i] as i32).abs()).sum();
            assert!(jump > 100, "{r:?}: {below:?} → {above:?}");
            assert_eq!(r.at(0.0), r.pick(0, 5));
            assert_eq!(r.at(1.0), r.pick(4, 5));
        }
        // Smooth elsewhere: neighbours a hundredth apart are close.
        for r in [Ramp::Turbo, Ramp::Viridis, Ramp::Vik] {
            for k in 0..99 {
                let (a, b) = (r.at(k as f64 / 100.0), r.at((k + 1) as f64 / 100.0));
                let step: i32 = (0..3).map(|i| (a.0[i] as i32 - b.0[i] as i32).abs()).sum();
                assert!(step < 40, "{r:?} at {k}: {a:?} → {b:?}");
            }
        }
    }

    #[test]
    fn matplotlib_library() {
        // The whole library rio-tiler and GeoLibre list, each name once, in alphabetical order.
        let lib = Ramp::matplotlib_library();
        assert_eq!(lib.len(), 107);
        let names: Vec<&str> = lib.iter().map(|r| r.name()).collect();
        assert_eq!(names.first(), Some(&"Accent"));
        assert!(names.windows(2).all(|w| w[0].to_ascii_lowercase() < w[1].to_ascii_lowercase()), "{names:?}");
        for r in &lib {
            assert_eq!(Ramp::from_name(r.name()).as_ref(), Some(r), "{}", r.name());
        }
        // Matplotlib's names are case-sensitive; ours keep theirs.
        let named = |s: &str| Ramp::from_name(s).map(|r| r.name().to_string());
        assert_eq!(named("terrain").as_deref(), Some("terrain"));
        assert_eq!(Ramp::from_name("Terrain"), Some(Ramp::Terrain));
        assert_eq!(Ramp::from_name("Thermal"), Some(Ramp::Thermal));
        assert_eq!(named("rdylbu").as_deref(), Some("RdYlBu"));
        assert_eq!(named("viridis").as_deref(), Some("Viridis"));
        // Their colours: matplotlib's end colours, and its qualitative maps' own swatches.
        let gray = Ramp::from_name("gray").unwrap();
        assert_eq!((gray.at(0.0), gray.at(1.0)), (Rgba::rgb(0, 0, 0), Rgba::rgb(255, 255, 255)));
        assert_eq!(gray.at(0.5), Rgba::rgb(128, 128, 128));
        // New rasters' default: matplotlib's gray itself, never another map the lookup fell back to.
        assert_eq!(Ramp::gray(), gray);
        assert_eq!(Ramp::gray().name(), "gray");
        let jet = Ramp::from_name("jet").unwrap();
        assert_eq!(jet.at(0.0), Rgba::rgb(0, 0, 127));
        let tab10 = Ramp::from_name("tab10").unwrap();
        assert!(tab10.is_qualitative());
        assert_eq!(tab10.pick(0, 3), Rgba::rgb(0x1F, 0x77, 0xB4));
        // Past its ten swatches, the next round is the same hues lighter or darker.
        assert_ne!(tab10.pick(11, 3), tab10.pick(1, 3));
        assert_eq!(Ramp::from_name("RdBu").map(|r| r.kind()), Some(RampKind::Diverging));
        // Project files hold them by name.
        let text = serde_json::to_string(&jet).unwrap();
        assert_eq!(text, r#"{"Matplotlib":"jet"}"#);
        assert_eq!(serde_json::from_str::<Ramp>(&text).unwrap(), jet);
        // An unknown name, from a newer version or a hand edit, still opens: as gray.
        assert_eq!(serde_json::from_str::<Ramp>(r#"{"Matplotlib":"nope"}"#).unwrap(), gray);
    }

    /// Past a qualitative ramp's stops, classes take its colours again lighter or darker (#3586):
    /// the first round keeps today's colours, and class `k` and class `k + s` always differ.
    #[test]
    fn qualitative_ramps_past_their_stops_give_other_colours() {
        let harbour = Ramp::Harbour.stops();
        assert_eq!(harbour.len(), 10);
        for (k, c) in harbour.iter().enumerate() {
            assert_eq!(Ramp::Harbour.pick(k, 64), Rgba::rgb(c[0], c[1], c[2]), "class {k}");
        }
        assert_ne!(Ramp::Harbour.pick(10, 64), Ramp::Harbour.pick(0, 64));
        // Every qualitative ramp, built in or matplotlib's, and custom ones at the ends of lightness.
        let mut ramps: Vec<Ramp> = Ramp::builtin().filter(Ramp::is_qualitative).collect();
        let saturated =
            r##"["#fe00fe", "#ff0000", "#00ff00", "#0000ff", "#ffff00", "#00ffff", "#fe01fe", "#ff00ff", "#000080", "#ffffff"]"##;
        for stops in [r##"["#000000", "#ffffff"]"##, r##"["#ffff00"]"##, r##"["#ff000080", "#0000ff"]"##, saturated] {
            let json = format!(r#"{{"name": "q", "kind": "qualitative", "stops": {stops}}}"#);
            ramps.push(Ramp::Custom(Box::new(custom(&json).unwrap())));
        }
        assert!(ramps.len() > 10);
        for r in &ramps {
            let colours: Vec<Rgba> = (0..1000).map(|k| r.pick(k, 1000)).collect();
            let stops = match r {
                Ramp::Custom(c) => c.stops().len(),
                Ramp::Matplotlib(c) => c.stops().len(),
                _ => r.stops().len(),
            };
            // A class and the one a round later.
            for (k, (a, b)) in colours.iter().zip(colours.iter().skip(stops)).enumerate() {
                assert_ne!(a, b, "{}: class {k} and {}", r.name(), k + stops);
            }
            // The first five rounds of a stop are five colours (a custom ramp's stops may repeat
            // one another, a built-in ramp's don't).
            for k in 0..stops {
                let rounds: Vec<Rgba> = (0..5).map(|r| colours[k + r * stops]).collect();
                for (i, a) in rounds.iter().enumerate() {
                    assert!(rounds.iter().skip(i + 1).all(|b| b != a), "{}: stop {k}: {rounds:?}", r.name());
                }
            }
            // Alpha stays the stop's.
            for (k, c) in colours.iter().enumerate() {
                assert_eq!(c.a(), colours[k % stops].a(), "{}: class {k}", r.name());
            }
        }
        // Grey stops, which a hue turn leaves grey, give fifteen colours each before one comes
        // back, black's and white's apart.
        let bw = Ramp::Custom(Box::new(custom(r##"{"name": "bw", "kind": "qualitative", "stops": ["#000000", "#ffffff"]}"##).unwrap()));
        let greys: Vec<Rgba> = (0..30).map(|k| bw.pick(k, 30)).collect();
        for (i, a) in greys.iter().enumerate() {
            assert!(greys.iter().skip(i + 1).all(|b| b != a), "class {i}: {greys:?}");
        }
        // Harbour's 200 first classes are all different colours.
        let harbour: Vec<Rgba> = (0..200).map(|k| Ramp::Harbour.pick(k, 200)).collect();
        for (i, a) in harbour.iter().enumerate() {
            assert!(harbour.iter().skip(i + 1).all(|b| b != a), "class {i}");
        }
        // A stepped custom ramp with as many stops as classes keeps them.
        let stepped = custom(r##"{"name": "s", "stops": ["#102030", "#405060", "#708090"]}"##).unwrap();
        let stepped = Ramp::Custom(Box::new(stepped));
        assert_eq!(stepped.pick(2, 3), Rgba::rgb(0x70, 0x80, 0x90));
        // A saturated stop past what sRGB shows at another lightness keeps that lightness, so a
        // round and the next differ though both lose chroma (#FE00FE at rounds 20 and 21).
        let ten = custom(&format!(r#"{{"name": "s", "kind": "qualitative", "stops": {saturated}}}"#)).unwrap();
        let ten = Ramp::Custom(Box::new(ten));
        assert_ne!(ten.pick(200, 1000), ten.pick(210, 1000));
        for k in 0..990 {
            let (a, b) = (oklab(ten.pick(k, 1000))[0], oklab(ten.pick(k + 10, 1000))[0]);
            assert!((a - b).abs() > 0.1, "classes {k} and {}: lightness {a} and {b}", k + 10);
        }
        // Hostile class numbers draw a colour.
        let _ = Ramp::Harbour.pick(usize::MAX, usize::MAX);
    }

    fn custom(json: &str) -> Result<CustomRamp, String> {
        serde_json::from_str::<CustomRamp>(json).map_err(|e| e.to_string())
    }

    #[test]
    fn custom_ramp_files() {
        // The issue's example: evenly spaced hex stops.
        let r = custom(r##"{"name": " Phosphor Frostfire ", "kind": "diverging", "stops": ["#eff6ff", "#abc5e8", "#7b5ca6"]}"##).unwrap();
        assert_eq!(r.name(), "Phosphor Frostfire");
        assert_eq!(r.kind(), RampKind::Diverging);
        assert_eq!(r.stops().iter().map(|s| s.0).collect::<Vec<_>>(), [0.0, 0.5, 1.0]);
        let ramp = Ramp::Custom(Box::new(r.clone()));
        assert_eq!(ramp.at(0.0), Rgba::rgb(0xef, 0xf6, 0xff));
        assert_eq!(ramp.at(0.25), Rgba::rgb(0xef, 0xf6, 0xff).lerp(Rgba::rgb(0xab, 0xc5, 0xe8), 0.5));
        assert_eq!(ramp.at(f64::NAN), Rgba::rgb(0xef, 0xf6, 0xff));
        // Written back the way it was read.
        let text = serde_json::to_string(&r).unwrap();
        assert!(text.contains(r##""stops":["#EFF6FF","#ABC5E8","#7B5CA6"]"##), "{text}");
        assert_eq!(custom(&text).unwrap(), r);

        // Uneven stops, mixed with plain ones: the gap is filled evenly.
        let r = custom(r##"{"name": "u", "stops": ["#000000", {"pos": 0.8, "color": "#ffffff80"}, "#ff0000"]}"##).unwrap();
        assert_eq!(r.kind(), RampKind::Sequential);
        assert_eq!(r.stops().iter().map(|s| s.0).collect::<Vec<_>>(), [0.0, 0.8, 1.0]);
        assert_eq!(r.stops().get(1).map(|s| s.1), Some(Rgba::new(255, 255, 255, 128)));
        let r2 =
            custom(r##"{"name": "g", "stops": ["#000000", "#111111", "#222222", {"pos": 0.9, "color": "#333333"}, "#444444"]}"##).unwrap();
        let p: Vec<f64> = r2.stops().iter().map(|s| s.0).collect();
        assert!((p[1] - 0.3).abs() < 1e-9 && (p[2] - 0.6).abs() < 1e-9 && p[3] == 0.9, "{p:?}");
        let text = serde_json::to_string(&r).unwrap();
        assert!(text.contains(r#""pos":0.8"#), "{text}");
        assert_eq!(custom(&text).unwrap(), r);

        // A stepped ramp with as many stops as classes keeps its colours, whatever their spacing.
        let ramp = Ramp::Custom(Box::new(r));
        assert_eq!(
            (0..3).map(|k| ramp.pick(k, 3)).collect::<Vec<_>>(),
            [Rgba::rgb(0, 0, 0), Rgba::new(255, 255, 255, 128), Rgba::rgb(255, 0, 0)]
        );
        // Qualitative ramps go through their stops, then again lighter or darker.
        let q = Ramp::Custom(Box::new(custom(r##"{"name": "q", "kind": "qualitative", "stops": ["#111111"]}"##).unwrap()));
        assert!(q.is_qualitative());
        assert_eq!(q.pick(0, 9), Rgba::rgb(0x11, 0x11, 0x11));
        let all: Vec<Rgba> = (0..5).map(|k| q.pick(k, 9)).collect();
        for (i, a) in all.iter().enumerate() {
            assert!(all.iter().skip(i + 1).all(|b| b != a), "{all:?}");
        }
        assert_eq!(q.at(0.7), Rgba::rgb(0x11, 0x11, 0x11));
    }

    #[test]
    fn custom_ramp_sampling_keeps_duplicate_stops_and_endpoints() {
        let r = CustomRamp::new(
            "A step",
            RampKind::Sequential,
            vec![
                (Some(0.0), Rgba::rgb(0, 0, 0)),
                (Some(0.5), Rgba::rgb(255, 0, 0)),
                (Some(0.5), Rgba::rgb(0, 255, 0)),
                (Some(1.0), Rgba::rgb(0, 0, 255)),
            ],
        )
        .unwrap();
        assert_eq!(r.at(0.0), Rgba::rgb(0, 0, 0));
        assert_eq!(r.at(0.25), Rgba::rgb(128, 0, 0));
        assert_eq!(r.at(0.5), Rgba::rgb(255, 0, 0), "the first stop at the boundary");
        assert_eq!(r.at(0.75), Rgba::rgb(0, 128, 128), "the last stop at the boundary starts the next segment");
        assert_eq!(r.at(1.0), Rgba::rgb(0, 0, 255));
    }

    #[test]
    fn custom_ramps_refuse_bad_input() {
        for bad in [
            r##"{"name": "", "stops": ["#000000", "#ffffff"]}"##,
            r##"{"name": "one", "stops": ["#000000"]}"##,
            r##"{"name": "none", "kind": "qualitative", "stops": []}"##,
            r##"{"name": "colour", "stops": ["#000000", "red"]}"##,
            r##"{"name": "short", "stops": ["#000", "#fff"]}"##,
            r##"{"name": "range", "stops": [{"pos": -0.1, "color": "#000000"}, "#ffffff"]}"##,
            r##"{"name": "nan", "stops": [{"pos": 1e999, "color": "#000000"}, "#ffffff"]}"##,
            r##"{"name": "order", "stops": ["#000000", {"pos": 0.8, "color": "#111111"}, {"pos": 0.2, "color": "#222222"}, "#ffffff"]}"##,
            r##"{"name": "kind", "kind": "rainbow", "stops": ["#000000", "#ffffff"]}"##,
        ] {
            assert!(custom(bad).is_err(), "{bad}");
        }
        let many = format!(r#"{{"name": "many", "stops": [{}]}}"#, vec![r##""#000000""##; MAX_RAMP_STOPS + 1].join(","));
        assert!(custom(&many).is_err());
        let most = format!(r#"{{"name": "most", "stops": [{}]}}"#, vec![r##""#000000""##; MAX_RAMP_STOPS].join(","));
        assert!(custom(&most).is_ok());
    }
}
